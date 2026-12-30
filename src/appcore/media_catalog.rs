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

use std::io::Read;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::sites::{self, MediaSiteRules};

use super::{AppCore, Effect, Persist};

const REFRESH: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct MediaCatalogCache {
    source: String,
    rules: MediaSiteRules,
}

#[derive(Default)]
pub(super) struct Catalog {
    remote: MediaSiteRules,
    due: Option<Instant>,
    pending: Option<(bool, Receiver<Result<MediaSiteRules, String>>)>,
}

impl Catalog {
    pub(super) fn load(source: &str, persist: &dyn Persist) -> Self {
        if catalog_url(source).is_err() {
            return Self::default();
        }
        let remote = persist
            .load_media_catalog()
            .filter(|cache| cache.source == source)
            .and_then(|cache| sites::validate_media_site_rules(cache.rules).ok())
            .unwrap_or_default();
        Self {
            remote,
            due: Some(Instant::now()),
            pending: None,
        }
    }

    pub(super) fn next_tick_delay(&self, now: Instant) -> Duration {
        if self.pending.is_some() {
            Duration::from_millis(250)
        } else {
            self.due
                .map_or(Duration::MAX, |due| due.saturating_duration_since(now))
        }
    }
}

fn catalog_url(source: &str) -> Result<url::Url, String> {
    url::Url::parse(source)
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
        .ok_or_else(|| {
            "Enter an HTTPS media rules URL without credentials or a fragment.".to_owned()
        })
}

