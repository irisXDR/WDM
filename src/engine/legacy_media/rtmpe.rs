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

//! RTMPE handshakes. The RTMP session above this transport remains
//! unchanged. Wire layout cross-checked against gortmplib's MIT implementation.

use super::{protocol_err, rtmpe_challenge::Challenge, RunErr, TaskCtl, Transport};
use crypto_bigint::{modular::ConstMontyForm, U1024, U256};
use rc4::{consts::U16, KeyInit, Rc4, StreamCipher};
use ring::{hmac, rand};
use std::sync::Arc;
use std::time::Instant;
use subtle::ConstantTimeEq;

const BLOCK: usize = 1536;
const TAG: usize = 32;
const PUBLIC: usize = 128;
const PLAYER: &[u8] = b"Genuine Adobe Flash Player 001";
const SERVER: &[u8] = b"Genuine Adobe Flash Media Server 001";
const CHALLENGE_SUFFIX: [u8; 32] = [
    0xf0, 0xee, 0xc2, 0x4a, 0x80, 0x68, 0xbe, 0xe8, 0x2e, 0x00, 0xd0, 0xd1, 0x02, 0x9e, 0x7e, 0x57,
    0x6e, 0xec, 0x5d, 0x2d, 0x29, 0x80, 0x6f, 0xab, 0x93, 0xb8, 0xe6, 0x36, 0xcf, 0xeb, 0x31, 0xae,
];

// Oakley group 2, as specified in RFC 2409 §6.2.
const PRIME_HEX: &str = concat!(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD1",
    "29024E088A67CC74020BBEA63B139B22514A08798E3404DD",
    "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245",
    "E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED",
    "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE65381",
    "FFFFFFFFFFFFFFFF"
);
const PRIME: U1024 = U1024::from_be_hex(PRIME_HEX);
crypto_bigint::const_monty_params!(Oakley, U1024, PRIME_HEX);

type GroupValue = ConstMontyForm<Oakley, { U1024::LIMBS }>;

pub(super) struct Ciphers {
    input: Rc4<U16>,
    output: Rc4<U16>,
}

impl Ciphers {
    pub(super) fn decrypt(&mut self, bytes: &mut [u8]) {
        self.input.apply_keystream(bytes);
    }

    pub(super) fn encrypt(&mut self, bytes: &mut [u8]) {
        self.output.apply_keystream(bytes);
    }
}

fn offsets(packet: &[u8; BLOCK], second_layout: bool) -> (usize, usize) {
    let sum = |start| {
        packet[start..start + 4]
            .iter()
            .map(|&b| usize::from(b))
            .sum::<usize>()
    };
    if second_layout {
        (776 + sum(772) % 728, 8 + sum(768) % 632)
    } else {
        (12 + sum(8) % 728, 772 + sum(1532) % 632)
    }
}

fn first_tag(key: &[u8], packet: &[u8; BLOCK], offset: usize) -> hmac::Tag {
    let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    mac.update(&packet[..offset]);
    mac.update(&packet[offset + TAG..]);
    mac.sign()
}

fn challenge_tag(flavor: Challenge, prefix: &[u8], digest: &[u8], data: &[u8]) -> [u8; TAG] {
    let base = hmac::Key::new(hmac::HMAC_SHA256, &[prefix, &CHALLENGE_SUFFIX].concat());
    let derived: [u8; TAG] = hmac::sign(&base, digest).as_ref().try_into().unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &derived);
    let mut tag = hmac::sign(&key, data).as_ref().try_into().unwrap();
    flavor.scramble(&mut tag, &derived);
    tag
}

fn cipher(secret: &[u8], public: &[u8]) -> Rc4<U16> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let digest = hmac::sign(&key, public);
    let mut cipher = Rc4::new(digest.as_ref()[..16].into());
    cipher.apply_keystream(&mut [0; BLOCK]);
    cipher
}

