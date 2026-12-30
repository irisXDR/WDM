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

//! Credential fields at rest. Windows stores them DPAPI-protected as
//! `{"__wdmsec": "<base64 CryptProtectData blob>"}`, scoped to the current
//! user so a copied profile or another account can't read them. Other OSes
//! seal with XChaCha20-Poly1305 under a per-user key (macOS: login Keychain
//! first, then `secret.key` in the data dir; elsewhere the file key alone).
//! A failed protect never writes plaintext.
//!
//! serde `with` helpers: `sec_str` (String), `sec_opt` (Option<String>),
//! `sec_login` (Option<(user, pass)>). Legacy plaintext decodes
//! transparently and re-encrypts on the next save.

use std::path::Path;

const TAG: &str = "__wdmsec";
#[allow(dead_code)] // Windows path uses DPAPI; seal/open consume these.
const AAD: &[u8] = b"WDM-SEC";
#[allow(dead_code)]
const BLOB_VER: u8 = 0x02;

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut t = [0u8; 256];
    for (i, &c) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        t[c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut n = 0u32;
    for &c in s.as_bytes() {
        if c == b'=' || c == b'\r' || c == b'\n' {
            continue;
        }
        if !c.is_ascii_alphanumeric() && c != b'+' && c != b'/' {
            return None;
        }
        acc = (acc << 6) | t[c as usize] as u32;
        n += 6;
        if n >= 24 {
            out.push((acc >> 16) as u8);
            out.push((acc >> 8) as u8);
            out.push(acc as u8);
            acc = 0;
            n = 0;
        }
    }
    match n {
        0 => {}
        6 => return None, // single dangling sextet isn't valid
        12 => out.push((acc >> 4) as u8),
        18 => {
            out.push((acc >> 10) as u8);
            out.push((acc >> 2) as u8);
        }
        _ => return None,
    }
    Some(out)
}

/// Plaintext -> base64 DPAPI blob (current-user scope). None when
/// protection fails: callers drop the secret rather than persist it
/// readable.
#[cfg(windows)]
pub fn protect(s: &str) -> Option<String> {
    use winapi::um::dpapi::CryptProtectData;
    use winapi::um::winbase::LocalFree;
    use winapi::um::wincrypt::DATA_BLOB;
    unsafe {
        let mut src = s.as_bytes().to_vec();
        let mut ib = DATA_BLOB {
            cbData: src.len() as u32,
            pbData: src.as_mut_ptr(),
        };
        let mut ob = DATA_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        if CryptProtectData(
            &mut ib,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut ob,
        ) == 0
        {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ob.pbData, ob.cbData as usize).to_vec();
        LocalFree(ob.pbData as *mut _);
        Some(crate::engine::base64_encode(&bytes))
    }
}

#[cfg(windows)]
pub fn unprotect(b64: &str) -> Option<String> {
    use winapi::um::dpapi::CryptUnprotectData;
    use winapi::um::winbase::LocalFree;
    use winapi::um::wincrypt::DATA_BLOB;
    unsafe {
        let mut src = b64_decode(b64)?;
        let mut ib = DATA_BLOB {
            cbData: src.len() as u32,
            pbData: src.as_mut_ptr(),
        };
        let mut ob = DATA_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        if CryptUnprotectData(
            &mut ib,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            &mut ob,
        ) == 0
        {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ob.pbData, ob.cbData as usize).to_vec();
        LocalFree(ob.pbData as *mut _);
        String::from_utf8(bytes).ok()
    }
}

// ---------- portable seal (every OS — tests run cross-platform) ----------
// On Windows these are only exercised by tests, hence the allow.

/// XChaCha20-Poly1305 with a random 24-byte nonce and AAD `WDM-SEC`.
/// Layout: `[0x02] ++ nonce(24) ++ ciphertext+tag`.
#[allow(dead_code)]
pub(crate) fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    use chacha20poly1305::aead::rand_core::RngCore;
    use chacha20poly1305::aead::{Aead, KeyInit, OsRng, Payload};
    use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    let mut nb = [0u8; 24];
    OsRng.fill_bytes(&mut nb);
    let ct = cipher
        .encrypt(
            XNonce::from_slice(&nb),
            Payload {
                msg: plain,
                aad: AAD,
            },
        )
        .expect("XChaCha20-Poly1305 encryption cannot fail");
    let mut out = Vec::with_capacity(1 + 24 + ct.len());
    out.push(BLOB_VER);
    out.extend_from_slice(&nb);
    out.extend_from_slice(&ct);
    out
}

