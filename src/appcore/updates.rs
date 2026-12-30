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

use super::{AppCore, Effect};
use crate::net::SharedProxy;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use url::Url;

const RELEASE: &str = "https://api.github.com/repos/irisXDR/WDM/releases/latest";
const ASSETS: &str = "https://github.com/irisXDR/WDM/releases/download/";
const MANIFEST: &str = "wdm-update-windows-x86_64.json";
const MAX_INSTALLER: u64 = 256 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    asset: String,
    size: u64,
    sha256: String,
}

pub(super) struct VerifiedInstaller {
    manifest: Manifest,
    digest: [u8; 32],
}

pub(super) struct StagedInstaller {
    folder: tempfile::TempDir,
    manifest: Manifest,
}

pub(super) enum UpdateResult {
    Current,
    Available(String, Option<VerifiedInstaller>),
    Staged(StagedInstaller),
    Installed(Option<String>),
}

fn newer(current: &str, tag: &str) -> Result<Option<String>, String> {
    let parse = |v: &str| {
        semver::Version::parse(v.trim_start_matches('v'))
            .map_err(|_| "Invalid WDM release version".to_string())
    };
    let latest = parse(tag)?;
    Ok((latest > parse(current)? && latest.pre.is_empty()).then(|| latest.to_string()))
}

fn decode_hex(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

fn verify_manifest(
    data: &[u8],
    signature: &[u8],
    public_key: &[u8; 32],
    version: &str,
) -> Result<VerifiedInstaller, String> {
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(data, signature)
        .map_err(|_| "The WDM update signature is invalid.".to_string())?;
    let manifest: Manifest =
        serde_json::from_slice(data).map_err(|_| "Invalid signed WDM update information.")?;
    if manifest.version != version
        || manifest.asset != format!("wdm-{version}-windows-x86_64.msi")
        || !(1..=MAX_INSTALLER).contains(&manifest.size)
    {
        return Err("The signed package does not match this WDM release.".into());
    }
    let digest = decode_hex(&manifest.sha256).ok_or("Invalid installer checksum.")?;
    Ok(VerifiedInstaller { manifest, digest })
}

fn asset_url(version: &str, filename: &str) -> Result<Url, String> {
    let mut url = Url::parse(ASSETS).map_err(|e| e.to_string())?;
    url.path_segments_mut()
        .map_err(|_| "Invalid WDM release address.")?
        .pop_if_empty()
        .push(&format!("v{version}"))
        .push(filename);
    Ok(url)
}

fn release_origin(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "api.github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn get(proxy: &SharedProxy, mut url: Url) -> Result<ureq::Response, String> {
    for _ in 0..6 {
        if !release_origin(&url) {
            return Err("WDM release download redirected outside GitHub HTTPS.".into());
        }
        let agent = crate::net::agent(
            proxy,
            url.as_str(),
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(45))
                .timeout_write(Duration::from_secs(15)),
        );
        let response = match agent
            .get(url.as_str())
            .set("User-Agent", concat!("WDM/", env!("CARGO_PKG_VERSION")))
            .call()
        {
            Ok(response) => response,
            Err(ureq::Error::Status(404, _)) if url.as_str() == RELEASE => {
                return Err("No public WDM release is available.".into());
            }
            Err(e) => return Err(format!("Could not fetch the WDM release: {e}")),
        };
        match response.status() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .header("Location")
                    .ok_or("Missing release redirect.")?;
                url = url
                    .join(location)
                    .map_err(|_| "Invalid release redirect.")?;
            }
            status => return Err(format!("WDM release request returned HTTP {status}.")),
        }
    }
    Err("Too many redirects for the WDM release.".into())
}

fn read_limited(response: ureq::Response, limit: u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    response
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("Could not read WDM release information: {e}"))?;
    if data.len() as u64 > limit {
        return Err("WDM release information is too large.".into());
    }
    Ok(data)
}

fn check(proxy: &SharedProxy, public_key: Option<&str>) -> Result<UpdateResult, String> {
    check_release(public_key, |url, limit| {
        read_limited(get(proxy, url)?, limit)
    })
}

fn check_release(
    public_key: Option<&str>,
    mut fetch: impl FnMut(Url, u64) -> Result<Vec<u8>, String>,
) -> Result<UpdateResult, String> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let data = fetch(Url::parse(RELEASE).map_err(|e| e.to_string())?, 1024 * 1024)?;
    let release: Release =
        serde_json::from_slice(&data).map_err(|_| "Could not read WDM release information.")?;
    let Some(version) = newer(VERSION, &release.tag_name)? else {
        return Ok(UpdateResult::Current);
    };
    let Some(public_key) = public_key.filter(|p| !p.is_empty()) else {
        return Ok(UpdateResult::Available(version, None));
    };
    let key = decode_hex(public_key).ok_or("This build has an invalid WDM update key.")?;
    let data = fetch(asset_url(&version, MANIFEST)?, 16384)?;
    let signature = fetch(asset_url(&version, &format!("{MANIFEST}.sig"))?, 64)?;
    let installer = verify_manifest(&data, &signature, &key, &version)?;
    Ok(UpdateResult::Available(version, Some(installer)))
}

