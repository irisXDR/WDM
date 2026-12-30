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

//! NTLM authentication (NTLMv2, MS-NLMP) for web servers and proxies.
//!
//! WDM speaks the protocol itself so it works the same on every OS: a
//! Negotiate message, the server's Challenge, then an Authenticate message
//! with an NTLMv2 response computed from the password (MD4 + HMAC-MD5,
//! implemented here). A server offering only `Negotiate` gets the same raw
//! NTLM tokens under that scheme, which Windows servers accept.
//!
//! NTLM authenticates a *connection*: the Challenge and the request that
//! answers it must travel on the same keep-alive connection. For web
//! servers `NtlmMiddleware` runs both legs through one ureq agent; proxies
//! go through `crate::authrelay`, which owns its connection outright.

use std::cell::Cell;
use std::sync::Arc;

// ------------------------------------------------------------- hashes

/// MD4 (RFC 1320), only ever used for the NT password hash.
pub fn md4(msg: &[u8]) -> [u8; 16] {
    let (mut a, mut b, mut c, mut d) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut data = msg.to_vec();
    let bits = (msg.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bits.to_le_bytes());
    let f = |x: u32, y: u32, z: u32| (x & y) | (!x & z);
    let g = |x: u32, y: u32, z: u32| (x & y) | (x & z) | (y & z);
    let h = |x: u32, y: u32, z: u32| x ^ y ^ z;
    for chunk in data.chunks(64) {
        let x: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (aa, bb, cc, dd) = (a, b, c, d);
        for &i in &[0usize, 4, 8, 12] {
            a = a.wrapping_add(f(b, c, d)).wrapping_add(x[i]).rotate_left(3);
            d = d
                .wrapping_add(f(a, b, c))
                .wrapping_add(x[i + 1])
                .rotate_left(7);
            c = c
                .wrapping_add(f(d, a, b))
                .wrapping_add(x[i + 2])
                .rotate_left(11);
            b = b
                .wrapping_add(f(c, d, a))
                .wrapping_add(x[i + 3])
                .rotate_left(19);
        }
        for &i in &[0usize, 1, 2, 3] {
            let k = 0x5a827999u32;
            a = a
                .wrapping_add(g(b, c, d))
                .wrapping_add(x[i])
                .wrapping_add(k)
                .rotate_left(3);
            d = d
                .wrapping_add(g(a, b, c))
                .wrapping_add(x[i + 4])
                .wrapping_add(k)
                .rotate_left(5);
            c = c
                .wrapping_add(g(d, a, b))
                .wrapping_add(x[i + 8])
                .wrapping_add(k)
                .rotate_left(9);
            b = b
                .wrapping_add(g(c, d, a))
                .wrapping_add(x[i + 12])
                .wrapping_add(k)
                .rotate_left(13);
        }
        for &i in &[0usize, 2, 1, 3] {
            let k = 0x6ed9eba1u32;
            a = a
                .wrapping_add(h(b, c, d))
                .wrapping_add(x[i])
                .wrapping_add(k)
                .rotate_left(3);
            d = d
                .wrapping_add(h(a, b, c))
                .wrapping_add(x[i + 8])
                .wrapping_add(k)
                .rotate_left(9);
            c = c
                .wrapping_add(h(d, a, b))
                .wrapping_add(x[i + 4])
                .wrapping_add(k)
                .rotate_left(11);
            b = b
                .wrapping_add(h(c, d, a))
                .wrapping_add(x[i + 12])
                .wrapping_add(k)
                .rotate_left(15);
        }
        a = a.wrapping_add(aa);
        b = b.wrapping_add(bb);
        c = c.wrapping_add(cc);
        d = d.wrapping_add(dd);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a, b, c, d].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// HMAC-MD5 (RFC 2104).
pub fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..16].copy_from_slice(&md5::compute(key).0);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = md5::Context::new();
    inner.consume(k.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    for p in parts {
        inner.consume(p);
    }
    let ih = inner.finalize();
    let mut outer = md5::Context::new();
    outer.consume(k.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.consume(ih.0);
    outer.finalize().0
}

fn utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

/// NTOWFv2: HMAC-MD5(MD4(password), UPPER(user) + domain).
pub fn ntowf_v2(pass: &str, user: &str, domain: &str) -> [u8; 16] {
    let nt = md4(&utf16le(pass));
    hmac_md5(
        &nt,
        &[&utf16le(&format!("{}{}", user.to_uppercase(), domain))],
    )
}

// ----------------------------------------------------------- messages

const SIG: &[u8; 8] = b"NTLMSSP\0";
const NEG_UNICODE: u32 = 0x0000_0001;
const NEG_OEM: u32 = 0x0000_0002;
const REQUEST_TARGET: u32 = 0x0000_0004;
const NEG_NTLM: u32 = 0x0000_0200;
const NEG_ALWAYS_SIGN: u32 = 0x0000_8000;
const NEG_EXTENDED: u32 = 0x0008_0000;
const NEG_TARGET_INFO: u32 = 0x0080_0000;
const NEG_128: u32 = 0x2000_0000;
const NEG_56: u32 = 0x8000_0000;
const MSV_AV_TIMESTAMP: u16 = 7;

/// The Negotiate (type 1) message.
pub fn negotiate_msg() -> Vec<u8> {
    let flags = NEG_UNICODE
        | NEG_OEM
        | REQUEST_TARGET
        | NEG_NTLM
        | NEG_ALWAYS_SIGN
        | NEG_EXTENDED
        | NEG_128
        | NEG_56;
    let mut m = SIG.to_vec();
    m.extend_from_slice(&1u32.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    m.extend_from_slice(&[0u8; 16]); // empty domain + workstation
    m
}

/// The server's Challenge (type 2), as far as NTLMv2 needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub server: [u8; 8],
    pub flags: u32,
    pub target_info: Vec<u8>,
}

pub fn parse_challenge(b: &[u8]) -> Option<Challenge> {
    if b.len() < 32 || &b[..8] != SIG || u32::from_le_bytes(b[8..12].try_into().ok()?) != 2 {
        return None;
    }
    let flags = u32::from_le_bytes(b[20..24].try_into().ok()?);
    let server: [u8; 8] = b[24..32].try_into().ok()?;
    let mut target_info = vec![];
    if b.len() >= 48 && flags & NEG_TARGET_INFO != 0 {
        let len = u16::from_le_bytes([b[40], b[41]]) as usize;
        let off = u32::from_le_bytes(b[44..48].try_into().ok()?) as usize;
        target_info = b.get(off..off.checked_add(len)?)?.to_vec();
    }
    Some(Challenge {
        server,
        flags,
        target_info,
    })
}

/// The MsvAvTimestamp pair of a target-info block, if present.
fn av_timestamp(info: &[u8]) -> Option<[u8; 8]> {
    let mut i = 0;
    while i + 4 <= info.len() {
        let id = u16::from_le_bytes([info[i], info[i + 1]]);
        let len = u16::from_le_bytes([info[i + 2], info[i + 3]]) as usize;
        let v = info.get(i + 4..i + 4 + len)?;
        match id {
            0 => return None,
            MSV_AV_TIMESTAMP if len == 8 => return v.try_into().ok(),
            _ => {}
        }
        i += 4 + len;
    }
    None
}

/// Now as a Windows FILETIME (100 ns ticks since 1601).
fn filetime_now() -> [u8; 8] {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() / 100)
        .unwrap_or(0) as u64;
    (unix + 116_444_736_000_000_000).to_le_bytes()
}