/// Inverse of `seal`. None on wrong version, truncation or any
/// authentication failure, never partial plaintext.
#[allow(dead_code)]
pub(crate) fn open(key: &[u8; 32], blob: &[u8]) -> Option<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
    if blob.len() < 1 + 24 + 16 || blob[0] != BLOB_VER {
        return None;
    }
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key));
    cipher
        .decrypt(
            XNonce::from_slice(&blob[1..25]),
            Payload {
                msg: &blob[25..],
                aad: AAD,
            },
        )
        .ok()
}

/// The 32-byte key in `<dir>/secret.key`. An existing file must be exactly
/// 32 bytes (unix mode re-asserted to 0600); when `create` and absent, one
/// is generated with OsRng and written create_new (unix mode 0600). A lost
/// create race re-reads the winner's key.
#[allow(dead_code)]
pub(crate) fn key_from_dir(dir: &Path, create: bool) -> Option<[u8; 32]> {
    let p = dir.join("secret.key");
    if p.exists() {
        let b = std::fs::read(&p).ok()?;
        if b.len() != 32 {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
        let mut k = [0u8; 32];
        k.copy_from_slice(&b);
        return Some(k);
    }
    if !create {
        return None;
    }
    use chacha20poly1305::aead::rand_core::RngCore;
    use chacha20poly1305::aead::OsRng;
    let mut k = [0u8; 32];
    OsRng.fill_bytes(&mut k);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    use std::io::Write;
    match o.open(&p) {
        Ok(mut f) => f.write_all(&k).ok().map(|_| k),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let b = std::fs::read(&p).ok()?;
            if b.len() == 32 {
                let mut k = [0u8; 32];
                k.copy_from_slice(&b);
                Some(k)
            } else {
                None
            }
        }
        Err(_) => None,
    }
}

// ---------- non-Windows key sources + protect/unprotect ----------

/// macOS login-Keychain item: generic password service "WDM", account
/// "secret-key", 32 raw bytes. Any error other than not-found is logged
/// once and skipped, never fatal (the file key is the fallback).
#[cfg(target_os = "macos")]
fn keychain_warn(e: &security_framework::base::Error) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!("WDM: Keychain unavailable ({e}); falling back to file key");
    });
}

#[cfg(target_os = "macos")]
fn keychain_key(create: bool) -> Option<[u8; 32]> {
    // Test-isolation builds never touch the real keychain: it is user
    // state, and worse, its ACL/auth prompts block headless test
    // binaries in securityd forever (verified on macOS 26 — the whole
    // suite deadlocked in SecItemCopyMatching). File keys already live
    // under the redirected data dir, which tests isolate per AGENTS.md.
    if cfg!(feature = "testing") {
        return None;
    }
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};
    use security_framework::passwords::set_generic_password;
    const SEC_ITEM_NOT_FOUND: i32 = -25300; // errSecItemNotFound
    // The query must never trigger authentication UI: an item whose ACL
    // doesn't cover the calling binary makes securityd wait forever for
    // a prompt a headless process (test runner, SSH session, the root
    // interception helper) can never answer — observed as a deadlock in
    // SecItemCopyMatching. `skip_authenticated_items` adds
    // kSecUseAuthenticationUI = Skip, so such items fail fast with
    // errSecInteractionNotAllowed and the caller falls back to the
    // file key. Verified on macOS 26: a settings serialization in an
    // unsigned test binary hung the whole test suite here.
    let mut opts = ItemSearchOptions::new();
    opts.class(ItemClass::generic_password())
        .service("WDM")
        .account("secret-key")
        .load_data(true)
        .limit(Limit::Max(1))
        .skip_authenticated_items(true);
    let found = match opts.search() {
        Ok(items) => match items.into_iter().next() {
            Some(SearchResult::Data(b)) => Ok(b),
            _ => Ok(Vec::new()),
        },
        Err(e) => Err(e),
    };
    match found {
        Ok(b) if b.len() == 32 => {
            let mut k = [0u8; 32];
            k.copy_from_slice(&b);
            Some(k)
        }
        Ok(b) if !b.is_empty() => None, // wrong-length item: don't trust it
        Ok(_) => {
            // Empty result: item absent (or invisible without auth UI)
            // — treat exactly like not-found so `create` mints below.
            if !create {
                return None;
            }
            use chacha20poly1305::aead::rand_core::RngCore;
            use chacha20poly1305::aead::OsRng;
            let mut k = [0u8; 32];
            OsRng.fill_bytes(&mut k);
            match set_generic_password("WDM", "secret-key", &k) {
                Ok(()) => Some(k),
                Err(e2) => {
                    keychain_warn(&e2);
                    None
                }
            }
        }
        Err(e) => {
            if e.code() == SEC_ITEM_NOT_FOUND {
                if !create {
                    return None;
                }
                use chacha20poly1305::aead::rand_core::RngCore;
                use chacha20poly1305::aead::OsRng;
                let mut k = [0u8; 32];
                OsRng.fill_bytes(&mut k);
                return match set_generic_password("WDM", "secret-key", &k) {
                    Ok(()) => Some(k),
                    Err(e2) => {
                        keychain_warn(&e2);
                        None
                    }
                };
            }
            keychain_warn(&e);
            None
        }
    }
}