impl VerifiedInstaller {
    fn download(self, proxy: &SharedProxy) -> Result<StagedInstaller, String> {
        let url = asset_url(&self.manifest.version, &self.manifest.asset)?;
        self.stage(get(proxy, url)?.into_reader(), &std::env::temp_dir())
    }

    fn stage(self, reader: impl Read, root: &Path) -> Result<StagedInstaller, String> {
        let io_error = |e| format!("Could not stage the WDM installer: {e}");
        let folder = tempfile::Builder::new()
            .prefix("wdm-update-")
            .tempdir_in(root)
            .map_err(io_error)?;
        let mut installer =
            File::create(folder.path().join(&self.manifest.asset)).map_err(io_error)?;
        let mut digest = Sha256::new();
        let mut reader = reader.take(self.manifest.size + 1);
        let mut bytes = [0; 64 * 1024];
        let mut size = 0;
        loop {
            let count = reader.read(&mut bytes).map_err(io_error)?;
            if count == 0 {
                break;
            }
            size += count as u64;
            if size > self.manifest.size {
                return Err("The WDM installer is larger than its signed size.".into());
            }
            let chunk = &bytes[..count];
            digest.update(chunk);
            installer.write_all(chunk).map_err(io_error)?;
        }
        if size != self.manifest.size || digest.finalize().as_slice() != self.digest {
            return Err("The WDM installer does not match its signed checksum.".into());
        }
        installer.sync_all().map_err(io_error)?;
        Ok(StagedInstaller {
            folder,
            manifest: self.manifest,
        })
    }
}

impl StagedInstaller {
    fn path(&self) -> PathBuf {
        self.folder.path().join(&self.manifest.asset)
    }
}