fn fetch_catalog(source: &str, proxy: &crate::net::SharedProxy) -> Result<MediaSiteRules, String> {
    let mut url = catalog_url(source)?;
    for _ in 0..5 {
        let agent = crate::net::agent(
            proxy,
            url.as_str(),
            ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(15))
                .redirects(0),
        );
        let response = match agent
            .get(url.as_str())
            .set("User-Agent", concat!("WDM/", env!("CARGO_PKG_VERSION")))
            .set("Accept", "application/json")
            .call()
        {
            Ok(response) => response,
            Err(ureq::Error::Status(status, _)) => {
                return Err(format!("Server returned HTTP {status}."))
            }
            Err(_) => return Err("Could not reach the media rule catalog.".into()),
        };
        if matches!(response.status(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .header("Location")
                .ok_or("The redirect has no destination.")?;
            let target = url
                .join(location)
                .map_err(|_| "Invalid catalog redirect.")?;
            url = catalog_url(target.as_str())?;
            continue;
        }
        if response.status() != 200 {
            return Err(format!("Server returned HTTP {}.", response.status()));
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(sites::MEDIA_RULE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read the media rule catalog.")?;
        return sites::parse_media_site_rules(&bytes);
    }
    Err("The media rule catalog redirected too many times.".into())
}

impl AppCore {
    pub fn configure_media_catalog(&mut self, address: &str) {
        let address = address.trim();
        let canonical = if address.is_empty() {
            String::new()
        } else {
            match catalog_url(address) {
                Ok(url) => url.to_string(),
                Err(e) => {
                    self.emit(Effect::Tip(e));
                    return;
                }
            }
        };
        if self.settings.media_catalog_url != canonical {
            self.media_catalog = Catalog::default();
            self.settings.media_catalog_url = canonical;
            self.save_state();
        }
        if let Some((manual, _)) = self.media_catalog.pending.as_mut() {
            *manual = true;
        } else if !self.settings.media_catalog_url.is_empty() {
            self.queue_media_catalog_fetch(true);
        }
    }

    fn queue_media_catalog_fetch(&mut self, manual: bool) {
        let source = self.settings.media_catalog_url.clone();
        let proxy = self.engine.proxy.clone();
        let (send, receive) = mpsc::channel();
        self.media_catalog.pending = Some((manual, receive));
        self.media_catalog.due = None;
        std::thread::spawn(move || {
            let _ = send.send(fetch_catalog(&source, &proxy));
        });
    }

    pub(super) fn tick_media_catalog(&mut self, now: Instant) {
        if self.media_catalog.due.is_some_and(|due| now >= due) {
            self.queue_media_catalog_fetch(false);
        }
        let Some((manual, receive)) = &self.media_catalog.pending else {
            return;
        };
        let manual = *manual;
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The catalog refresh was interrupted.".into()),
        };
        self.media_catalog.pending = None;
        self.media_catalog.due = Some(now + if result.is_ok() { REFRESH } else { RETRY });
        match result {
            Ok(rules) => {
                let cache = MediaCatalogCache {
                    source: self.settings.media_catalog_url.clone(),
                    rules,
                };
                let saved = self.persist.save_media_catalog(&cache);
                self.media_catalog.remote = cache.rules;
                if let Err(error) = saved {
                    self.emit(Effect::Tip(format!(
                        "Could not save the media rule catalog. {error}"
                    )));
                } else if manual {
                    self.emit(Effect::Tip(format!(
                        "Media rules updated for {} sites.",
                        self.media_catalog.remote.len()
                    )));
                }
            }
            Err(error) => {
                if manual {
                    self.emit(Effect::Tip(format!(
                        "Could not refresh the media rules. {error}"
                    )));
                }
            }
        }
    }

    pub(super) fn effective_media_site_rules(&self) -> MediaSiteRules {
        let mut merged = self.media_catalog.remote.clone();
        for (host, rules) in &self.media_site_rules {
            merged
                .entry(host.clone())
                .or_default()
                .extend(rules.clone());
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appcore::{MemPersist, NullPlatform};
    use crate::engine::Engine;
    use crate::model::Settings;
    use serde_json::json;

    #[test]
    fn catalog_sources_require_https_before_and_after_redirects() {
        let good = catalog_url("https://rules.example/catalog.json").unwrap();
        assert!(catalog_url(good.join("next.json").unwrap().as_str()).is_ok());
        for address in [
            "http://rules.example/catalog.json",
            "file:///catalog.json",
            "https://user:pass@rules.example/catalog.json",
            "https://rules.example/catalog.json#part",
        ] {
            assert!(catalog_url(address).is_err(), "{address}");
        }
    }

    #[test]
    fn refreshed_remote_rules_merge_with_local_rules_and_survive_refresh_errors() {
        let (tx, rx) = mpsc::channel();
        let mut core = AppCore::new(
            Settings::default(),
            vec![],
            vec![],
            Engine::new(tx, 0, false, crate::quota::Quota::disabled()),
            rx,
            Box::new(NullPlatform),
            Box::new(MemPersist::new()),
        );
        core.settings.media_catalog_url = "https://rules.example/catalog.json".into();
        core.media_site_rules = sites::parse_media_site_rules(
            br#"{"media.example":{"data-stream":"application/dash+xml"}}"#,
        )
        .unwrap();
        let now = Instant::now();
        let (send, receive) = mpsc::channel();
        core.media_catalog.pending = Some((false, receive));
        send.send(sites::parse_media_site_rules(
            br#"{"media.example":{"data-stream":"video/mp4","data-audio":"audio/mp4"}}"#,
        ))
        .unwrap();
        core.tick_media_catalog(now);
        let reply = core.handle_command(&json!({"cmd":"rules"}));
        assert_eq!(
            reply["media_site_rules"]["media.example"],
            json!({
                "data-stream":"application/dash+xml", "data-audio":"audio/mp4"
            })
        );
        let (send, receive) = mpsc::channel();
        core.media_catalog.pending = Some((false, receive));
        send.send(Err("temporary response failure".into())).unwrap();
        core.tick_media_catalog(now);
        assert_eq!(core.handle_command(&json!({"cmd":"rules"})), reply);
        core.configure_media_catalog("");
        assert_eq!(
            core.handle_command(&json!({"cmd":"rules"}))["media_site_rules"]["media.example"],
            json!({"data-stream":"application/dash+xml"})
        );
    }
}
