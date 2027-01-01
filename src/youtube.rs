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

//! YouTube, entirely inside WDM: format discovery plus the signature and
//! `n` challenges, solved by running YouTube's own player script in an
//! embedded JavaScript engine (QuickJS, compiled into the binary).
//!
//! The player is obfuscated (control-flow flattening, a scrambled string
//! table), so WDM doesn't look for decoding functions by name. It finds the
//! stream-URL builder (the function whose body sets `alr=yes` on a fresh URL
//! object) and lets the player's own URL object decode the signature and
//! rewrite `n` when it serialises, then reads the results back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

// ------------------------------------------------------------- clients

/// An InnerTube client identity.
pub struct Client {
    pub name: &'static str,
    pub id: u32,
    pub version: &'static str,
    pub extra: &'static [(&'static str, &'static str)],
    pub ua: &'static str,
    /// Its stream URLs need the player script (`n` / signature).
    pub needs_player: bool,
}

impl Client {
    pub fn context(&self) -> Value {
        let mut c = json!({
            "clientName": self.name,
            "clientVersion": self.version,
            "hl": "en",
        });
        for (k, v) in self.extra {
            c[*k] = match v.parse::<u64>() {
                Ok(n) => json!(n),
                Err(_) => json!(v),
            };
        }
        c
    }
}

const UA_DESKTOP: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Plain-URL clients: their answers carry ready stream URLs.
pub const PLAIN_CLIENTS: &[Client] = &[
    // yt-dlp and NewPipe both use visionOS as their anonymous plain-URL
    // client. With a fresh visitor token its googlevideo URLs behave as
    // ordinary resumable objects instead of short playback windows.
    Client {
        name: "VISIONOS",
        id: 101,
        version: "1.02",
        extra: &[
            ("deviceMake", "Apple"),
            ("deviceModel", "RealityDevice17,1"),
            ("userAgent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"),
            ("osName", "visionOS"),
            ("osVersion", "26.5.23O471"),
        ],
        ua: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
        needs_player: false,
    },
    Client {
        name: "ANDROID",
        id: 3,
        version: "20.10.38",
        extra: &[("androidSdkVersion", "30")],
        ua: "com.google.android.youtube/20.10.38 (Linux; U; Android 11) gzip",
        needs_player: false,
    },
    Client {
        name: "ANDROID_VR",
        id: 28,
        version: "1.62.27",
        extra: &[
            ("androidSdkVersion", "32"),
            ("deviceMake", "Oculus"),
            ("deviceModel", "Quest 3"),
            ("osName", "Android"),
            ("osVersion", "12L"),
        ],
        ua: "com.google.android.apps.youtube.vr.oculus/1.62.27 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        needs_player: false,
    },
    Client {
        name: "IOS",
        id: 5,
        version: "20.10.4",
        extra: &[
            ("deviceMake", "Apple"),
            ("deviceModel", "iPhone16,2"),
            ("osName", "iPhone"),
            ("osVersion", "18.3.2.22D82"),
        ],
        ua: "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        needs_player: false,
    },
];

/// Web clients: their stream URLs carry an `n` challenge and, for some
/// videos, a ciphered signature — both solved with the player script.
const MWEB: Client = Client {
    name: "MWEB",
    id: 2,
    version: "2.20251120.01.00",
    extra: &[],
    ua: "Mozilla/5.0 (iPad; CPU OS 16_7_10 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.6 Mobile/15E148 Safari/604.1,gzip(gfe)",
    needs_player: true,
};
const WEB: Client = Client {
    name: "WEB",
    id: 1,
    version: "2.20251120.01.00",
    extra: &[],
    ua: UA_DESKTOP,
    needs_player: true,
};

/// A YouTube video id: 11 characters of `[A-Za-z0-9_-]`.
pub fn valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// -------------------------------------------------------------- player