impl AppCore {
    fn run_update(&mut self, work: impl FnOnce() -> Result<UpdateResult, String> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.update_result = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    pub fn check_for_updates(&mut self) {
        if self.update_result.is_some() {
            return;
        }
        self.offered_update = None;
        self.staged_update = None;
        let proxy = self.engine.proxy.clone();
        let key = if cfg!(all(windows, target_arch = "x86_64")) {
            option_env!("WDM_UPDATE_PUBLIC_KEY")
        } else {
            None
        };
        self.run_update(move || check(&proxy, key));
    }

    pub fn download_signed_update(&mut self, version: &str) {
        if self.update_result.is_some()
            || !self
                .offered_update
                .as_ref()
                .is_some_and(|offer| offer.manifest.version == version)
        {
            return;
        }
        let offer = self.offered_update.take().unwrap();
        let proxy = self.engine.proxy.clone();
        self.run_update(move || offer.download(&proxy).map(UpdateResult::Staged));
    }

    pub fn install_signed_update(&mut self, version: &str, confirmed: bool) {
        if self.update_result.is_some()
            || !self
                .staged_update
                .as_ref()
                .is_some_and(|staged| staged.manifest.version == version)
        {
            return;
        }
        let staged = self.staged_update.take().unwrap();
        if !confirmed {
            return;
        }
        match self.platform().launch_update(&staged.path()) {
            Ok(mut installer) => self.run_update(move || {
                let status = installer.wait();
                drop(staged);
                let status =
                    status.map_err(|e| format!("Could not wait for Windows Installer: {e}"))?;
                match status.code() {
                    Some(0) | Some(1602) => Ok(UpdateResult::Installed(None)),
                    Some(3010) => Ok(UpdateResult::Installed(Some(
                        "Restart Windows to finish installing the WDM update.".into(),
                    ))),
                    _ => Err(format!("Windows Installer returned {status}.")),
                }
            }),
            Err(e) => self.emit(Effect::Tip(format!(
                "Could not start Windows Installer: {e}"
            ))),
        }
    }

    pub(super) fn poll_update_check(&mut self) {
        let Some(rx) = &self.update_result else {
            return;
        };
        let effect = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Effect::Tip("WDM update interrupted.".into()))
            }
            Ok(Err(error)) => Some(Effect::Tip(error)),
            Ok(Ok(UpdateResult::Current)) => {
                Some(Effect::Tip(format!("WDM {VERSION} is up to date.")))
            }
            Ok(Ok(UpdateResult::Available(version, installer))) => {
                let signed_installer = installer.is_some();
                self.offered_update = installer;
                Some(Effect::UpdateAvailable {
                    version,
                    signed_installer,
                })
            }
            Ok(Ok(UpdateResult::Staged(staged))) => {
                let version = staged.manifest.version.clone();
                self.staged_update = Some(staged);
                Some(Effect::UpdateReady(version))
            }
            Ok(Ok(UpdateResult::Installed(message))) => message.map(Effect::Tip),
        };
        self.update_result = None;
        if let Some(effect) = effect {
            self.emit(effect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn only_newer_stable_releases_are_offered() {
        assert_eq!(
            newer("1.9.0", "v1.10.0").unwrap().as_deref(),
            Some("1.10.0")
        );
        for tag in ["1.9.0", "v1.8.7", "v2.0.0-rc.1"] {
            assert!(newer("1.9.0", tag).unwrap().is_none());
        }
        assert!(newer("1.0.0", "latest").is_err());
    }

    #[test]
    fn release_assets_keep_the_download_inside_github_https() {
        let url = asset_url("2.0.0", MANIFEST).unwrap();
        assert_eq!(url.as_str(), format!("{ASSETS}v2.0.0/{MANIFEST}"));
        assert!(release_origin(&url));
        for url in [
            "http://github.com/irisXDR/WDM",
            "https://elsewhere.test/",
            "https://github.com:8000/",
            "https://account:pass@github.com/",
        ] {
            assert!(!release_origin(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn check_offers_only_the_signed_package_for_the_available_version() {
        let version = format!("{}.0.0", semver::Version::parse(VERSION).unwrap().major + 1);
        let release = serde_json::json!({"tag_name": format!("v{version}")}).to_string();
        let fallback = check_release(None, |url, _| {
            assert_eq!(url.as_str(), RELEASE);
            Ok(release.as_bytes().to_vec())
        })
        .unwrap();
        assert!(
            matches!(fallback, UpdateResult::Available(ref offered, None) if offered == &version)
        );
        let key = Ed25519KeyPair::from_seed_unchecked(&[5; 32]).unwrap();
        let pin: String = key
            .public_key()
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest = serde_json::json!({
            "version": version,
            "asset": format!("wdm-{version}-windows-x86_64.msi"),
            "size": 17,
            "sha256": "bb43c2e945e913600f618f98b7fd78b997fe3a87a4f342d22b6dcab611e290cb",
        })
        .to_string();
        let sig = key.sign(manifest.as_bytes());
        for signature in [sig.as_ref(), &[0; 64]] {
            let mut payloads = [release.as_bytes(), manifest.as_bytes(), signature].into_iter();
            let result = check_release(Some(&pin), |url, _| {
                assert!(release_origin(&url));
                Ok(payloads.next().unwrap().to_vec())
            });
            assert!(payloads.next().is_none());
            if signature == sig.as_ref() {
                assert!(matches!(result, Ok(UpdateResult::Available(_, Some(_)))));
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn signed_installer_rejects_bad_metadata_and_removes_failed_downloads() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let public = key.public_key().as_ref().try_into().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let payload = b"fixture installer";
        let manifest = serde_json::json!({
            "version": "2.0.0",
            "asset": "wdm-2.0.0-windows-x86_64.msi",
            "size": payload.len(),
            "sha256": "bb43c2e945e913600f618f98b7fd78b997fe3a87a4f342d22b6dcab611e290cb",
        })
        .to_string();
        let signature = key.sign(manifest.as_bytes());
        let verify = || verify_manifest(manifest.as_bytes(), signature.as_ref(), public, "2.0.0");
        assert!(verify_manifest(b"{}", signature.as_ref(), public, "2.0.0").is_err());
        assert!(verify_manifest(manifest.as_bytes(), signature.as_ref(), public, "3.0.0").is_err());
        let other_asset = manifest.replace("wdm-2.0.0-windows-x86_64.msi", "../anything.msi");
        assert!(verify_manifest(
            other_asset.as_bytes(),
            key.sign(other_asset.as_bytes()).as_ref(),
            public,
            "2.0.0"
        )
        .is_err());
        for invalid in [&payload[..3], b"wrong hash bytes!", b"fixture installer!"] {
            assert!(verify().unwrap().stage(invalid, dir.path()).is_err());
            assert!(dir.path().read_dir().unwrap().next().is_none());
        }
        let staged = verify()
            .unwrap()
            .stage(payload.as_slice(), dir.path())
            .unwrap();
        assert_eq!(std::fs::read(staged.path()).unwrap(), payload);
        drop(staged);
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