/// Resolved-key memo. Only a NON-EMPTY resolution is cached — an empty
/// first result (fresh profile, transient Keychain failure) must be
/// retried so a key minted later in the same process becomes visible.
/// Compiled on every OS so its behaviour is testable on Windows.
#[allow(dead_code)]
struct KeyCache(std::sync::Mutex<Vec<[u8; 32]>>);

#[allow(dead_code)]
impl KeyCache {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    /// Non-empty cache → clone. Otherwise resolve via `f(create)`;
    /// cache only a non-empty result. The resolver runs under the lock
    /// so racing callers can't double-mint.
    fn get(&self, create: bool, f: impl FnOnce(bool) -> Vec<[u8; 32]>) -> Vec<[u8; 32]> {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !g.is_empty() {
            return g.clone();
        }
        let v = f(create);
        if !v.is_empty() {
            *g = v.clone();
        }
        v
    }
}

/// Preference order: `kc` (Keychain) first, then the on-disk file key.
/// The file key is minted only when `create` AND there is no `kc` — a
/// working Keychain must not also leave a plaintext key file behind —
/// while an EXISTING file key is always appended so older blobs stay
/// readable. Pure: compiled on every OS.
#[allow(dead_code)]
fn compose_keys(kc: Option<[u8; 32]>, dir: &Path, create: bool) -> Vec<[u8; 32]> {
    let mut v = Vec::new();
    if let Some(k) = kc {
        v.push(k);
    }
    if let Some(k) = key_from_dir(dir, create && kc.is_none()) {
        v.push(k);
    }
    v
}

/// Keys in preference order: on macOS [Keychain, file key]; elsewhere
/// [file key]. `create` allows minting a key that doesn't exist yet.
#[cfg(not(windows))]
fn candidate_keys(create: bool) -> Vec<[u8; 32]> {
    #[cfg(target_os = "macos")]
    let kc = keychain_key(create);
    #[cfg(not(target_os = "macos"))]
    let kc = None;
    compose_keys(kc, &crate::store::data_dir(), create)
}

#[cfg(not(windows))]
static KEYS: KeyCache = KeyCache::new();

#[cfg(all(test, not(windows)))]
thread_local! {
    /// Test-only key override, consulted first by `keys()`. Tests run
    /// on their own threads, so this never leaks between them and never
    /// touches WDM_DATA_DIR or the real data dir.
    static TEST_KEYS: std::cell::RefCell<Option<Vec<[u8; 32]>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(not(windows))]
fn keys(create: bool) -> Vec<[u8; 32]> {
    #[cfg(test)]
    if let Some(k) = TEST_KEYS.with(|t| t.borrow().clone()) {
        return k;
    }
    // Test builds never touch real user state (AGENTS.md): without an
    // explicit TEST_KEYS override, sealing uses a fixed throwaway key
    // instead of the machine keychain / real data dir. On macOS the
    // keychain lookup otherwise blocks in securityd waiting for an
    // ACL prompt a headless test binary can never answer — observed as
    // a hung `desktop_language_persists` test inside SecItemCopyMatching.
    // `feature = "testing"` extends the same isolation to downstream
    // crates' integration tests, where cfg(test) doesn't reach.
    #[cfg(any(test, feature = "testing"))]
    {
        let _ = create;
        return vec![[9u8; 32]];
    }
    #[cfg(not(any(test, feature = "testing")))]
    KEYS.get(create, candidate_keys)
}

/// Plaintext → base64 sealed blob under the preferred obtainable key.
/// None when no key exists — callers drop the secret rather than
/// persist it readable (WDM-030).
#[cfg(not(windows))]
pub fn protect(s: &str) -> Option<String> {
    let k = *keys(true).first()?;
    Some(crate::engine::base64_encode(&seal(&k, s.as_bytes())))
}

/// Base64 sealed blob → plaintext, trying every obtainable key.
#[cfg(not(windows))]
pub fn unprotect(b64: &str) -> Option<String> {
    let blob = b64_decode(b64)?;
    for k in keys(false) {
        if let Some(p) = open(&k, &blob) {
            return String::from_utf8(p).ok();
        }
    }
    None
}