/// Eight fresh bytes for the client challenge (it only has to be unique,
/// not secret).
fn client_challenge() -> [u8; 8] {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
    h.write(&filetime_now());
    h.finish().to_le_bytes()
}

/// NTLMv2 responses: (LMv2, NTLMv2) for this challenge.
pub fn v2_responses(
    ch: &Challenge,
    user: &str,
    domain: &str,
    pass: &str,
    client: [u8; 8],
    time: [u8; 8],
) -> (Vec<u8>, Vec<u8>) {
    let key = ntowf_v2(pass, user, domain);
    let mut blob = vec![1u8, 1, 0, 0, 0, 0, 0, 0];
    blob.extend_from_slice(&time);
    blob.extend_from_slice(&client);
    blob.extend_from_slice(&[0; 4]);
    blob.extend_from_slice(&ch.target_info);
    blob.extend_from_slice(&[0; 4]);
    let proof = hmac_md5(&key, &[&ch.server, &blob]);
    let mut nt = proof.to_vec();
    nt.extend_from_slice(&blob);
    let mut lm = hmac_md5(&key, &[&ch.server, &client]).to_vec();
    lm.extend_from_slice(&client);
    (lm, nt)
}

/// The Authenticate (type 3) message answering `ch`.
pub fn authenticate_msg(ch: &Challenge, user: &str, domain: &str, pass: &str) -> Vec<u8> {
    let server_time = av_timestamp(&ch.target_info);
    let (mut lm, nt) = v2_responses(
        ch,
        user,
        domain,
        pass,
        client_challenge(),
        server_time.unwrap_or_else(filetime_now),
    );
    // With a server timestamp the LM response is sent as zeros (MS-NLMP).
    if server_time.is_some() {
        lm = vec![0; 24];
    }
    let unicode = ch.flags & NEG_UNICODE != 0;
    let text = |s: &str| {
        if unicode {
            utf16le(s)
        } else {
            s.as_bytes().to_vec()
        }
    };
    let fields = [lm, nt, text(domain), text(user), text(""), vec![]];
    let flags = (ch.flags
        & (NEG_UNICODE | NEG_OEM | NEG_EXTENDED | NEG_128 | NEG_56 | NEG_TARGET_INFO))
        | NEG_NTLM
        | NEG_ALWAYS_SIGN;
    let mut head = SIG.to_vec();
    head.extend_from_slice(&3u32.to_le_bytes());
    let mut payload = vec![];
    let base = 8 + 4 + 6 * 8 + 4;
    for f in &fields {
        let off = (base + payload.len()) as u32;
        head.extend_from_slice(&(f.len() as u16).to_le_bytes());
        head.extend_from_slice(&(f.len() as u16).to_le_bytes());
        head.extend_from_slice(&off.to_le_bytes());
        payload.extend_from_slice(f);
    }
    head.extend_from_slice(&flags.to_le_bytes());
    head.extend_from_slice(&payload);
    head
}