/// The player version YouTube currently serves (from `iframe_api`).
fn player_id(agent: &ureq::Agent) -> Result<String, String> {
    let text = agent
        .get("https://www.youtube.com/iframe_api")
        .set("User-Agent", UA_DESKTOP)
        .call()
        .map_err(|e| format!("player version: {e}"))?
        .into_string()
        .map_err(|e| format!("player version: {e}"))?;
    let marker = "/s/player/";
    let plain = text.replace("\\/", "/");
    let i = plain.find(marker).ok_or("player version not found")? + marker.len();
    let id: String = plain[i..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if id.is_empty() {
        return Err("player version not found".into());
    }
    Ok(id)
}

fn player_cache() -> &'static Mutex<HashMap<String, Arc<String>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The current player script (`base.js`), cached in memory and in the
/// data folder (it only changes when YouTube ships a new player).
pub fn player_js(agent: &ureq::Agent) -> Result<(String, Arc<String>), String> {
    let id = player_id(agent)?;
    if let Some(js) = player_cache().lock().unwrap().get(&id) {
        return Ok((id, js.clone()));
    }
    let dir = crate::store::data_dir().join("cache").join("yt-player");
    let file = dir.join(format!("{id}.js"));
    let js = match std::fs::read_to_string(&file) {
        Ok(s) if s.contains("_yt_player") => s,
        _ => {
            let url =
                format!("https://www.youtube.com/s/player/{id}/player_ias.vflset/en_US/base.js");
            let mut s = String::new();
            use std::io::Read;
            agent
                .get(&url)
                .set("User-Agent", UA_DESKTOP)
                .call()
                .map_err(|e| format!("player script: {e}"))?
                .into_reader()
                .take(16 * 1024 * 1024)
                .read_to_string(&mut s)
                .map_err(|e| format!("player script: {e}"))?;
            if !s.contains("_yt_player") {
                return Err("player script: unexpected content".into());
            }
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(&file, &s);
            s
        }
    };
    let js = Arc::new(js);
    player_cache()
        .lock()
        .unwrap()
        .insert(id.clone(), js.clone());
    Ok((id, js))
}

/// The player's signature timestamp — web clients send it so the
/// ciphers they get match this player.
pub fn signature_timestamp(js: &str) -> Option<u64> {
    let i = js.find("signatureTimestamp:")? + "signatureTimestamp:".len();
    js[i..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

/// The stream-URL builders: a top-level function assignment whose body
/// has `X.set("alr","yes");` as a statement of its own (not nested in a
/// condition or callback).
pub fn url_builders(js: &str) -> Vec<String> {
    let b = js.as_bytes();
    let mut out = vec![];
    let needle = ".set(\"alr\",\"yes\")";
    let mut from = 0;
    while let Some(off) = js[from..].find(needle) {
        let at = from + off;
        from = at + needle.len();
        // `;x.set(` or `{x.set(`: the call is a whole statement.
        let stmt = match (js[..at].rfind(';'), js[..at].rfind('{')) {
            (Some(a), Some(c)) => a.max(c),
            (Some(a), None) => a,
            (None, Some(c)) => c,
            _ => continue,
        };
        let recv = &js[stmt + 1..at];
        if recv.is_empty()
            || !recv
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
        {
            continue;
        }
        let Some(fun) = js[..at].rfind("=function(") else {
            continue;
        };
        let name_start = [
            js[..fun].rfind(';'),
            js[..fun].rfind('\n'),
            js[..fun].rfind('}'),
        ]
        .into_iter()
        .flatten()
        .max()
        .map(|i| i + 1)
        .unwrap_or(0);
        let name = &js[name_start..fun];
        let ok_name = !name.is_empty()
            && !name.as_bytes()[0].is_ascii_digit()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c == b'.');
        if !ok_name {
            continue;
        }
        // Brace depth from the function body's `{` to the statement.
        let Some(open) = js[fun..].find('{').map(|i| fun + i) else {
            continue;
        };
        let depth = b[open..=stmt].iter().fold(0i32, |d, c| match c {
            b'{' => d + 1,
            b'}' => d - 1,
            _ => d,
        });
        if depth == 1 && !out.iter().any(|n: &String| n == name) {
            out.push(name.to_string());
        }
    }
    out
}

/// Browser objects the player touches while it loads, as inert stubs.
const PRELUDE: &str = r#"
var __stub = new Proxy(function(){}, {
  get: function(t, k) {
    if (k === Symbol.toPrimitive) return function(){ return ""; };
    if (k === "toString" || k === "valueOf") return function(){ return ""; };
    if (k === Symbol.iterator) return function*(){};
    if (k === "length") return 0;
    if (k === "then") return undefined;
    return __stub;
  },
  apply: function(){ return __stub; },
  construct: function(){ return __stub; },
  set: function(){ return true; }
});
var window = globalThis, self = globalThis, top = globalThis, parent = globalThis;
var document = __stub, localStorage = __stub, sessionStorage = __stub, screen = __stub, customElements = __stub;
var navigator = { userAgent: "Mozilla/5.0", platform: "Win32", language: "en", languages: ["en"] };
var location = { href: "https://www.youtube.com/watch?v=wdm", hostname: "www.youtube.com", host: "www.youtube.com",
  protocol: "https:", origin: "https://www.youtube.com", search: "?v=wdm", hash: "", pathname: "/watch", port: "" };
var XMLHttpRequest = function(){ return __stub; }; XMLHttpRequest.prototype = {};
var setTimeout = function(){ return 0; }, clearTimeout = function(){}, setInterval = function(){ return 0; },
  clearInterval = function(){}, requestAnimationFrame = function(){ return 0; }, cancelAnimationFrame = function(){},
  queueMicrotask = function(){};
var performance = { now: function(){ return 0; }, timing: {}, mark: function(){}, measure: function(){} };
var MutationObserver = function(){ return __stub; }, IntersectionObserver = function(){ return __stub; },
  ResizeObserver = function(){ return __stub; }, Image = function(){ return __stub; };
var HTMLElement = function(){}, Element = function(){}, Node = function(){}, Event = function(){},
  CustomEvent = function(){}, EventTarget = function(){}, HTMLVideoElement = function(){}, MediaSource = undefined;
var getComputedStyle = function(){ return __stub; }, matchMedia = function(){ return __stub; },
  addEventListener = function(){}, removeEventListener = function(){}, dispatchEvent = function(){ return true; };
var fetch = function(){ return new Promise(function(){}); }, trustedTypes = undefined;
if (typeof Intl === "undefined") { var Intl = __stub; }
if (typeof TextEncoder === "undefined") { var TextEncoder = function(){ return __stub; }; }
if (typeof TextDecoder === "undefined") { var TextDecoder = function(){ return __stub; }; }
if (typeof URL === "undefined") { var URL = function(){ return __stub; }; }
"#;

/// Runs each challenge through every builder; a value is kept only when
/// all builders that answered agree.
const HARNESS: &str = r#"
globalThis.__wdmSolve = function (req) {
  req = JSON.parse(req);
  var builders = globalThis.__wdmB || [];
  function run(nv, sv) {
    var seen = {}, value = null, count = 0;
    for (var i = 0; i < builders.length; i++) {
      try {
        var url = builders[i]("https://youtube.com/watch?v=wdm", "s",
          sv === null ? undefined : encodeURIComponent(sv));
        if (nv !== null) url.set("n", nv);
        var proto = Object.getPrototypeOf(url);
        var keys = Object.keys(proto).concat(Object.getOwnPropertyNames(proto));
        for (var k = 0; k < keys.length; k++) {
          if (["constructor", "set", "get", "clone"].indexOf(keys[k]) < 0) { url[keys[k]](); break; }
        }
        var r;
        if (nv !== null) { r = url.get("n"); }
        else { r = url.get("s"); r = r ? decodeURIComponent(r) : null; }
        if (typeof r === "string" && !seen[r]) { seen[r] = 1; value = r; count++; }
      } catch (e) {}
    }
    return count === 1 ? value : null;
  }
  var out = { n: {}, sig: {} };
  (req.n || []).forEach(function (v) { out.n[v] = run(v, null); });
  (req.sig || []).forEach(function (v) { out.sig[v] = run(null, v); });
  return JSON.stringify(out);
};
"#;

/// Answers to a batch of challenges (`None` = couldn't solve).
#[derive(Debug, Default)]
pub struct Solved {
    pub n: HashMap<String, Option<String>>,
    pub sig: HashMap<String, Option<String>>,
}

/// Solve `n` and signature challenges with this player script, in a
/// fresh QuickJS sandbox on its own thread (bounded time and memory).
pub fn solve(js: &str, ns: &[String], sigs: &[String]) -> Result<Solved, String> {
    let builders = url_builders(js);
    if builders.is_empty() {
        return Err("player: stream-URL builder not found".into());
    }
    let end = js
        .rfind("})(_yt_player);")
        .ok_or("player: unexpected structure")?;
    let mut player = String::with_capacity(js.len() + 128);
    player.push_str(&js[..end]);
    player.push_str(";globalThis.__wdmB=[");
    player.push_str(&builders.join(","));
    player.push_str("];");
    player.push_str(&js[end..]);
    let req = json!({ "n": ns, "sig": sigs }).to_string();
    let out = std::thread::Builder::new()
        .name("wdm-yt-js".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || run_js(&player, &req))
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "player script crashed the solver".to_string())??;
    let v: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
    let pick = |k: &str| -> HashMap<String, Option<String>> {
        v[k].as_object()
            .map(|o| {
                o.iter()
                    .map(|(c, r)| (c.clone(), r.as_str().map(|s| s.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok(Solved {
        n: pick("n"),
        sig: pick("sig"),
    })
}

fn run_js(player: &str, req: &str) -> Result<String, String> {
    use rquickjs::{CatchResultExt, Context, Function, Runtime};
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(768 * 1024 * 1024);
    rt.set_max_stack_size(48 * 1024 * 1024);
    let deadline = Instant::now() + Duration::from_secs(60);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    // Browsers run the player as a sloppy-mode script (it reads
    // `var window=this` inside its wrapper); rquickjs defaults to strict.
    let sloppy = || {
        let mut o = rquickjs::context::EvalOptions::default();
        o.global = true;
        o.strict = false;
        o
    };
    ctx.with(|ctx| -> Result<String, String> {
        ctx.eval_with_options::<(), _>(PRELUDE, sloppy())
            .catch(&ctx)
            .map_err(|e| format!("solver setup: {e}"))?;
        ctx.eval_with_options::<(), _>(player, sloppy())
            .catch(&ctx)
            .map_err(|e| format!("player script: {e}"))?;
        ctx.eval_with_options::<(), _>(HARNESS, sloppy())
            .catch(&ctx)
            .map_err(|e| format!("solver: {e}"))?;
        let f: Function = ctx
            .globals()
            .get("__wdmSolve")
            .map_err(|e| format!("solver: {e}"))?;
        f.call::<_, String>((req.to_string(),))
            .catch(&ctx)
            .map_err(|e| format!("solver: {e}"))
    })
}

// -------------------------------------------------------------- formats

fn query(url: &str, key: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn with_param(url: &str, key: &str, value: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return url.to_string();
    };
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| k != key)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    u.query_pairs_mut()
        .clear()
        .extend_pairs(pairs)
        .append_pair(key, value);
    u.to_string()
}

fn formats_mut(d: &mut Value) -> Vec<&mut Value> {
    let mut out = vec![];
    if let Some(sd) = d.get_mut("streamingData").and_then(|v| v.as_object_mut()) {
        for (k, v) in sd.iter_mut() {
            if k == "formats" || k == "adaptiveFormats" {
                if let Some(a) = v.as_array_mut() {
                    out.extend(a.iter_mut());
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Playback {
    Unavailable,
    Track,
    Video,
    Ladder,
}

fn playback(d: &Value) -> Playback {
    let streams = &d["streamingData"];
    if ["hlsManifestUrl", "dashManifestUrl"]
        .into_iter()
        .any(|key| streams[key].as_str().is_some_and(|url| !url.is_empty()))
    {
        return Playback::Ladder;
    }
    if d["videoDetails"]["isLive"].as_bool() == Some(true) {
        return Playback::Unavailable;
    }

    let has_url = |f: &Value| f["url"].as_str().is_some_and(|url| !url.is_empty());
    let adaptive = streams["adaptiveFormats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| has_url(f));
    let mut audio = false;
    let mut video = false;
    for format in adaptive {
        let mime = format["mimeType"].as_str().unwrap_or("");
        audio |= mime.starts_with("audio/");
        video |= mime.starts_with("video/");
    }
    if audio && video {
        return Playback::Ladder;
    }
    let progressive = streams["formats"]
        .as_array()
        .into_iter()
        .flatten()
        .any(has_url);
    if progressive {
        Playback::Video
    } else if video || audio {
        Playback::Track
    } else {
        Playback::Unavailable
    }
}

/// Turn every stream of a web-client answer into a replayable URL:
/// ciphered signatures are decoded and appended under their `sp` name,
/// and `n` is rewritten — all with the player's own code. Streams that
/// can't be solved are dropped rather than handed out broken.
pub fn decipher(d: &mut Value, js: &str) -> Result<(), String> {
    let mut ns = vec![];
    let mut sigs = vec![];
    for f in formats_mut(d) {
        let (url, s) = match f["signatureCipher"].as_str().or(f["cipher"].as_str()) {
            Some(c) => {
                let q: HashMap<String, String> = url::form_urlencoded::parse(c.as_bytes())
                    .into_owned()
                    .collect();
                (
                    q.get("url").cloned().unwrap_or_default(),
                    q.get("s").cloned(),
                )
            }
            None => (f["url"].as_str().unwrap_or("").to_string(), None),
        };
        if let Some(s) = s {
            sigs.push(s);
        }
        if let Some(n) = query(&url, "n") {
            ns.push(n);
        }
    }
    ns.sort();
    ns.dedup();
    sigs.sort();
    sigs.dedup();
    if ns.is_empty() && sigs.is_empty() {
        return Ok(());
    }
    let solved = solve(js, &ns, &sigs)?;
    for f in formats_mut(d) {
        let mut url;
        if let Some(c) = f["signatureCipher"].as_str().or(f["cipher"].as_str()) {
            let q: HashMap<String, String> = url::form_urlencoded::parse(c.as_bytes())
                .into_owned()
                .collect();
            url = q.get("url").cloned().unwrap_or_default();
            let sp = q.get("sp").cloned().unwrap_or_else(|| "signature".into());
            match q
                .get("s")
                .and_then(|s| solved.sig.get(s))
                .cloned()
                .flatten()
            {
                Some(sig) => url = with_param(&url, &sp, &sig),
                None => url.clear(),
            }
        } else {
            url = f["url"].as_str().unwrap_or("").to_string();
        }
        if !url.is_empty() {
            if let Some(n) = query(&url, "n") {
                match solved.n.get(&n).cloned().flatten() {
                    Some(nn) => url = with_param(&url, "n", &nn),
                    None => url.clear(),
                }
            }
        }
        if let Some(o) = f.as_object_mut() {
            o.remove("signatureCipher");
            o.remove("cipher");
            if url.is_empty() {
                o.remove("url");
            } else {
                o.insert("url".into(), json!(url));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------ resolver

fn cookie(cookies: &str, name: &str) -> Option<String> {
    cookies.split(';').find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// `SAPISIDHASH` authorisation for the signed-in web session.
fn sapisid_hash(sapisid: &str, now: u64) -> String {
    use sha1::Digest;
    let origin = "https://www.youtube.com";
    let h = sha1::Sha1::digest(format!("{now} {sapisid} {origin}").as_bytes());
    let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
    format!("SAPISIDHASH {now}_{hex}")
}

/// Fetch the visitor token YouTube expects on InnerTube calls. yt-dlp
/// reads it from the watch page; NewPipe uses this lightweight `visitor_id`
/// endpoint. The token is not a credential, but without it anonymous
/// clients are often told to "sign in to confirm you're not a bot". Keep
/// it for half an hour per session rather than on every re-mint.
fn visitor_data(agent: &ureq::Agent, c: &Client, cookies: Option<&str>) -> Option<String> {
    struct Cached {
        at: Instant,
        value: String,
    }
    static CACHE: OnceLock<Mutex<HashMap<u64, Cached>>> = OnceLock::new();
    let key = cookies.map_or(0, |cookies| {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hasher::write(&mut hash, cookies.as_bytes());
        std::hash::Hasher::finish(&hash)
    });
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache.lock().unwrap().get(&key) {
        if cached.at.elapsed() < Duration::from_secs(30 * 60) {
            return Some(cached.value.clone());
        }
    }
    let api = "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";
    let body = json!({ "context": { "client": c.context() } });
    let mut req = agent
        .post(api)
        .set("Content-Type", "application/json")
        .set("User-Agent", c.ua)
        .set("X-YouTube-Client-Name", &c.id.to_string())
        .set("X-YouTube-Client-Version", c.version)
        .set("Origin", "https://www.youtube.com");
    if let Some(ck) = cookies.filter(|s| !s.trim().is_empty()) {
        req = req.set("Cookie", ck);
    }
    let text = req.send_string(&body.to_string()).ok()?.into_string().ok()?;
    let data: Value = serde_json::from_str(&text).ok()?;
    let value = data["responseContext"]["visitorData"]
        .as_str()
        .filter(|s| !s.is_empty())?
        .to_string();
    cache.lock().unwrap().insert(
        key,
        Cached {
            at: Instant::now(),
            value: value.clone(),
        },
    );
    Some(value)
}

fn innertube(
    agent: &ureq::Agent,
    c: &Client,
    video_id: &str,
    sts: Option<u64>,
    cookies: Option<&str>,
    start_secs: u64,
) -> Result<Value, String> {
    let mut body = json!({
        "context": { "client": c.context() },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let mut playback = json!({ "html5Preference": "HTML5_PREF_WANTS" });
    if let Some(t) = sts {
        playback["signatureTimestamp"] = json!(t);
    }
    body["playbackContext"] = json!({ "contentPlaybackContext": playback });
    if start_secs > 0 {
        body["startTimeSecs"] = json!(start_secs);
    }
    let api = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
    let mut req = agent
        .post(api)
        .set("Content-Type", "application/json")
        .set("User-Agent", c.ua)
        .set("X-YouTube-Client-Name", &c.id.to_string())
        .set("X-YouTube-Client-Version", c.version)
        .set("Origin", "https://www.youtube.com");
    if let Some(visitor) = visitor_data(agent, c, cookies) {
        req = req.set("X-Goog-Visitor-Id", &visitor);
    }
    if let Some(ck) = cookies.filter(|s| !s.trim().is_empty()) {
        req = req.set("Cookie", ck);
        let sap = cookie(ck, "SAPISID").or_else(|| cookie(ck, "__Secure-3PAPISID"));
        if let Some(sap) = sap {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            req = req
                .set("Authorization", &sapisid_hash(&sap, now))
                .set("X-Origin", "https://www.youtube.com")
                .set("X-Goog-AuthUser", "0");
        }
    }
    let resp = req
        .send_string(&body.to_string())
        .map_err(|e| format!("{}: {e}", c.name))?;
    let text = resp.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn reason(d: &Value) -> String {
    let ps = &d["playabilityStatus"];
    let status = ps["status"].as_str().unwrap_or("");
    let why = ps["reason"].as_str().unwrap_or("");
    format!("{status} {why}").trim().to_string()
}

/// Find a player answer with a playable rendition ladder, keeping a
/// progressive or single-track answer available if no ladder is offered.
/// Plain-URL clients run first, followed by the signed-in and mobile web
/// clients with their stream URLs resolved by the player script.
pub fn player_data(
    agent: &ureq::Agent,
    video_id: &str,
    cookies: Option<&str>,
    start_secs: u64,
) -> Result<Value, String> {
    if !valid_video_id(video_id) {
        return Err("bad video id".into());
    }
    let mut why = vec![];
    let mut fallback = None;
    let mut best = Playback::Unavailable;
    let mut consider = |client: &Client, result: Result<Value, String>| match result {
        Ok(data) => {
            let quality = playback(&data);
            if quality == Playback::Ladder {
                return Some(data);
            }
            if quality > best {
                best = quality;
                fallback = Some(data);
            } else if quality == Playback::Unavailable {
                why.push(format!("{}: {}", client.name, reason(&data)));
            }
            None
        }
        Err(error) => {
            why.push(error);
            None
        }
    };
    for c in PLAIN_CLIENTS {
        if let Some(data) = consider(c, innertube(agent, c, video_id, None, None, start_secs)) {
            return Ok(data);
        }
    }
    let (_, js) = match player_js(agent) {
        Ok(player) => player,
        Err(error) => return fallback.ok_or(error),
    };
    let sts = signature_timestamp(&js);
    let signed_in = cookies.is_some_and(|c| {
        cookie(c, "SAPISID").is_some() || cookie(c, "__Secure-3PAPISID").is_some()
    });
    let mut web: Vec<(&Client, Option<&str>)> = vec![];
    if signed_in {
        web.push((&WEB, cookies));
    }
    web.push((&MWEB, None));
    for (c, ck) in web {
        debug_assert!(c.needs_player);
        let response = innertube(agent, c, video_id, sts, ck, start_secs).and_then(|mut data| {
            decipher(&mut data, &js).map_err(|error| format!("{}: {error}", c.name))?;
            Ok(data)
        });
        if let Some(data) = consider(c, response) {
            return Ok(data);
        }
    }
    fallback.ok_or_else(|| format!("no playable formats ({})", why.join("; ")))
}

/// A fresh replayable URL for one stream (`itag`) of a video, starting
/// at `start_secs` — the first client whose answer has that stream wins
/// (plain-URL clients, then the web clients with their challenges
/// solved by the player script).
pub fn stream_url(
    agent: &ureq::Agent,
    video_id: &str,
    itag: u64,
    cookies: Option<&str>,
    start_secs: u64,
) -> Result<String, String> {
    stream_url_with_client(agent, video_id, itag, cookies, start_secs, None)
}

/// `stream_url`, preferring the InnerTube client named by an existing
/// googlevideo URL. WebM/MP4 bytes are not interchangeable across client
/// mint families on every video: a resumed range must come from the same
/// representation, not merely the same itag.
pub fn stream_url_with_client(
    agent: &ureq::Agent,
    video_id: &str,
    itag: u64,
    cookies: Option<&str>,
    start_secs: u64,
    preferred_client: Option<&str>,
) -> Result<String, String> {
    if !valid_video_id(video_id) {
        return Err("bad video id".into());
    }
    let wanted = preferred_client.map(str::trim).filter(|s| !s.is_empty());
    let mut plain: Vec<&Client> = vec![];
    if let Some(want) = wanted {
        plain.extend(
            PLAIN_CLIENTS
                .iter()
                .filter(|c| c.name.eq_ignore_ascii_case(want)),
        );
    }
    for c in PLAIN_CLIENTS {
        if !plain.iter().any(|already| std::ptr::eq(*already, c)) {
            plain.push(c);
        }
    }
    let try_plain = || {
        for c in &plain {
            if let Ok(d) = innertube(agent, c, video_id, None, None, start_secs) {
                if let Some(u) = pick_itag(&d, itag) {
                    return Some(u);
                }
            }
        }
        None
    };
    let signed_in = cookies.is_some_and(|c| {
        cookie(c, "SAPISID").is_some() || cookie(c, "__Secure-3PAPISID").is_some()
    });
    let mut web: Vec<(&Client, Option<&str>)> = vec![];
    if let Some(want) = wanted {
        if WEB.name.eq_ignore_ascii_case(want)
            && !web.iter().any(|(already, _)| std::ptr::eq(*already, &WEB))
        {
            web.push((&WEB, cookies.filter(|_| signed_in)));
        }
        if MWEB.name.eq_ignore_ascii_case(want)
            && !web.iter().any(|(already, _)| std::ptr::eq(*already, &MWEB))
        {
            web.push((&MWEB, None));
        }
    }
    if signed_in && !web.iter().any(|(already, _)| std::ptr::eq(*already, &WEB)) {
        web.push((&WEB, cookies));
    }
    if !web.iter().any(|(already, _)| std::ptr::eq(*already, &MWEB)) {
        web.push((&MWEB, None));
    }
    let try_web = || {
        let (_, js) = player_js(agent).ok()?;
        let sts = signature_timestamp(&js);
        for (c, ck) in &web {
            if let Ok(mut d) = innertube(agent, c, video_id, sts, *ck, start_secs) {
                if decipher(&mut d, &js).is_ok() {
                    if let Some(u) = pick_itag(&d, itag) {
                        return Some(u);
                    }
                }
            }
        }
        None
    };
    // A re-mint of a WEB/MWEB object must try that same representation
    // before the plainer clients; cipher solving is the price of keeping
    // resumed bytes interchangeable. Ordinary fresh mints prefer the plain
    // clients so the JavaScript solver stays a fallback.
    let web_first = wanted.is_some_and(|want| {
        WEB.name.eq_ignore_ascii_case(want) || MWEB.name.eq_ignore_ascii_case(want)
    });
    let found = if web_first {
        try_web().or_else(try_plain)
    } else {
        try_plain().or_else(try_web)
    };
    found.ok_or_else(|| format!("itag {itag} is not offered any more"))
}

/// The plain URL of `itag` in a player answer, if any.
pub fn pick_itag(d: &Value, itag: u64) -> Option<String> {
    ["adaptiveFormats", "formats"].iter().find_map(|k| {
        d["streamingData"][k].as_array()?.iter().find_map(|f| {
            (f["itag"].as_u64()? == itag)
                .then(|| f["url"].as_str().map(|s| s.to_string()))
                .flatten()
        })
    })
}

/// A plain agent for callers without engine options (the native host).
pub fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .tls_config(crate::net::tls_config())
        .timeout(Duration::from_secs(30))
        .resolver(crate::net::resolve_v4_first)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_replayable_youtube_formats_and_manifests() {
        let mut data = json!({"streamingData": {
            "serverAbrStreamingUrl": "https://cdn.googlevideo.com/videoplayback?sabr=1",
            "adaptiveFormats": [
                {"itag": 137, "mimeType": "video/mp4"},
                {"itag": 140, "mimeType": "audio/mp4"}
            ]
        }});
        assert_eq!(playback(&data), Playback::Unavailable);
        data["streamingData"]["adaptiveFormats"][1]["url"] =
            json!("https://cdn.googlevideo.com/videoplayback?itag=140");
        assert_eq!(playback(&data), Playback::Track);
        data["streamingData"]["formats"] = json!([
            {"itag": 18, "url": "https://cdn.googlevideo.com/videoplayback?itag=18"}
        ]);
        assert_eq!(playback(&data), Playback::Video);
        data["streamingData"]["adaptiveFormats"][0]["url"] =
            json!("https://cdn.googlevideo.com/videoplayback?itag=137");
        assert_eq!(playback(&data), Playback::Ladder);
        data["videoDetails"] = json!({"isLive": true});
        assert_eq!(playback(&data), Playback::Unavailable);
        data["streamingData"]["dashManifestUrl"] =
            json!("https://manifest.googlevideo.com/api/manifest/dash");
        assert_eq!(playback(&data), Playback::Ladder);
    }

    /// A tiny stand-in with the real player's shape: an IIFE over
    /// `_yt_player`, a URL class with set/get/serialise/clone that
    /// rewrites `n` when built with the transform flag, and a builder
    /// that sets `alr=yes` and stores the decoded signature — plus a
    /// decoy that sets `alr` inside a condition.
    const MINI_PLAYER: &str = r#"var _yt_player={};(function(g){var window=this;var NT,SG,lm,x;
g.hm=function(a,b){this.q={};this.B=!!b;var p=a.split("?");this.base=p[0];(p[1]||"").split("&").forEach(function(kv){if(kv){var i=kv.indexOf("=");this.q[kv.slice(0,i)]=kv.slice(i+1)}},this)};
g.hm.prototype.set=function(a,b){this.q[a]=b};
g.hm.prototype.get=function(a){return this.q[a]||null};
g.hm.prototype.nf=function(){if(this.B&&this.q.n){this.q.n=NT(this.q.n);this.B=!1}var s=[];for(var k in this.q)s.push(k+"="+this.q[k]);return this.base+"?"+s.join("&")};
g.hm.prototype.clone=function(){return this};
NT=function(a){return a.split("").reverse().join("")+"_x"};
SG=function(a){a=a.split("");a.reverse();a.splice(0,2);return a.join("")};
x=function(a){var d=new g.hm(a);d.get("alr")||d.set("alr","yes");return d};
lm=function(a,b,c){b=b===void 0?"":b;c=c===void 0?"":c;a=new g.hm(a,!0);a.set("alr","yes");c&&a.set(b,encodeURIComponent(SG(decodeURIComponent(c))));return a};
var signatureTimestamp={signatureTimestamp:20774};new g.hm("https://x/?a=1");document.createElement("video").canPlayType("x");})(_yt_player);"#;

    #[test]
    fn finds_only_the_statement_level_builder() {
        assert_eq!(url_builders(MINI_PLAYER), vec!["lm".to_string()]);
        assert_eq!(signature_timestamp(MINI_PLAYER), Some(20774));
    }

    #[test]
    fn solves_n_and_signature_with_the_players_own_code() {
        let s = solve(
            MINI_PLAYER,
            &["abc".into(), "Xy1-".into()],
            &["abcdef".into()],
        )
        .unwrap();
        assert_eq!(s.n["abc"].as_deref(), Some("cba_x"));
        assert_eq!(s.n["Xy1-"].as_deref(), Some("-1yX_x"));
        assert_eq!(s.sig["abcdef"].as_deref(), Some("dcba"));
    }

    #[test]
    fn decipher_rewrites_streams_and_drops_unsolvable_ones() {
        let mut d = json!({"streamingData": {
            "formats": [{"itag": 18, "url": "https://r1.googlevideo.com/videoplayback?itag=18&n=abc&x=1"}],
            "adaptiveFormats": [
                {"itag": 137, "signatureCipher": "s=abcdef&sp=sig&url=https%3A%2F%2Fr1.googlevideo.com%2Fvideoplayback%3Fitag%3D137%26n%3Dqq"},
                {"itag": 140, "url": "https://r1.googlevideo.com/videoplayback?itag=140"}
            ]
        }});
        decipher(&mut d, MINI_PLAYER).unwrap();
        let sd = &d["streamingData"];
        assert_eq!(
            sd["formats"][0]["url"],
            "https://r1.googlevideo.com/videoplayback?itag=18&x=1&n=cba_x"
        );
        let u137 = sd["adaptiveFormats"][0]["url"].as_str().unwrap();
        assert!(
            u137.contains("sig=dcba") && u137.contains("n=qq_x"),
            "{u137}"
        );
        assert!(sd["adaptiveFormats"][0].get("signatureCipher").is_none());
        // No challenge on this one: untouched.
        assert_eq!(
            sd["adaptiveFormats"][1]["url"],
            "https://r1.googlevideo.com/videoplayback?itag=140"
        );
        assert_eq!(pick_itag(&d, 137).as_deref(), Some(u137));
        assert_ne!(playback(&d), Playback::Unavailable);
    }

    #[test]
    fn a_player_without_a_builder_is_refused() {
        let r = solve(
            "var _yt_player={};(function(g){})(_yt_player);",
            &["a".into()],
            &[],
        );
        assert!(r.unwrap_err().contains("builder"));
    }

    #[test]
    fn ids_cookies_and_session_hash() {
        assert!(valid_video_id("aqz-KE-bpKQ"));
        assert!(!valid_video_id("aqz-KE-bpK"));
        assert!(!valid_video_id("--version x"));
        let ck = "PREF=x; SAPISID=abc123/def; HSID=z";
        assert_eq!(cookie(ck, "SAPISID").as_deref(), Some("abc123/def"));
        // sha1("1700000000 abc123/def https://www.youtube.com")
        let h = sapisid_hash("abc123/def", 1_700_000_000);
        assert!(
            h.starts_with("SAPISIDHASH 1700000000_")
                && h.len() == "SAPISIDHASH 1700000000_".len() + 40
        );
        let client = |name| PLAIN_CLIENTS.iter().find(|c| c.name == name).unwrap();
        assert_eq!(PLAIN_CLIENTS[0].name, "VISIONOS");
        assert_eq!(client("VISIONOS").id, 101);
        assert_eq!(client("VISIONOS").context()["osName"], "visionOS");
        assert_eq!(client("ANDROID").context()["androidSdkVersion"], 30);
        assert_eq!(client("ANDROID_VR").context()["androidSdkVersion"], 32);
    }

    /// Opt-in, against live YouTube (public video; isolate the player
    /// cache with WDM_DATA_DIR): `WDM_LIVE_YT=<id> cargo test -p wdm
    /// --lib live_youtube_native -- --ignored --nocapture`. Downloads the
    /// current player, solves a real MWEB answer's `n`, and checks
    /// googlevideo serves the bytes (an unsolved `n` gets 403).
    #[test]
    #[ignore]
    fn live_youtube_native() {
        let Ok(id) = std::env::var("WDM_LIVE_YT") else {
            return;
        };
        let a = agent();
        let (pid, js) = player_js(&a).expect("player");
        let sts = signature_timestamp(&js);
        println!("player {pid} ({} bytes), sts {:?}", js.len(), sts);
        let t = Instant::now();
        let mut d = innertube(&a, &MWEB, &id, sts, None, 0).expect("mweb");
        println!("MWEB: {}", reason(&d));
        let counts = |response: &Value| {
            let formats = ["formats", "adaptiveFormats"]
                .into_iter()
                .filter_map(|key| response["streamingData"][key].as_array())
                .flatten();
            let total = formats.clone().count();
            let urls = formats.clone().filter(|f| f["url"].is_string()).count();
            let ciphers = formats
                .filter(|f| f["signatureCipher"].is_string() || f["cipher"].is_string())
                .count();
            (
                total,
                urls,
                ciphers,
                response["streamingData"]["serverAbrStreamingUrl"].is_string(),
            )
        };
        println!(
            "MWEB formats before (total, direct URLs, ciphered URLs, server ABR): {:?}",
            counts(&d)
        );
        decipher(&mut d, &js).expect("decipher");
        println!("MWEB formats after: {:?}", counts(&d));
        println!("solved in {:?}", t.elapsed());
        let f = ["adaptiveFormats", "formats"]
            .into_iter()
            .filter_map(|key| d["streamingData"][key].as_array())
            .flatten()
            .filter(|f| f["url"].is_string())
            .min_by_key(|f| {
                f["contentLength"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(u64::MAX)
            })
            .expect("a replayable progressive or adaptive stream")
            .clone();
        let r = a
            .get(f["url"].as_str().unwrap())
            .set("User-Agent", MWEB.ua)
            .set("Range", "bytes=0-1023")
            .call()
            .expect("googlevideo refused the solved URL");
        println!("itag {} -> HTTP {}", f["itag"], r.status());
        assert_eq!(r.status(), 206);
        // Mid-download re-mint path: a fresh URL for one stream at 30 s.
        let u = stream_url(&a, &id, f["itag"].as_u64().unwrap(), None, 30).expect("re-mint");
        let r = a
            .get(&u)
            .set("User-Agent", UA_DESKTOP)
            .set("Range", "bytes=0-1023")
            .call()
            .expect("re-minted URL refused");
        println!("re-minted itag {} -> HTTP {}", f["itag"], r.status());
        let all = player_data(&a, &id, None, 0).expect("player_data");
        println!(
            "player_data: {} adaptive streams",
            all["streamingData"]["adaptiveFormats"]
                .as_array()
                .map(|x| x.len())
                .unwrap_or(0)
        );
    }
}