fn sec_value(s: &str) -> serde_json::Value {
    match protect(s) {
        Some(b) => serde_json::json!({ TAG: b }),
        // A DPAPI failure must drop the secret, not serialize it as
        // plaintext — the legacy plain-string LOAD path still exists
        // for reading old files, but new secrets never write readable
        // (WDM-030).
        None => serde_json::Value::String(String::new()),
    }
}

fn plain_value(v: &serde_json::Value) -> Option<String> {
    if let Some(b) = v.get(TAG).and_then(|x| x.as_str()) {
        return unprotect(b).or(Some(String::new()));
    }
    v.as_str().map(|s| s.to_string())
}

/// `String` ↔ protected blob / legacy plaintext.
pub mod sec_str {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &str, s: S) -> Result<S::Ok, S::Error> {
        super::sec_value(v).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(super::plain_value(&v).unwrap_or_default())
    }
}

/// `Option<String>` ↔ protected blob / legacy plaintext / null.
pub mod sec_opt {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(x) => super::sec_value(x).serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(super::plain_value(&v))
    }
}

/// `Option<(user, pass)>` ↔ single protected blob / legacy `["u","p"]`.
pub mod sec_login {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(v: &Option<(String, String)>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some((u, p)) => {
                let raw = serde_json::json!([u, p]).to_string();
                super::sec_value(&raw).serialize(s)
            }
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<(String, String)>, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        if let Some(raw) = super::plain_value(&v) {
            if let Ok(serde_json::Value::Array(a)) = serde_json::from_str(&raw) {
                if a.len() == 2 {
                    let u = a[0].as_str().unwrap_or("").to_string();
                    let p = a[1].as_str().unwrap_or("").to_string();
                    return Ok(Some((u, p)));
                }
            }
            return Ok(None);
        }
        // Legacy shape: a plain [user, pass] array.
        if let Some(a) = v.as_array() {
            if a.len() == 2 {
                let u = a[0].as_str().unwrap_or("").to_string();
                let p = a[1].as_str().unwrap_or("").to_string();
                return Ok(Some((u, p)));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn dpapi_roundtrip() {
        let enc = protect("hunter2 secret").unwrap();
        assert_ne!(enc, "hunter2 secret");
        assert_eq!(unprotect(&enc).as_deref(), Some("hunter2 secret"));
        // A foreign blob fails closed to empty, never to plaintext.
        assert_eq!(unprotect("bm90LWEtYmxvYg=="), None);
    }

    #[test]
    fn sec_str_legacy_and_back() {
        // Legacy plaintext field loads as-is…
        let v: serde_json::Value = serde_json::from_str("\"plain\"").unwrap();
        assert_eq!(plain_value(&v).as_deref(), Some("plain"));
        // …and re-serializes through the protected shape when a key is
        // obtainable, else the secret is dropped — never plaintext.
        let out = sec_value("abc123");
        if out.get(TAG).is_some() {
            assert_eq!(plain_value(&out).as_deref(), Some("abc123"));
        } else {
            assert_eq!(out.as_str(), Some(""), "WDM-030: no plaintext fallback");
        }
    }

    #[test]
    fn seal_open_roundtrip() {
        let k = [7u8; 32];
        for s in [
            "ascii".to_string(),
            "unicode ✓ ünïcødé ".to_string(),
            String::new(),
            "x".repeat(64 * 1024),
        ] {
            let blob = seal(&k, s.as_bytes());
            assert_eq!(blob[0], BLOB_VER);
            assert_eq!(open(&k, &blob).as_deref(), Some(s.as_bytes()));
        }
    }

    #[test]
    fn open_rejects_tampered() {
        let k = [7u8; 32];
        let blob = seal(&k, b"hunter2");
        // Wrong key fails closed.
        assert_eq!(open(&[9u8; 32], &blob), None);
        // Flipping any single byte — version, nonce, ciphertext or the
        // trailing tag — must never decrypt.
        for i in 0..blob.len() {
            let mut t = blob.clone();
            t[i] ^= 0xFF;
            assert_eq!(open(&k, &t), None, "byte {i} flipped");
        }
        // Empty, truncated and wrong-version blobs are all rejected.
        assert_eq!(open(&k, &[]), None);
        for n in [1usize, 24, 25, 40] {
            assert_eq!(open(&k, &blob[..n]), None);
        }
        let mut badver = blob.clone();
        badver[0] = 0x01;
        assert_eq!(open(&k, &badver), None);
    }

    #[test]
    fn seal_nonce_unique() {
        let k = [3u8; 32];
        // Fresh nonce each call: two seals of one plaintext differ.
        assert_ne!(seal(&k, b"same"), seal(&k, b"same"));
    }

    #[test]
    fn key_from_dir_lifecycle() {
        let dir = std::env::temp_dir().join(format!("wdm_key_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // create=false on an empty dir yields nothing.
        assert_eq!(key_from_dir(&dir, false), None);
        // create=true mints 32 bytes…
        let k1 = key_from_dir(&dir, true).expect("must create");
        // …and a second call returns identical bytes.
        assert_eq!(key_from_dir(&dir, true), Some(k1));
        assert_eq!(key_from_dir(&dir, false), Some(k1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(dir.join("secret.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(m & 0o777, 0o600);
        }
        // A wrong-length file is never trusted.
        std::fs::write(dir.join("secret.key"), b"short").unwrap();
        assert_eq!(key_from_dir(&dir, false), None);
        assert_eq!(key_from_dir(&dir, true), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// KeyCache staleness regression: an empty first resolution must
    /// NOT be cached — a key minted later in the same process has to
    /// become visible to subsequent lookups.
    #[test]
    fn key_cache_retries_empty_results() {
        let dir = std::env::temp_dir().join(format!("wdm_kc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let resolve = |create: bool| key_from_dir(&dir, create).into_iter().collect::<Vec<_>>();
        let cache = KeyCache::new();
        assert!(cache.get(false, resolve).is_empty(), "nothing yet");
        let k = cache.get(true, resolve);
        assert_eq!(k.len(), 1, "create mints a key");
        assert_eq!(cache.get(false, resolve), k, "minted key now visible");
        // A transient empty resolution is retried, not remembered.
        let cache2 = KeyCache::new();
        assert!(cache2.get(true, |_| vec![]).is_empty());
        assert_eq!(cache2.get(true, |_| vec![[9u8; 32]]), vec![[9u8; 32]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// compose_keys ordering: keychain key preferred; a file key is
    /// minted only when no keychain key exists — but an EXISTING file
    /// key is always kept so older blobs stay readable.
    #[test]
    fn compose_keys_prefers_keychain_keeps_existing_file_key() {
        let base = std::env::temp_dir().join(format!("wdm_ck_{}", std::process::id()));
        let kc = Some([4u8; 32]);

        // kc + create + empty dir: [kc], and NO file key is minted.
        let d = base.join("a");
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(compose_keys(kc, &d, true), vec![[4u8; 32]]);
        assert!(!d.join("secret.key").exists());

        // no kc + create: the file key is minted and returned.
        let d = base.join("b");
        std::fs::create_dir_all(&d).unwrap();
        let v = compose_keys(None, &d, true);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].to_vec(), std::fs::read(d.join("secret.key")).unwrap());

        // kc + pre-existing file key: [kc, file_key] — old blobs decode.
        let d = base.join("c");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("secret.key"), [7u8; 32]).unwrap();
        assert_eq!(compose_keys(kc, &d, true), vec![[4u8; 32], [7u8; 32]]);

        // no kc + no create + empty dir: [].
        let d = base.join("d");
        std::fs::create_dir_all(&d).unwrap();
        assert!(compose_keys(None, &d, false).is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// sec_str/sec_opt serde round-trip under the thread-local
    /// TEST_KEYS override — never touches WDM_DATA_DIR or a real dir.
    #[cfg(not(windows))]
    #[test]
    fn sec_fields_roundtrip_isolated() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct T {
            #[serde(with = "crate::crypt::sec_str")]
            s: String,
            #[serde(with = "crate::crypt::sec_opt")]
            o: Option<String>,
        }
        TEST_KEYS.with(|t| *t.borrow_mut() = Some(vec![[5u8; 32]]));
        let t = T {
            s: "hunter2".into(),
            o: Some("töp ✓".into()),
        };
        let js = serde_json::to_string(&t).unwrap();
        assert!(js.contains(TAG), "fields must serialize sealed: {js}");
        assert!(!js.contains("hunter2") && !js.contains("töp"));
        let back: T = serde_json::from_str(&js).unwrap();
        assert_eq!(back.s, "hunter2");
        assert_eq!(back.o.as_deref(), Some("töp ✓"));
        // Some("") and None ride the same helpers.
        let t = T {
            s: String::new(),
            o: Some(String::new()),
        };
        let back: T = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back.s, "");
        assert_eq!(back.o.as_deref(), Some(""));
        let t = T {
            s: "x".into(),
            o: None,
        };
        let back: T = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back.o, None);
        TEST_KEYS.with(|t| *t.borrow_mut() = None);
    }
}
