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

use crate::sites::{self, MediaRuleCatalog};

use super::{AppCore, Effect, Persist};

const REFRESH: Duration = Duration::from_secs(24 * 3600);
const RETRY: Duration = Duration::from_secs(3600);

#[derive(Clone, serde::Serialize)]
pub struct MediaCatalogCache {
    source: String,
    rules: MediaRuleCatalog,
}

impl<'de> serde::Deserialize<'de> for MediaCatalogCache {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct Wire {
            source: String,
            rules: serde_json::Value,
        }
        let wire = Wire::deserialize(deserializer)?;
        let rules = sites::media_rule_catalog_from_value(wire.rules)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            source: wire.source,
            rules,
        })
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    remote: MediaRuleCatalog,
    due: Option<Instant>,
    pending: Option<(bool, Receiver<Result<MediaRuleCatalog, String>>)>,
}

impl Catalog {
    pub(super) fn load(source: &str, persist: &dyn Persist) -> Self {
        if catalog_url(source).is_err() {
            return Self::default();
        }
        let remote = persist
            .load_media_catalog()
            .filter(|cache| cache.source == source)
            .and_then(|cache| sites::validate_media_rule_catalog(cache.rules).ok())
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

fn decode_key(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

fn catalog_keys() -> Vec<[u8; 32]> {
    // Prefer a catalog-specific key. The release-update key is accepted as a
    // build-time fallback so existing signed WDM builds can bootstrap one
    // trust root; operators can separate them later without changing clients.
    [
        option_env!("WDM_RULES_PUBLIC_KEY"),
        option_env!("WDM_UPDATE_PUBLIC_KEY"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|key| decode_key(key.trim()))
    .collect()
}

fn signature_url(url: &url::Url) -> Result<url::Url, String> {
    let mut signature = url.clone();
    signature.set_query(None);
    let path = format!("{}.sig", url.path());
    signature.set_path(&path);
    catalog_url(signature.as_str())
}

fn verify_catalog_signature(
    data: &[u8],
    signature: &[u8],
    keys: &[[u8; 32]],
) -> Result<(), String> {
    keys.iter().any(|key| {
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(data, signature)
            .is_ok()
    })
    .then_some(())
    .ok_or_else(|| "The media rule catalog signature is invalid.".into())
}

fn verify_signed_program_catalog(
    data: &[u8],
    url: &url::Url,
    proxy: &crate::net::SharedProxy,
) -> Result<(), String> {
    let keys = catalog_keys();
    if keys.is_empty() {
        return Err(
            "This WDM build has no media rule signing key, so programmatic rules are disabled."
                .into(),
        );
    }
    let url = signature_url(url)?;
    let agent = crate::net::agent(
        proxy,
        url.as_str(),
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(10))
            .redirects(0),
    );
    let response = match agent
        .get(url.as_str())
        .set("User-Agent", concat!("WDM/", env!("CARGO_PKG_VERSION")))
        .set("Accept", "application/octet-stream")
        .call()
    {
        Ok(response) if response.status() == 200 => response,
        Ok(response) => {
            return Err(format!(
                "The media rule catalog signature returned HTTP {}.",
                response.status()
            ))
        }
        Err(ureq::Error::Status(status, _)) => {
            return Err(format!(
                "The media rule catalog signature returned HTTP {status}."
            ))
        }
        Err(_) => return Err("Could not reach the media rule catalog signature.".into()),
    };
    let mut signature = Vec::new();
    response
        .into_reader()
        .take(65)
        .read_to_end(&mut signature)
        .map_err(|_| "Could not read the media rule catalog signature.")?;
    if signature.len() != 64 {
        return Err("The media rule catalog signature is incomplete.".into());
    }
    verify_catalog_signature(data, &signature, &keys)
}

fn fetch_catalog(source: &str, proxy: &crate::net::SharedProxy) -> Result<MediaRuleCatalog, String> {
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
        let rules = sites::parse_media_rule_catalog(&bytes)?;
        if rules.has_programs() {
            verify_signed_program_catalog(&bytes, &url, proxy)?;
        }
        return Ok(rules);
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

    pub(super) fn effective_media_rule_catalog(&self) -> MediaRuleCatalog {
        let mut merged = self.media_catalog.remote.clone();
        for (host, rules) in &self.media_site_rules.sites {
            let entry = merged.sites.entry(host.clone()).or_default();
            entry.exact = rules.exact;

            // Local files are explicit operator configuration and win over the
            // remote catalog. Attributes are key-wise overrides. Program lists
            // cannot override by key, so local entries come first and each kind
            // is capped at the schema's per-site limit; otherwise remote entries
            // could push a local rule beyond the browser interpreter's slice.
            let local_attributes = rules.attributes.clone();
            let remote_attributes = std::mem::take(&mut entry.attributes);
            entry.attributes = local_attributes;
            for (name, mime) in remote_attributes {
                if entry.attributes.len() >= crate::sites::MEDIA_RULE_ITEMS {
                    break;
                }
                entry.attributes.entry(name).or_insert(mime);
            }

            let mut selectors = rules.selectors.clone();
            selectors.extend(entry.selectors.drain(..));
            selectors.truncate(crate::sites::MEDIA_RULE_ITEMS);
            entry.selectors = selectors;

            let mut responses = rules.responses.clone();
            responses.extend(entry.responses.drain(..));
            responses.truncate(crate::sites::MEDIA_RULE_ITEMS);
            entry.responses = responses;

            let mut probes = rules.probes.clone();
            probes.extend(entry.probes.drain(..));
            probes.truncate(crate::sites::MEDIA_RULE_ITEMS);
            entry.probes = probes;
        }
        merged
    }

    pub(super) fn effective_media_site_rules(&self) -> crate::sites::MediaSiteRules {
        self.effective_media_rule_catalog().attribute_rules()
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
    fn legacy_media_catalog_caches_migrate_and_round_trip() {
        let cache: MediaCatalogCache = serde_json::from_value(json!({
            "source": "https://rules.example/catalog.json",
            "rules": {"media.example": {"data-stream": "application/dash+xml"}},
        }))
        .unwrap();
        let site = &cache.rules.sites["media.example"];
        assert!(site.exact);
        assert_eq!(site.attributes["data-stream"], "application/dash+xml");

        let bytes = serde_json::to_vec(&cache).unwrap();
        let again: MediaCatalogCache = serde_json::from_slice(&bytes).unwrap();
        assert!(again.rules.sites["media.example"].exact);
        assert_eq!(again.rules.version, Some(2));
    }

    #[test]
    fn programmatic_catalog_signatures_are_ed25519_and_exact() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public: [u8; 32] = key.public_key().as_ref().try_into().unwrap();
        let body = br#"{"version":2,"sites":{}}"#;
        let signature = key.sign(body);
        assert!(verify_catalog_signature(body, signature.as_ref(), &[public]).is_ok());
        assert!(verify_catalog_signature(b"{}", signature.as_ref(), &[public]).is_err());
        assert!(verify_catalog_signature(body, &[0; 64], &[public]).is_err());
        let other = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let other_public: [u8; 32] = other.public_key().as_ref().try_into().unwrap();
        assert!(verify_catalog_signature(body, signature.as_ref(), &[other_public]).is_err());
        assert!(verify_catalog_signature(body, signature.as_ref(), &[other_public, public]).is_ok());

        let catalog = catalog_url("https://rules.example/media/catalog.json?version=1").unwrap();
        assert_eq!(
            signature_url(&catalog).unwrap().as_str(),
            "https://rules.example/media/catalog.json.sig"
        );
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
        let probe = |name: String| {
            json!({
                "name": name,
                "method": "GET",
                "url": "https://api.media.example/player{path}",
                "extract": [{"type":"json", "path":"streams.*.url", "mime":"video/mp4"}]
            })
        };
        core.media_site_rules = sites::parse_media_rule_catalog(
            serde_json::to_vec(&json!({
                "version": 2,
                "sites": {"media.example": {
                    "attributes": {"data-stream": "application/dash+xml"},
                    "probes": [probe("local".into())],
                }}
            }))
            .unwrap()
            .as_slice(),
        )
        .unwrap();
        let now = Instant::now();
        let (send, receive) = mpsc::channel();
        core.media_catalog.pending = Some((false, receive));
        send.send(sites::parse_media_rule_catalog(
            serde_json::to_vec(&json!({
                "version": 2,
                "sites": {"media.example": {
                    "attributes": {
                        "data-stream": "video/mp4",
                        "data-audio": "audio/mp4"
                    },
                    "probes": (0..16).map(|i| probe(format!("remote-{i}"))).collect::<Vec<_>>(),
                }}
            }))
            .unwrap()
            .as_slice(),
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
        assert_eq!(
            reply["media_rule_catalog"]["sites"]["media.example"]["attributes"],
            json!({
                "data-stream":"application/dash+xml", "data-audio":"audio/mp4"
            })
        );
        let probes = reply["media_rule_catalog"]["sites"]["media.example"]["probes"]
            .as_array()
            .unwrap();
        assert_eq!(probes.len(), crate::sites::MEDIA_RULE_ITEMS);
        assert_eq!(probes[0]["name"], "local");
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
