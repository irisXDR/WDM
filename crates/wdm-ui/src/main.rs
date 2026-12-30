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

// GUI subsystem in release: no console window on launch or on the
// second-instance CLI forward.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! `wdm-ui` — the shared WDM shell. Thin entry: dev modes
//! (`--gallery`, `--show-dialog`) dispatch to `dev`, everything else
//! goes through `wdm_ui::run()`.
//!
//! GUI runs MUST set WDM_DATA_DIR=<fresh temp dir> and
//! WDM_IPC_SUFFIX=<unique> so a dev build never touches the owner's
//! real data or the running app's IPC endpoint.

#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(pid: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() -> eframe::Result<()> {
    wdm_ui::guitrace::init();
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(windows)]
    if args.iter().any(|a| a == "--uninstall-interception") {
        attach_parent_console();
        wdm::platform::divert::uninstall_interception();
        println!("interception helper task removed");
        std::process::exit(0);
    }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--stop-interception-helper") {
        wdm::platform::divert::stop_interception_helper();
        std::process::exit(0);
    }
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--post-install-relaunch") {
        // MSI end-of-install hook, SYSTEM: register/start the helper
        // and relaunch the GUI in the installing user's session. Same
        // [LogonUser] argument pattern as --install-interception. The
        // exit code is the installer's only signal — a commit action
        // ignoring failure must still leave a diagnostic trail when
        // run by hand.
        let user = args.get(pos + 1).map(|s| s.trim_matches('"'));
        let user = user.filter(|u| !u.is_empty());
        match wdm::platform::divert::post_install_relaunch(user) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                attach_parent_console();
                eprintln!("post-install relaunch: {e}");
                std::process::exit(1);
            }
        }
    }
    #[cfg(windows)]
    if let Some(pos) = args.iter().position(|a| a == "--install-interception") {
        // Optional user argument comes from the MSI's [LogonUser] — the
        // installer runs as SYSTEM, and SYSTEM must never become the
        // task principal (it never logs on interactively).
        let user = args.get(pos + 1).map(|s| s.trim_matches('"'));
        let user = user.filter(|u| !u.is_empty());
        wdm::platform::divert::install_interception(user);
        std::process::exit(0);
    }
    // `--intercept-helper` (unix): headless privileged interception
    // proxy. macOS kills setugid GUI processes outright ("running
    // setugid() is not allowed"), and /dev/pf is root-only — so the
    // proxy can never live inside the GUI there; it must run as a
    // root + setgid-8734 helper (packaging: launchd), talking to the
    // unprivileged GUI purely over IPC. Linux keeps the in-process
    // proxy: SO_ORIGINAL_DST needs no root and the iptables owner
    // match works regardless of trajectory.
    #[cfg(target_os = "macos")]
    if args.iter().any(|a| a == "--intercept-helper") {
        let st = wdm::model::Settings::default();
        wdm::platform::redir::start(&st);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--intercept-helper") {
        attach_parent_console();
        let st = wdm::store::load_settings();
        // The logon task fires regardless of the feature toggle: a user
        // who disabled interception must not get a filtering helper back
        // at every boot. The live settings watcher covers flips while
        // running; this covers the start-of-session case.
        if !st.kernel_intercept {
            std::process::exit(0);
        }
        // `--scheduled` marks a launch through the task scheduler: that
        // instance must not rewrite its own registration.
        let scheduled = args.iter().any(|a| a == "--scheduled");
        if let Err(e) = wdm::platform::divert::helper(&st, scheduled) {
            eprintln!("windivert helper: {e}");
            std::process::exit(1);
        }
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    // Installer-owned logon hooks honor the profile's saved opt-out.
    if args.iter().any(|a| a == "--startup") && !wdm::store::load_settings().launch_on_startup {
        return Ok(());
    }
    if wdm_ui::dev::is_dev_mode(&args) {
        return wdm_ui::dev::run();
    }
    wdm_ui::run()
}
