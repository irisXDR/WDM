//  WDM - Web Download Manager, an open sourced
//  multi platform Download Manager written in RUST
//
//  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
//
//  This file is part of WDM.
//
//  WDM is free software: you can redistribute it and/or modify
//  it under the terms of the GNU Affero General Public License v3.0 as published
//  by the Free Software Foundation, either version 3 of the License, or
//  (at your option) any later version.
//
//  WDM is distributed in the hope that it will be useful,
//  but WITHOUT ANY WARRANTY; without even the implied warranty of
//  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//  GNU Affero General Public License v3.0 for more details.
//
//  WDM is inspired from IDM
//
//  You should have received a copy of the GNU Affero General Public License v3.0
//  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

//! XDG desktop portal appearance tracking.
//!
//! winit 0.30 does not implement system-theme detection on Linux (neither
//! X11 nor Wayland exposes the portal preference through `Window::theme`),
//! so the shell watches `org.freedesktop.portal.Settings` itself. The async
//! portal client lives on this side thread; the UI receives plain values.

use std::sync::mpsc::Receiver;

use ashpd::desktop::settings::ColorScheme;
use ashpd::zbus::{self, zvariant::OwnedValue};
use futures_lite::StreamExt;

const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS_INTERFACE: &str = "org.freedesktop.portal.Settings";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";

/// Portal color preference, without depending on any UI toolkit type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    NoPreference,
    Light,
    Dark,
}

pub fn from_portal(scheme: ColorScheme) -> ThemePreference {
    match scheme {
        ColorScheme::PreferDark => ThemePreference::Dark,
        ColorScheme::PreferLight => ThemePreference::Light,
        _ => ThemePreference::NoPreference,
    }
}

fn parse_dbus_launch_address(output: &str) -> Option<String> {
    let line = output
        .lines()
        .find(|line| line.starts_with("DBUS_SESSION_BUS_ADDRESS='"))?;
    let value = line.strip_prefix("DBUS_SESSION_BUS_ADDRESS='")?;
    let end = value.find('\'')?;
    Some(value[..end].to_string())
}

/// `zbus` looks only at DBUS_SESSION_BUS_ADDRESS and the systemd user-bus
/// path. Some X11 sessions instead use dbus-daemon's standard autolaunch
/// record; libdbus clients find that transparently, so mirror the fallback
/// here rather than requiring the desktop environment to export the variable.
fn dbus_autolaunch_address() -> Option<String> {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        return None;
    }
    let machine = std::fs::read_to_string("/var/lib/dbus/machine-id")
        .or_else(|_| std::fs::read_to_string("/etc/machine-id"))
        .ok()?;
    let machine = machine.trim();
    if machine.is_empty() {
        return None;
    }
    let output = std::process::Command::new("dbus-launch")
        .arg(format!("--autolaunch={machine}"))
        .arg("--sh-syntax")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_dbus_launch_address(&String::from_utf8_lossy(&output.stdout))
}

async fn session_connection() -> zbus::Result<zbus::Connection> {
    if let Some(address) = dbus_autolaunch_address() {
        if let Ok(builder) = zbus::connection::Builder::address(address.as_str()) {
            if let Ok(connection) = builder.build().await {
                return Ok(connection);
            }
        }
    }
    zbus::Connection::session().await
}

fn color_scheme(value: OwnedValue) -> Option<ColorScheme> {
    if let Ok(inner) = value.downcast_ref::<zbus::zvariant::Value>() {
        ColorScheme::try_from(inner.try_to_owned().ok()?).ok()
    } else {
        ColorScheme::try_from(value).ok()
    }
}

/// Read the current portal scheme and then forward every change. `wake` runs
/// after each send so the UI repaints even when no OS input event arrives.
pub fn watch_system_theme(wake: impl Fn() + Send + 'static) -> Receiver<ThemePreference> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        pollster::block_on(async move {
            let Ok(connection) = session_connection().await else {
                return;
            };
            let Ok(settings) = zbus::Proxy::new(
                &connection,
                PORTAL_DESTINATION,
                PORTAL_PATH,
                SETTINGS_INTERFACE,
            )
            .await
            else {
                return;
            };
            if let Ok(value) = settings
                .call("Read", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
                .await
            {
                if let Some(scheme) = color_scheme(value) {
                    if tx.send(from_portal(scheme)).is_err() {
                        return;
                    }
                    wake();
                }
            }
            let Ok(changes) = settings
                .receive_signal_with_args(
                    "SettingChanged",
                    &[(0, APPEARANCE_NAMESPACE), (1, COLOR_SCHEME_KEY)],
                )
                .await
            else {
                return;
            };
            let mut changes = Box::pin(changes);
            while let Some(message) = changes.next().await {
                let Ok((_, _, value)) = message
                    .body()
                    .deserialize::<(String, String, OwnedValue)>()
                else {
                    continue;
                };
                let Some(scheme) = color_scheme(value) else {
                    continue;
                };
                if tx.send(from_portal(scheme)).is_err() {
                    break;
                }
                wake();
            }
        });
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_scheme_mapping() {
        assert_eq!(from_portal(ColorScheme::PreferDark), ThemePreference::Dark);
        assert_eq!(from_portal(ColorScheme::PreferLight), ThemePreference::Light);
        assert_eq!(from_portal(ColorScheme::NoPreference), ThemePreference::NoPreference);
    }

    #[test]
    fn dbus_launch_shell_output_parses_address() {
        let output = "DBUS_SESSION_BUS_ADDRESS='unix:abstract=/tmp/dbus-a,guid=abc';\n\
                      export DBUS_SESSION_BUS_ADDRESS;\n\
                      DBUS_SESSION_BUS_PID=123;\n";
        assert_eq!(
            parse_dbus_launch_address(output).as_deref(),
            Some("unix:abstract=/tmp/dbus-a,guid=abc")
        );
        assert_eq!(parse_dbus_launch_address(""), None);
    }
}