pub(super) fn connect(conn: &mut Transport, ctl: &Arc<TaskCtl>) -> Result<Ciphers, RunErr> {
    use rand::SecureRandom;
    let rng = rand::SystemRandom::new();
    let random = |buffer: &mut [u8]| rng.fill(buffer).map_err(protocol_err);
    let mut exponent_bytes = [0; 32];
    random(&mut exponent_bytes)?;
    exponent_bytes[0] |= 0x80;
    let exponent = U256::from_be_slice(&exponent_bytes);
    let public = GroupValue::new(&U1024::from(2u8))
        .pow(&exponent)
        .retrieve()
        .to_be_bytes();

    let mut hello = [0; BLOCK + 1];
    hello[0] = 6;
    let c1: &mut [u8; BLOCK] = (&mut hello[1..]).try_into().unwrap();
    random(&mut c1[8..])?;
    c1[4..8].copy_from_slice(&[128, 0, 7, 2]);
    let (digest_at, public_at) = offsets(c1, true);
    c1[public_at..public_at + PUBLIC].copy_from_slice(public.as_ref());
    let digest = first_tag(PLAYER, c1, digest_at);
    c1[digest_at..digest_at + TAG].copy_from_slice(digest.as_ref());
    conn.send(&hello)?;

    let mut answer = [0; 2 * BLOCK + 1];
    let started = Instant::now();
    let mut read = conn.receive_since(&mut answer, ctl, started)?;
    let flavor = Challenge::from_wire(answer[0]).ok_or_else(|| {
        protocol_err(format!("unsupported RTMPE handshake version {}", answer[0]))
    })?;
    while read < answer.len() {
        read += conn.receive_since(&mut answer[read..], ctl, started)?;
    }
    let s1: &[u8; BLOCK] = answer[1..=BLOCK].try_into().unwrap();
    let (digest_at, public_at) = [true, false]
        .into_iter()
        .map(|layout| offsets(s1, layout))
        .find(|&(at, _)| first_tag(SERVER, s1, at).as_ref() == &s1[at..at + TAG])
        .ok_or_else(|| protocol_err("invalid RTMPE server digest"))?;
    let s2 = &answer[BLOCK + 1..];
    let expected = challenge_tag(flavor, SERVER, digest.as_ref(), &s2[..BLOCK - TAG]);
    if !bool::from(expected.ct_eq(&s2[BLOCK - TAG..])) {
        return Err(protocol_err("invalid RTMPE server challenge"));
    }

    let peer = &s1[public_at..public_at + PUBLIC];
    let y = U1024::from_be_slice(peer);
    if y <= U1024::ONE || y >= PRIME {
        return Err(protocol_err("invalid RTMPE public key"));
    }
    let value = GroupValue::new(&y);
    let subgroup = PRIME.shr_vartime(1);
    if value.pow(&subgroup).retrieve() != U1024::ONE {
        return Err(protocol_err("invalid RTMPE public key"));
    }
    let shared = value.pow(&exponent).retrieve().to_be_bytes();
    let mut c2 = [0; BLOCK];
    random(&mut c2[..BLOCK - TAG])?;
    let tag = challenge_tag(
        flavor,
        PLAYER,
        &s1[digest_at..digest_at + TAG],
        &c2[..BLOCK - TAG],
    );
    c2[BLOCK - TAG..].copy_from_slice(&tag);
    conn.send(&c2)?;

    Ok(Ciphers {
        input: cipher(shared.as_ref(), public.as_ref()),
        output: cipher(shared.as_ref(), peer),
    })
}

#[cfg(test)]
pub(super) fn test_server_reply(
    client: &[u8],
    version: u8,
) -> (Vec<u8>, Ciphers, impl FnOnce(&[u8])) {
    assert_eq!(client[0], 6);
    let flavor = Challenge::from_wire(version).unwrap();
    let c1: &[u8; BLOCK] = client[1..].try_into().unwrap();
    let (digest_at, public_at) = offsets(c1, true);
    let client_digest = first_tag(PLAYER, c1, digest_at);
    assert_eq!(client_digest.as_ref(), &c1[digest_at..digest_at + TAG]);
    let peer = &c1[public_at..public_at + PUBLIC];

    let exponent = U256::from(0x3457u16);
    let public = GroupValue::new(&U1024::from(2u8))
        .pow(&exponent)
        .retrieve()
        .to_be_bytes();
    let shared = GroupValue::new(&U1024::from_be_slice(peer))
        .pow(&exponent)
        .retrieve()
        .to_be_bytes();
    let mut s1 = [0x59; BLOCK];
    let (digest_at, public_at) = offsets(&s1, false);
    s1[public_at..public_at + PUBLIC].copy_from_slice(public.as_ref());
    let server_digest = first_tag(SERVER, &s1, digest_at);
    s1[digest_at..digest_at + TAG].copy_from_slice(server_digest.as_ref());

    let mut s2 = [0x23; BLOCK];
    let s2_tag = challenge_tag(flavor, SERVER, client_digest.as_ref(), &s2[..BLOCK - TAG]);
    s2[BLOCK - TAG..].copy_from_slice(&s2_tag);

    (
        [&[version], s1.as_slice(), s2.as_slice()].concat(),
        Ciphers {
            input: cipher(shared.as_ref(), public.as_ref()),
            output: cipher(shared.as_ref(), peer),
        },
        move |c2: &[u8]| {
            assert_eq!(c2.len(), BLOCK);
            let tag = challenge_tag(flavor, PLAYER, server_digest.as_ref(), &c2[..BLOCK - TAG]);
            assert_eq!(tag.as_slice(), &c2[BLOCK - TAG..]);
        },
    )
}