// ------------------------------------------------------------ headers

/// `DOMAIN\user` → ("DOMAIN", "user"); anything else (incl. a UPN
/// `user@corp.example`) is the user name with an empty domain.
pub fn split_login(login: &str) -> (String, String) {
    match login.split_once('\\') {
        Some((d, u)) => (d.to_string(), u.to_string()),
        None => (String::new(), login.to_string()),
    }
}

/// The NTLM-style scheme a `WWW-Authenticate`/`Proxy-Authenticate`
/// offers: "NTLM" (preferred) or "Negotiate".
pub fn offered(values: &[&str]) -> Option<&'static str> {
    let has = |s: &str| {
        values.iter().any(|v| {
            v.split(',').any(|p| {
                p.split_whitespace()
                    .next()
                    .is_some_and(|t| t.eq_ignore_ascii_case(s))
            })
        })
    };
    if has("NTLM") {
        Some("NTLM")
    } else if has("Negotiate") {
        Some("Negotiate")
    } else {
        None
    }
}

/// The token after `scheme` in a challenge header (`NTLM TlRMTVNT…`).
pub fn token(values: &[&str], scheme: &str) -> Option<Vec<u8>> {
    values.iter().find_map(|v| {
        v.split(',').find_map(|p| {
            let mut it = p.trim().splitn(2, char::is_whitespace);
            let s = it.next()?;
            let t = it.next()?.trim();
            (s.eq_ignore_ascii_case(scheme) && !t.is_empty())
                .then(|| base64_decode(t))
                .flatten()
        })
    })
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\r' | b'\n' | b'\t' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

// ------------------------------------------------------- web servers

/// Credentials for one host that asked for NTLM/Negotiate.
pub struct NtlmAuth {
    /// The only host these credentials are ever answered to.
    pub host: String,
    pub scheme: &'static str,
    domain: String,
    user: String,
    pass: String,
}

impl NtlmAuth {
    pub fn new(host: String, scheme: &'static str, login: &str, pass: &str) -> Arc<NtlmAuth> {
        let (domain, user) = split_login(login);
        Arc::new(NtlmAuth {
            host,
            scheme,
            domain,
            user,
            pass: pass.to_string(),
        })
    }

    /// `"<scheme> <base64 type 1>"`.
    pub fn opening(&self) -> String {
        format!(
            "{} {}",
            self.scheme,
            crate::engine::base64_encode(&negotiate_msg())
        )
    }

    /// `"<scheme> <base64 type 3>"` answering a challenge header set.
    pub fn answer(&self, challenge_values: &[&str]) -> Option<String> {
        let ch = parse_challenge(&token(challenge_values, self.scheme)?)?;
        let msg = authenticate_msg(&ch, &self.user, &self.domain, &self.pass);
        Some(format!(
            "{} {}",
            self.scheme,
            crate::engine::base64_encode(&msg)
        ))
    }
}

thread_local! {
    /// Set while the middleware sends its own opening leg, so that
    /// request passes straight through the chain.
    static INNER: Cell<bool> = const { Cell::new(false) };
}

/// Runs the NTLM handshake on every request to `auth.host`: the opening
/// leg is sent through the same agent (and so the same pooled
/// connection), its 401 drained, then the caller's request goes out
/// carrying the Authenticate message (and its own body).
pub struct NtlmMiddleware(pub Arc<NtlmAuth>);

impl ureq::Middleware for NtlmMiddleware {
    fn handle(
        &self,
        req: ureq::Request,
        next: ureq::MiddlewareNext,
    ) -> Result<ureq::Response, ureq::Error> {
        let auth = &self.0;
        let for_us = crate::util::host_of(req.url()).eq_ignore_ascii_case(&auth.host);
        if INNER.with(|f| f.get()) || !for_us || req.header("Authorization").is_some() {
            return next.handle(req);
        }
        INNER.with(|f| f.set(true));
        let first = req.clone().set("Authorization", &auth.opening()).call();
        INNER.with(|f| f.set(false));
        match first {
            Err(ureq::Error::Status(401, resp)) => {
                let answer = auth.answer(&resp.all("WWW-Authenticate"));
                // Read it to the end: the connection goes back to the
                // agent's pool and carries the next leg.
                let _ = resp.into_string();
                match answer {
                    Some(a) => next.handle(req.set("Authorization", &a)),
                    None => next.handle(req),
                }
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md4_and_nt_hash_vectors() {
        assert_eq!(hex(&md4(b"")), "31d6cfe0d16ae931b73c59d7e0c089c0");
        assert_eq!(hex(&md4(b"abc")), "a448017aaf21d8525fc10ae87aa6729d");
        assert_eq!(
            hex(&md4(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            )),
            "e33b4ddc9c38f2199c3e7b164fcc0536"
        );
        // MS-NLMP 4.2.2.1.2 NTOWFv1("Password")
        assert_eq!(
            hex(&md4(&utf16le("Password"))),
            "a4f49c406510bdcab6824ee7c30fd852"
        );
    }

    #[test]
    fn hmac_md5_rfc2202() {
        assert_eq!(
            hex(&hmac_md5(&[0x0b; 16], &[b"Hi There"])),
            "9294727a3638bb1c13f48ef8158bfc9d"
        );
        assert_eq!(
            hex(&hmac_md5(b"Jefe", &[b"what do ya want ", b"for nothing?"])),
            "750c783e6ab0b503eaa86e310a5db738"
        );
    }

    /// MS-NLMP 4.2.4 (NTLMv2 authentication) sample values.
    #[test]
    fn ntlmv2_spec_vectors() {
        assert_eq!(
            hex(&ntowf_v2("Password", "User", "Domain")),
            "0c868a403bfd7a93a3001ef22ef02e3f"
        );
        let mut info = vec![];
        for (id, v) in [(2u16, "Domain"), (1u16, "Server")] {
            let s = utf16le(v);
            info.extend_from_slice(&id.to_le_bytes());
            info.extend_from_slice(&(s.len() as u16).to_le_bytes());
            info.extend_from_slice(&s);
        }
        info.extend_from_slice(&[0, 0, 0, 0]);
        let ch = Challenge {
            server: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            flags: NEG_UNICODE | NEG_TARGET_INFO,
            target_info: info,
        };
        let (lm, nt) = v2_responses(&ch, "User", "Domain", "Password", [0xaa; 8], [0; 8]);
        assert_eq!(hex(&lm), "86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa");
        assert_eq!(hex(&nt[..16]), "68cd0ab851e51c96aabc927bebef6a1c");
    }

    #[test]
    fn messages_round_trip_through_their_layouts() {
        let t1 = negotiate_msg();
        assert_eq!(&t1[..8], SIG);
        assert_eq!(t1.len(), 32);
        // A type 2 with target info, as a server would send it.
        let info = [2u8, 0, 4, 0, b'C', 0, b'O', 0, 0, 0, 0, 0];
        let mut t2 = SIG.to_vec();
        t2.extend_from_slice(&2u32.to_le_bytes());
        t2.extend_from_slice(&[0, 0, 0, 0, 48, 0, 0, 0]); // empty target name
        t2.extend_from_slice(&(NEG_UNICODE | NEG_TARGET_INFO | NEG_EXTENDED).to_le_bytes());
        t2.extend_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]);
        t2.extend_from_slice(&[0; 8]);
        t2.extend_from_slice(&(info.len() as u16).to_le_bytes());
        t2.extend_from_slice(&(info.len() as u16).to_le_bytes());
        t2.extend_from_slice(&48u32.to_le_bytes());
        t2.extend_from_slice(&info);
        let ch = parse_challenge(&t2).unwrap();
        assert_eq!(ch.server, [9, 8, 7, 6, 5, 4, 3, 2]);
        assert_eq!(ch.target_info, info);
        let t3 = authenticate_msg(&ch, "bob", "CORP", "pw");
        assert_eq!(&t3[..8], SIG);
        assert_eq!(u32::from_le_bytes(t3[8..12].try_into().unwrap()), 3);
        // user field (5th security buffer) holds "bob" in UTF-16LE
        let len = u16::from_le_bytes([t3[36], t3[37]]) as usize;
        let off = u32::from_le_bytes(t3[40..44].try_into().unwrap()) as usize;
        assert_eq!(&t3[off..off + len], &utf16le("bob")[..]);
        assert!(
            parse_challenge(&t1).is_none(),
            "a type 1 is not a challenge"
        );
        assert!(parse_challenge(b"garbage").is_none());
    }

    #[test]
    fn header_helpers() {
        assert_eq!(offered(&["Negotiate", "NTLM"]), Some("NTLM"));
        assert_eq!(
            offered(&["Negotiate, Basic realm=\"x\""]),
            Some("Negotiate")
        );
        assert_eq!(offered(&["Basic realm=\"x\""]), None);
        assert_eq!(
            token(&["Basic realm=x", "NTLM TlRMTVNTUAA="], "NTLM").unwrap(),
            b"NTLMSSP\0"
        );
        assert_eq!(token(&["NTLM"], "NTLM"), None);
        assert_eq!(split_login("CORP\\bob"), ("CORP".into(), "bob".into()));
        assert_eq!(
            split_login("bob@corp.example"),
            ("".into(), "bob@corp.example".into())
        );
        assert_eq!(base64_decode("TlRMTVNTUAA=").unwrap(), b"NTLMSSP\0");
    }
}
