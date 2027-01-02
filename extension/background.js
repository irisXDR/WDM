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

// WDM Integration Module background worker.
// Intercepts browser downloads inside onDeterminingFilename (the browser
// holds the file while we ask the app, so no cancel-then-retry), forwards
// POST bodies, browser proxy and cookie context to WDM, enforces the app's
// File-Types/exclusion rules, force-attaches browser-opened types, sniffs
// media per tab, and drives the toolbar badge.

const HOST = "com.wdm.host";
const RULES_TTL = 15e3;   // re-ask the app for Options every 15s
const POST_TTL = 60e3;    // POST bodies die fast: the form link expires
const ALT_TTL = 10e3;     // Alt+click bypass is valid for one download
const ASK_TIMEOUT = 4e3;  // app must answer or the browser download wins
const MAX_MEDIA = 256;
const MAX_POST = 64;

// Types a browser renders inline; captured via DNR only when the app's
// File Types list wants them (the user's own choice).
const BROWSER_OPENED = ["pdf", "mp3", "m4a", "aac", "ogg", "opus", "wav",
    "flac", "mp4", "m4v", "webm", "mov", "txt", "epub"];
// Fallback type list when the app can't be reached (mirrors the Options
// File Types defaults), and the last-resort extension fallback.
const DEFAULT_TYPES = "3gp 7z aac ace aif arj asf avi bin bz2 cab dmg doc docx epub exe flac gz gzip img iso jar lzh m4a m4v mkv mov mp3 mp4 mpa mpe mpeg mpg msi msu ogg ogv pdf ppt pptx psd qt rar rm rmvb sit sitx tar tif tiff torrent ts vsix wav wma wmv wpl xls xlsx zip zst";
const SKIP_EXT = /\.(html?|xhtml|shtml|php[0-9]?|aspx?|jsp|cfm|css|js|json|xml|svg|woff2?|ttf|otf|eot|ico|png|jpe?g|gif|webp|avif|bmp)$/i;
const MEDIA_EXT = /\.(m3u8|mpd|f4m|mp4|m4v|webm|mov|mkv|flv|avi|wmv|mp3|m4a|aac|ogg|opus|wav|flac|ts)(\?|#|$)/i;
const MEDIA_MIME = /^(video|audio)\//i;

const media = new Map();       // tabId -> [{url,referer,filename,mime,t}]
const postCache = new Map();   // url -> {body,type,t}
const altBypass = new Map();   // url -> t
const tabBorn = new Map();     // tabId -> {url,t}  (recent tabs, for cleanup)
let rulesCache = null;         // {types:Set, excluded:[], minKb, capture, ver, at}
let rulesAt = 0;
let rulesStoredJson = "";      // avoid rewriting an unchanged rule catalog every TTL

const i18n = (k, fb) => {
    try { return chrome.i18n.getMessage(k) || fb; } catch (e) { return fb; }
};

// ---------------------------------------------------------------- native host
let nativeErr = ""; // last native-messaging error text — why a call failed
// One host process stays connected for the session (it also keeps the MV3
// worker alive): no process
// start per question, so a captured download is answered at once. Each
// request carries a `_rid` the host echoes back. Slow work (manifest
// fetches, YouTube signatures) gets its own one-shot host so it never
// holds up a download decision.
const SLOW_CMDS = new Set(["media_ladder", "site_media", "yt_formats"]);
const PORT_RETRY = 30e3;
let port = null;
let portDownAt = 0;
let portRid = 0;
const portWait = new Map(); // rid -> {done(resp), retry()}
function openPort() {
    if (port) return port;
    if (Date.now() - portDownAt < PORT_RETRY || !chrome.runtime.connectNative) return null;
    let p;
    try { p = chrome.runtime.connectNative(HOST); } catch (e) {
        portDownAt = Date.now();
        nativeErr = String(e);
        return null;
    }
    p.onMessage.addListener((m) => {
        let rid = m && m._rid;
        // An older host answers in order without the tag. A tagged reply
        // whose request timed out is dropped: handing it to the next waiter
        // would shift every later answer by one.
        if (rid == null) rid = portWait.keys().next().value;
        const w = portWait.get(rid);
        if (!w) return;
        portWait.delete(rid);
        if (m && typeof m === "object") delete m._rid;
        nativeErr = "";
        w.done(m);
    });
    p.onDisconnect.addListener(() => {
        const err = (chrome.runtime.lastError && chrome.runtime.lastError.message) || "disconnected";
        if (port === p) port = null;
        portDownAt = Date.now();
        nativeErr = err;
        // What was in flight asks again through a one-shot host, which
        // also reports why the host can't be reached.
        const pending = [...portWait.values()];
        portWait.clear();
        for (const w of pending) w.retry();
    });
    port = p;
    return p;
}
function sendToApp(msg, cb, timeout) {
    cb = cb || (() => {});
    let done = false;
    let rid = 0;
    const finish = (resp) => {
        if (done) return;
        done = true;
        clearTimeout(t);
        if (rid) portWait.delete(rid);
        cb(resp);
    };
    const t = setTimeout(() => { if (!done) { nativeErr = "timeout"; finish(null); } }, timeout || ASK_TIMEOUT);
    const oneShot = () => {
        if (done) return;
        try {
            chrome.runtime.sendNativeMessage(HOST, msg, (resp) => {
                if (chrome.runtime.lastError) {
                    nativeErr = chrome.runtime.lastError.message || "unknown";
                    finish(null);
                } else {
                    nativeErr = "";
                    finish(resp);
                }
            });
        } catch (e) { nativeErr = String(e); finish(null); }
    };
    const p = SLOW_CMDS.has(msg && msg.cmd) ? null : openPort();
    if (!p) return oneShot();
    rid = ++portRid;
    portWait.set(rid, { done: finish, retry: oneShot });
    try { p.postMessage(Object.assign({}, msg, { _rid: rid })); } catch (e) {
        portWait.delete(rid);
        rid = 0;
        oneShot();
    }
}
// "not found" = the host isn't registered for THIS browser (Options →
// General checkbox); anything else = the app side is down.
function hostErr() {
    const e = (nativeErr || "").toLowerCase();
    if (e.includes("not found")) return "no_host";
    if (e.includes("exited") || e.includes("forbidden")) return "host_exit";
    return "down";
}
function askApp(msg) {
    return new Promise((res) => sendToApp(msg, res));
}
function alive(cb) {
    sendToApp({ cmd: "ping" }, (r) => cb(!!(r && r.ok)));
}

// ----------------------------------------------------------------- app rules
// Options → File Types / "don't take over" / minimum size, pushed to the
// extension so both sides agree on what WDM takes before the app wakes.
async function getRules() {
    if (rulesCache && Date.now() - rulesAt < RULES_TTL) return rulesCache;
    const r = await askApp({ cmd: "rules" });
    if (r && r.ok) {
        rulesCache = {
            types: new Set(String(r.types || DEFAULT_TYPES).toLowerCase().split(/\s+/).filter(Boolean)),
            excluded: String(r.excluded_sites || "").split(/\s+/).map((s) => s.trim().replace(/^\*\./, "").toLowerCase()).filter(Boolean),
            // Options -> File Types -> address exceptions (wildcards).
            excludedUrls: Array.isArray(r.excluded_urls) ? r.excluded_urls.map(String).filter(Boolean) : [],
            minKb: r.min_kb || 0,
            capture: r.capture !== false,
            keys: r.keys || null,
            panel: r.panel || null,
            menus: r.menus || null,
            mediaSiteRules: r.media_site_rules || {},
            mediaRuleCatalog: r.media_rule_catalog || null,
            ver: r.version || "",
            at: Date.now(),
        };
        rulesAt = Date.now();
        const storedRules = {
            types: [...rulesCache.types], excluded: rulesCache.excluded,
            excludedUrls: rulesCache.excludedUrls,
            minKb: rulesCache.minKb, capture: rulesCache.capture,
            keys: rulesCache.keys, panel: rulesCache.panel, menus: rulesCache.menus,
            mediaSiteRules: rulesCache.mediaSiteRules,
            mediaRuleCatalog: rulesCache.mediaRuleCatalog,
        };
        const storedJson = JSON.stringify(storedRules);
        if (storedJson !== rulesStoredJson) {
            rulesStoredJson = storedJson;
            chrome.storage.local.set({ rules: storedRules });
        }
        applyMenuVisibility();
        lastHostOk = true;
        updateBadge();
        return rulesCache;
    }
    if (!rulesCache) {
        // App unreachable — restore the last push from storage so
        // interception behavior matches the user's last Options.
        const s = await new Promise((res) => chrome.storage.local.get({ rules: null }, res));
        if (s.rules && s.rules.types) {
            rulesCache = {
                types: new Set(s.rules.types), excluded: s.rules.excluded || [],
                excludedUrls: s.rules.excludedUrls || [],
                minKb: s.rules.minKb || 0, capture: s.rules.capture !== false,
                keys: s.rules.keys || null, panel: s.rules.panel || null,
                menus: s.rules.menus || null,
                mediaSiteRules: s.rules.mediaSiteRules || {},
                mediaRuleCatalog: s.rules.mediaRuleCatalog || null,
                at: s.rules.at || 0,
            };
            rulesAt = rulesCache.at;
        }
    }
    updateBadge(false);
    if (!rulesCache) {
        rulesCache = {
            types: new Set(DEFAULT_TYPES.split(/\s+/)),
            excluded: [], excludedUrls: [], minKb: 0, capture: true, at: 0,
        };
    }
    return rulesCache;
}
function hostOf(u) {
    try { return new URL(u).hostname.toLowerCase(); } catch (e) { return ""; }
}
// The catalog keys are root hostnames. The most specific matching key wins;
// it may describe a page host itself or a parent embedding/player host.
function mediaProgramForHost(catalog, host) {
    const sites = catalog && catalog.sites;
    if (!sites || !host) return null;
    host = String(host).toLowerCase();
    let best = "";
    for (const key of Object.keys(sites)) {
        const root = key.toLowerCase();
        if ((host === root || (!sites[key]?.exact && host.endsWith("." + root)))
            && root.length > best.length) best = key;
    }
    return best ? sites[best] : null;
}
function programHasProbes(program) {
    return !!(program && Array.isArray(program.probes) && program.probes.length);
}
function extOf(u) {
    try {
        const n = decodeURIComponent(new URL(u).pathname);
        const m = /\.([a-z0-9]{1,8})$/i.exec(n.substring(n.lastIndexOf("/") + 1));
        return m ? m[1].toLowerCase() : "";
    } catch (e) { return ""; }
}
// Extension of a browser-chosen file name (may be a full path).
function extOfName(n) {
    if (!n) return "";
    const b = n.substring(Math.max(n.lastIndexOf("/"), n.lastIndexOf("\\")) + 1);
    const m = /\.([a-z0-9]{1,8})$/i.exec(b);
    return m ? m[1].toLowerCase() : "";
}
// Response MIME type -> extension, for links whose URL says nothing
// (download.php?id=, signed CDN links). Mirrors the app's table.
const MIME_EXT = {
    "application/pdf": "pdf", "application/zip": "zip", "application/x-zip-compressed": "zip",
    "application/x-rar-compressed": "rar", "application/vnd.rar": "rar",
    "application/x-7z-compressed": "7z", "application/gzip": "gz", "application/x-gzip": "gz",
    "application/x-tar": "tar", "application/x-bzip2": "bz2", "application/x-xz": "xz",
    "application/x-msdownload": "exe", "application/vnd.microsoft.portable-executable": "exe",
    "application/x-msdos-program": "exe", "application/x-msi": "msi",
    "application/vnd.android.package-archive": "apk", "application/x-iso9660-image": "iso",
    "application/x-apple-diskimage": "dmg", "application/vnd.debian.binary-package": "deb",
    "application/x-rpm": "rpm", "application/msword": "doc",
    "video/mp4": "mp4", "video/webm": "webm", "video/x-matroska": "mkv", "video/quicktime": "mov",
    "video/x-msvideo": "avi", "audio/mpeg": "mp3", "audio/mp4": "m4a", "audio/aac": "aac",
    "audio/ogg": "ogg", "audio/flac": "flac", "audio/wav": "wav", "audio/x-wav": "wav",
};
function extOfMime(m) {
    return MIME_EXT[(m || "").split(";")[0].trim().toLowerCase()] || "";
}
function dispositionFilename(header) {
    let plain = "";
    // Parse complete parameters so semicolons inside quoted filenames survive.
    const params = /;\s*([^=;\s]+)\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^;]*))/g;
    for (const [, key, quoted, token] of (header || "").matchAll(params)) {
        const value = quoted == null ? token.trim() : quoted.replace(/\\(.)/g, "$1");
        if (key.toLowerCase() === "filename") plain = value;
        if (key.toLowerCase() === "filename*") {
            const ext = /^UTF-8'[^']*'(.+)$/i.exec(value);
            if (ext) {
                try { return decodeURIComponent(ext[1]); } catch { /* use the plain filename */ }
            }
        }
    }
    return plain;
}
function fileNameFromUrl(u) {
    try {
        const p = new URL(u).pathname;
        const n = decodeURIComponent(p.substring(p.lastIndexOf("/") + 1));
        return n || undefined;
    } catch (e) { return undefined; }
}
function isExcluded(url, rules) {
    const h = hostOf(url);
    if (rules.excluded.some((s) => h === s || h.endsWith("." + s))) return true;
    return urlListed(url, rules.excludedUrls);
}
// Match an excluded address:
// a pattern with "*" (and "?") must match the whole address, a plain one
// is a prefix.
function urlListed(url, list) {
    const u = String(url || "").toLowerCase();
    if (!u) return false;
    return (list || []).some((p) => {
        p = String(p || "").trim().toLowerCase();
        if (!p) return false;
        if (!p.includes("*")) return u === p || u.startsWith(p);
        const re = new RegExp("^" + p.replace(/[.+^${}()|[\]\\]/g, "\\$&")
            .replace(/\*/g, ".*").replace(/\?/g, ".") + "$");
        return re.test(u);
    });
}
// Match an excluded host:
// "example.com" covers its subdomains, "*" is a wildcard.
function hostListed(host, list) {
    host = (host || "").toLowerCase();
    return (list || []).some((p) => {
        p = String(p || "").trim().toLowerCase().replace(/^\*\./, "");
        if (!p) return false;
        if (p.includes("*")) {
            const re = new RegExp("^" + p.split("*").map((x) => x.replace(/[.+?^${}()|[\]\\]/g, "\\$&")).join(".*") + "$");
            return re.test(host);
        }
        return host === p || host.endsWith("." + p);
    });
}

// --------------------------------------------------------------- special keys
// Options → General → Keys: content.js
// reports the keys held in every frame and each link clicked with them.
let keysHeld = { alt: false, shift: false, ctrl: false, ins: false, del: false };
const keyClicks = new Map(); // url -> {keys, t, tab}
function comboHeld(held, k, which) {
    const want = which === "prevent"
        ? { alt: k.prevent_alt, shift: k.prevent_shift, ctrl: k.prevent_ctrl, del: k.prevent_del }
        : { alt: k.force_alt, shift: k.force_shift, ctrl: k.force_ctrl, ins: k.force_ins };
    const names = Object.keys(want).filter((n) => want[n]);
    return !!held && names.length > 0 && names.every((n) => held[n]);
}
// "prevent", "force" or null for one download.
function keyVerdict(item, url, rules) {
    const k = rules && rules.keys;
    if (!k) return null;
    const c = keyClicks.get(url) || keyClicks.get(item.url);
    const clicked = c && Date.now() - c.t < ALT_TTL ? c.keys : null;
    if (k.prevent && (comboHeld(clicked, k, "prevent") || comboHeld(keysHeld, k, "prevent"))) {
        return "prevent";
    }
    if (k.force && (comboHeld(clicked, k, "force")
        || (!k.force_needs_click && comboHeld(keysHeld, k, "force")))) {
        return "force";
    }
    return null;
}

// ------------------------------------------------------- per-tab integration
// The toolbar button toggles integration for one tab:
// grey icon, badge "X", "[DISABLED]" in the tooltip.
const disabledTabs = new Set();
try {
    chrome.storage.session.get({ disabledTabs: [] }, (s) => {
        for (const t of (s && s.disabledTabs) || []) { disabledTabs.add(t); paintTab(t); }
    });
} catch (e) { /* no session storage */ }
function paintTab(tabId) {
    const off = disabledTabs.has(tabId);
    const sfx = off ? "x" : "";
    try {
        chrome.action.setIcon({ tabId, path: {
            16: "icons/i16" + sfx + ".png", 20: "icons/i20" + sfx + ".png",
            24: "icons/i24" + sfx + ".png", 32: "icons/i32" + sfx + ".png",
            40: "icons/i40" + sfx + ".png", 48: "icons/i48" + sfx + ".png",
        } });
        chrome.action.setBadgeText({ tabId, text: off ? "X" : null });
        chrome.action.setTitle({ tabId, title: off
            ? i18n("actionDisabled", "WDM - Web Download Manager [DISABLED] (click to toggle integration)")
            : null });
    } catch (e) { /* tab gone */ }
}
if (chrome.action && chrome.action.onClicked) {
    chrome.action.onClicked.addListener((tab) => {
        if (!tab || tab.id == null) return;
        if (disabledTabs.has(tab.id)) disabledTabs.delete(tab.id); else disabledTabs.add(tab.id);
        try { chrome.storage.session.set({ disabledTabs: [...disabledTabs] }); } catch (e) { /* none */ }
        paintTab(tab.id);
        updateDnr();
        // The page's panel follows the switch.
        notifyPanel(tab.id);
    });
}
chrome.tabs.onRemoved.addListener((t) => { if (disabledTabs.delete(t)) updateDnr(); });
// Which tab a download came from: the frame navigation that turned into
// it, or the link click that started it.
const navTab = new Map(); // url -> tabId
chrome.webRequest.onBeforeRequest.addListener((d) => {
    if (d.tabId < 0) return;
    navTab.set(d.url, d.tabId);
    if (navTab.size > 500) navTab.delete(navTab.keys().next().value);
}, { urls: ["<all_urls>"], types: ["main_frame", "sub_frame"] });
function tabOfDownload(item, url) {
    if (navTab.has(url)) return navTab.get(url);
    if (navTab.has(item.url)) return navTab.get(item.url);
    const c = keyClicks.get(url) || keyClicks.get(item.url);
    return c && c.tab != null ? c.tab : null;
}

// ----------------------------------------------------- download panel rules
function legacyFlvManifest(url, mime) {
    if (/^application\/vnd\.lumberjack\.manifest(?:\s*;|$)/i.test(mime || "")) return "lumberjack";
    if (/\.f4m(?:[?#]|$)/i.test(url || "") || /^application\/(?:vnd\.adobe\.)?f4m(?:\+xml)?(?:\s*;|$)/i.test(mime || "")) return "hds";
    return "";
}
function panelExt(m) {
    if (!m) return "";
    if (m.variant === "wdm:hls-original-ts" || m.variant?.startsWith("wdm:hls-ts-aac:")) return "ts";
    if (m.variant === "wdm:hls-mkv" || m.variant?.startsWith("wdm:hls-mkv:")) return "mkv";
    if (m.subtitle) return "vtt";
    if (["wdm:flv-mp4", "wdm:hds-mp4", "wdm:lumberjack-mp4"].includes(m.variant)
        || m.variant?.startsWith("wdm:hds-mp4:audio=")) return "mp4";
    if (legacyFlvManifest(m.url, m.mime)) return "flv";
    if (m.ladder || isManifest(m)) return m.audioOnly ? "m4a" : "mp4";
    const g = gvParams(m.url);
    if (g) {
        const aud = streamKind(m.url) === "audio";
        return /webm/i.test(g.mime || "") ? "webm" : aud ? "m4a" : "mp4";
    }
    return extOfName(m.filename || "") || extOf(m.url) || extOfMime(m.mime || "") || "";
}
// Options → General → Download panels: unticked types and files below
// their minimum size are left out (sizes unknown pass, as in the reference
// manager).
function panelAllows(m, rules) {
    const p = rules && rules.panel;
    if (!p || !m || m.subtitle) return true;
    const ext = panelExt(m);
    const t = (p.types || []).find((x) => x.ext === ext);
    if (!t) return true;
    if (!t.on) return false;
    return !(t.min_kb > 0 && m.size > 0 && m.size < t.min_kb * 1024);
}
// A type unchecked in the panel list but on the File Types list
// is captured from the web player right away — unless
// "Don't capture downloads from web-players automatically" is on.
const autoTaken = new Set();
function autoCaptureFromPlayer(tabId, entry) {
    getRules().then((r) => {
        const p = r && r.panel;
        if (!p || p.no_auto_player || !r.capture || disabledTabs.has(tabId)) return;
        const ext = panelExt(entry);
        const t = (p.types || []).find((x) => x.ext === ext);
        if (!t || t.on || !r.types.has(ext) || autoTaken.has(entry.url)) return;
        chrome.storage.local.get({ capture: true }, (s) => {
            if (!s.capture) return;
            const capture = () => {
                if (autoTaken.has(entry.url)) return;
                autoTaken.add(entry.url);
                grab(entry.url, entry.referer, entry.filename || fileNameFromUrl(entry.url));
            };
            if (isManifest(entry)) {
                expandLadders([entry], (rows, blocked) => {
                    if (!blocked || rows.some((m) => !m.subtitle)) capture();
                });
            } else capture();
        });
    });
}
function notifyPanel(tabId) {
    try { chrome.tabs.sendMessage(tabId, { wdm: "media_found" }, () => void chrome.runtime.lastError); } catch (e) { /* no frame */ }
}

// Wake the page's panel when a stream turns up (at most once a second).
const panelPokes = new Map();
function pokePanel(tabId) {
    const t = panelPokes.get(tabId) || 0;
    if (Date.now() - t < 1000) return;
    panelPokes.set(tabId, Date.now());
    notifyPanel(tabId);
}

// ------------------------------------------------------------ browser context
// Cookie jar + real UA: session-gated files 403 without cookies, some
// CDNs key signed URLs to the UA. `cookies` only sent when non-empty.
// Which domain's jar a media URL needs. Session-bound CDNs keep the
// session on the page domain — YouTube's cookies live on youtube.com
// but must reach googlevideo.com requests (mirrors the app's
// media_family rule in engine.rs). Keep this list vendor-exact: widening
// it would leak a logged-in page's cookies to an unrelated embedded host.
const hostIs = (host, re) => re.test(host || "");
function cookieScope(url, referer) {
    const h = hostOf(url), r = hostOf(referer || "");
    if (hostIs(h, /(^|\.)(googlevideo\.com|youtubei\.com|ytimg\.com|ggpht\.com)$/i))
        return "https://www.youtube.com/";
    if (hostIs(h, /(^|\.)twimg\.com$/i))
        return hostIs(r, /(^|\.)twitter\.com$/i) ? "https://twitter.com/" : "https://x.com/";
    if (hostIs(h, /(^|\.)(redd\.it|redditstatic\.com)$/i))
        return hostIs(r, /(^|\.)redditmedia\.com$/i) ? "https://www.redditmedia.com/" : "https://www.reddit.com/";
    if (hostIs(h, /(^|\.)cdninstagram\.com$/i)) return "https://www.instagram.com/";
    if (hostIs(h, /(^|\.)fbcdn\.net$/i)) {
        if (hostIs(r, /(^|\.)workplace\.com$/i)) return "https://www.workplace.com/";
        if (hostIs(r, /(^|\.)instagram\.com$/i)) return "https://www.instagram.com/";
        return "https://www.facebook.com/";
    }
    if (hostIs(h, /(^|\.)(tiktokcdn\.com|tiktokcdn-us\.com|tiktokd\.net|tiktokd\.org|ttlivecdn\.com|muscdn\.com|tiktokv\.com)$/i))
        return "https://www.tiktok.com/";
    if (hostIs(h, /(^|\.)dmcdn\.net$/i)) return "https://www.dailymotion.com/";
    if (hostIs(h, /(^|\.)vimeocdn\.com$/i)) return "https://vimeo.com/";
    if (hostIs(h, /(^|\.)(vk-cdn\.net|vkusercdn\.com|userapi\.com)$/i)) return "https://vk.com/";
    if (hostIs(h, /(^|\.)(okcdn\.ru|mycdn\.me)$/i)) return "https://ok.ru/";
    if (hostIs(h, /(^|\.)(rumble\.cloud|rmbl\.ws)$/i)) return "https://rumble.com/";
    if (hostIs(h, /(^|\.)(sndcdn\.com|soundcloud\.cloud)$/i)) return "https://soundcloud.com/";
    if (hostIs(h, /(^|\.)pinimg\.com$/i)) return "https://www.pinterest.com/";
    if (hostIs(h, /(^|\.)odycdn\.com$/i)) return "https://odysee.com/";
    if (hostIs(h, /(^|\.)(bilivideo\.com|acgvideo\.com)$/i) || h === "upos-hz-mirrorakam.akamaized.net")
        return "https://www.bilibili.com/";
    return url;
}
// The browser's cookies FOR `url` (YouTube media maps to youtube.com),
// with `cookie_url` naming whose jar it is: the app confines those
// cookies to the captured host or its associated media hosts.
function pageCtx(url, cb, referer) {
    const out = { user_agent: navigator.userAgent, cookie_url: cookieScope(url, referer) };
    try {
        chrome.cookies.getAll({ url: out.cookie_url }, (cs) => {
            if (!chrome.runtime.lastError && cs && cs.length) {
                out.cookies = cs.map((c) => c.name + "=" + c.value).join("; ");
            }
            cb(out);
        });
    } catch (e) { cb(out); }
}
// Which proxy the browser would use for this request. Fixed-server
// mode gives a concrete host:port WDM can route through; PAC/system
// modes aren't representable in the app's request layer and are
// skipped — the app's own proxy settings still apply.
let browserProxy = null;
function refreshProxy() {
    try {
        chrome.proxy.settings.get({ incognito: false }, (cfg) => {
            const v = cfg && cfg.value;
            browserProxy = null;
            if (!v || v.mode !== "fixed_servers" || !v.rules) return;
            const p = v.rules.singleProxy || v.rules.proxyForHttps ||
                v.rules.proxyForHttp || v.rules.fallbackProxy;
            if (p && p.host) {
                browserProxy = (p.scheme || "http") + "://" + p.host + ":" + (p.port || 80);
            }
        });
    } catch (e) { /* no proxy permission/API */ }
}
try {
    chrome.proxy.settings.onChange.addListener(refreshProxy);
} catch (e) { /* optional */ }
refreshProxy();

// POST bodies: a form POST whose response is a file can't be replayed
// from the URL alone. Cache the submission per URL (form-urlencoded or
// text-ish raw) and forward it so the app replays the same request.
chrome.webRequest.onBeforeRequest.addListener(
    (d) => {
        if (d.method !== "POST" || !d.requestBody) return;
        let body, type, fields = null, b64 = false;
        if (d.requestBody.formData) {
            // Kept as fields too: a multipart form is rebuilt with its
            // own boundary once the request headers name it (the reference
            // manager replays the original body).
            fields = [];
            const p = new URLSearchParams();
            for (const [k, vs] of Object.entries(d.requestBody.formData)) {
                for (const v of vs) { p.append(k, v); fields.push([k, String(v)]); }
            }
            body = p.toString();
            type = "application/x-www-form-urlencoded";
        } else if (d.requestBody.raw && d.requestBody.raw.length) {
            const parts = d.requestBody.raw.filter((r) => r.bytes);
            const total = parts.reduce((n, r) => n + r.bytes.byteLength, 0);
            if (!total || total > 4 * 1024 * 1024) return;
            const bytes = new Uint8Array(total);
            let o = 0;
            for (const r of parts) { bytes.set(new Uint8Array(r.bytes), o); o += r.bytes.byteLength; }
            // Text stays text; anything else rides as base64.
            let text = null;
            if (!bytes.includes(0)) {
                try { text = new TextDecoder("utf-8", { fatal: true }).decode(bytes); } catch (e) { text = null; }
            }
            if (text !== null) {
                body = text;
            } else {
                let bin = "";
                for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
                body = btoa(bin);
                b64 = true;
            }
            type = "application/octet-stream";
        }
        if (!body) return;
        postCache.set(d.url, { body, type, fields, b64, ct: "", t: Date.now() });
        if (postCache.size > MAX_POST) {
            const oldest = postCache.keys().next().value;
            postCache.delete(oldest);
        }
    },
    { urls: ["http://*/*", "https://*/*", "ftp://*/*"] },
    ["requestBody"]
);
function takePost(url) {
    const e = postCache.get(url);
    if (!e) return null;
    postCache.delete(url);
    if (Date.now() - e.t > POST_TTL) return null;
    const ct = e.ct || "";
    const bm = /boundary=("?)([^";]+)\1/i.exec(ct);
    if (e.fields && /multipart\/form-data/i.test(ct) && bm) {
        // The form's own multipart body (file parts aren't available to
        // extensions; their names are).
        const b = bm[2];
        let out = "";
        for (const [k, v] of e.fields) {
            out += "--" + b + "\r\nContent-Disposition: form-data; name=\"" + k.replace(/"/g, "%22") + "\"\r\n\r\n" + v + "\r\n";
        }
        return { body: out + "--" + b + "--\r\n", type: ct };
    }
    if (e.b64) return { body: e.body, type: "b64:" + (ct || "application/octet-stream") };
    return { body: e.body, type: ct && !e.fields ? ct : e.type };
}

// The browser's own request headers for a download, as the reference
// manager forwards them — the harmless ones only (cookies, UA and
// referrer travel on their own; credentials never).
const reqHeaders = new Map(); // url -> {h, t}
const KEEP_HDR = /^(accept|accept-language|origin|dnt|x-[a-z0-9-]+|sec-ch-ua[a-z0-9-]*)$/i;
chrome.webRequest.onSendHeaders.addListener((d) => {
    const keep = [];
    let ct = "";
    for (const h of d.requestHeaders || []) {
        const n = (h.name || "").toLowerCase();
        if (n === "content-type") ct = h.value || "";
        else if (KEEP_HDR.test(n) && h.value != null && h.value.length < 2048) keep.push([h.name, h.value]);
    }
    reqHeaders.set(d.url, { h: keep, t: Date.now() });
    if (reqHeaders.size > 300) reqHeaders.delete(reqHeaders.keys().next().value);
    const p = postCache.get(d.url);
    if (p && ct) p.ct = ct;
}, { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "xmlhttprequest", "other"] }, ["requestHeaders"]);
function takeHeaders(...urls) {
    for (const u of urls) {
        const e = u && reqHeaders.get(u);
        if (e && Date.now() - e.t < 5 * 60e3) return e.h;
    }
    return undefined;
}
// The server address each response came from: WDM connects to the same
// one first (CDN tokens can be tied to the edge the browser reached).
const serverIps = new Map(); // url -> {ip, t}
if (chrome.webRequest.onResponseStarted) {
    chrome.webRequest.onResponseStarted.addListener((d) => {
        if (!d.ip) return;
        serverIps.set(d.url, { ip: d.ip, t: Date.now() });
        if (serverIps.size > 300) serverIps.delete(serverIps.keys().next().value);
    }, { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "xmlhttprequest", "other"] });
}
function takeIp(...urls) {
    for (const u of urls) {
        const e = u && serverIps.get(u);
        if (e && Date.now() - e.t < 5 * 60e3) return e.ip;
    }
    return undefined;
}

// --------------------------------------------------------------- badge state
let badgeState = ""; // "", "off", "down"
function updateBadge(hostOk) {
    // The inline-type rule follows whether WDM answers (deduplicated).
    dnrHostOk = (hostOk === undefined ? lastHostOk : hostOk) !== false;
    updateDnr();
    chrome.storage.local.get({ capture: true }, (s) => {
        const ok = hostOk === undefined ? lastHostOk : hostOk;
        let next = "";
        if (!s.capture) next = "off";
        else if (ok === false) next = "down";
        if (next === badgeState) return;
        badgeState = next;
        if (next === "down") welcomeIfMissing();
        const text = next === "down" ? "!" : next === "off" ? "II" : "";
        const color = next === "down" ? "#d93025" : "#80868b";
        try {
            chrome.action.setBadgeBackgroundColor({ color });
            chrome.action.setBadgeText({ text });
            chrome.action.setTitle({ title:
                next === "down" ? (hostErr() === "no_host"
                    ? i18n("badgeNoHost", "WDM isn't enabled for this browser — tick it in Options → General")
                    : i18n("badgeDown", "WDM is not running — downloads stay in the browser"))
                : next === "off" ? i18n("badgeOff", "WDM interception is paused")
                : i18n("actionTitle", "WDM - Web Download Manager") });
        } catch (e) { /* action API races during shutdown */ }
    });
}
let lastHostOk = null;

// ------------------------------------------------- files the browser opens
// PDFs/MP3s viewed inline never reach downloads.*. Mark the app's
// wanted types as attachment via DNR so they become real downloads —
// only while capture is on and only for types the app takes over.
const DNR_RULE_ID = 9101;
let dnrHostOk = true; // WDM answered last time we asked
let dnrKey = null;    // the rule last installed (skip identical updates)
async function updateDnr() {
    if (!chrome.declarativeNetRequest || !chrome.declarativeNetRequest.updateSessionRules) return;
    const s = await new Promise((res) => chrome.storage.local.get({ capture: true }, res));
    const r = rulesCache;
    // Only while WDM answers: with the app down, a PDF turned into a
    // download the browser keeps is worse than the browser showing it.
    const wanted = s.capture && r && r.capture !== false && dnrHostOk
        ? BROWSER_OPENED.filter((t) => r.types.has(t))
        : [];
    const condition = {
        regexFilter: "\\.(" + wanted.join("|") + ")([?#]|$)",
        resourceTypes: ["main_frame", "sub_frame"],
    };
    // The same exceptions the download path honours: "don't take over
    // from these sites" (as the file's host or the page's) and tabs
    // switched off from the toolbar button.
    const domains = ((r && r.excluded) || []).filter((d) => /^[a-z0-9.-]+$/.test(d));
    if (domains.length) {
        condition.excludedRequestDomains = domains;
        condition.excludedInitiatorDomains = domains;
    }
    if (disabledTabs.size) condition.excludedTabIds = [...disabledTabs];
    const rule = wanted.length ? [{
        id: DNR_RULE_ID,
        priority: 1,
        action: {
            type: "modifyHeaders",
            responseHeaders: [
                { header: "content-disposition", operation: "set", value: "attachment" },
            ],
        },
        condition,
    }] : [];
    const key = JSON.stringify(rule);
    if (key === dnrKey) return;
    dnrKey = key;
    try {
        chrome.declarativeNetRequest.updateSessionRules({
            removeRuleIds: [DNR_RULE_ID],
            addRules: rule,
        });
    } catch (e) { /* DNR unavailable */ }
}
chrome.storage.onChanged.addListener((chg, area) => {
    if (area === "local" && (chg.capture || chg.rules)) updateDnr();
    if (area === "local" && chg.capture) updateBadge();
});

// -------------------------------------------------------------- interception
// The deciding question for every browser download. Runs while the
// browser still holds the file — a false here just means "browser,
// carry on".
// Inline data downloads are left to the browser. Report them once per address
// when the file type would normally be captured; blob downloads stay quiet.
const untakeableSeen = new Set();
async function reportUntakeable(item, url) {
    if (!/^data:/i.test(url) || untakeableSeen.has(url)) return;
    untakeableSeen.add(url);
    if (untakeableSeen.size > 100) untakeableSeen.delete(untakeableSeen.values().next().value);
    const s = await new Promise((res) => chrome.storage.local.get({ capture: true }, res));
    if (!s.capture) return;
    const tab = tabOfDownload(item, url);
    if (tab != null && disabledTabs.has(tab)) return;
    const rules = await getRules();
    if (!rules.capture) return;
    const ext = extOfName(item.filename) || extOfMime(item.mime);
    if (!ext || SKIP_EXT.test("x." + ext) || (rules.types.size && !rules.types.has(ext))) return;
    if (isExcluded(item.referrer || "", rules)) return;
    const name = String(item.filename || "").split(/[\\/]/).pop();
    sendToApp({
        cmd: "takeover_failed",
        url: name || url.slice(0, 120),
        reason: "The page built this file inside the browser (a data: address), so only the browser can save it.",
    });
}

async function shouldTake(item) {
    const url = item.finalUrl || item.url;
    if (!/^(https?|ftp):/i.test(url)) {
        reportUntakeable(item, url).catch(() => {});
        return { take: false };
    }
    const s = await new Promise((res) => chrome.storage.local.get({ capture: true }, res));
    if (!s.capture) return { take: false };
    // Integration switched off for the tab it came from (toolbar click).
    const tab = tabOfDownload(item, url);
    if (tab != null && disabledTabs.has(tab)) return { take: false };
    // Alt+click from an older content script = the bypass key.
    const alt = altBypass.get(url) || altBypass.get(item.url);
    if (alt && Date.now() - alt < ALT_TTL) {
        altBypass.delete(url);
        return { take: false };
    }
    const rules = await getRules();
    if (!rules.capture) return { take: false };
    const kv = keyVerdict(item, url, rules);
    if (kv === "prevent") return { take: false };
    if (kv === "force") {
        const fext = extOfName(item.filename) || extOfMime(item.mime) || extOf(url) || "";
        const pageLike = SKIP_EXT.test("x." + fext)
            || /^(text\/html|image\/|application\/(x-)?javascript|text\/(css|javascript))/i.test(item.mime || "");
        if (!(rules.keys && rules.keys.skip_pages && pageLike)) {
            return { take: true, url, post: takePost(item.url) || takePost(url), rules, forced: true };
        }
    }
    if (isExcluded(url, rules) || isExcluded(item.referrer || "", rules)) {
        return { take: false };
    }
    // Determine the type from the name the browser
    // settled on (it includes Content-Disposition), then the MIME type,
    // then the URL: `download.php?id=7` serving report.zip is a .zip
    // download.
    const ext = extOfName(item.filename) || extOfMime(item.mime)
        || extOf(url) || extOf(item.url);
    if (!ext || SKIP_EXT.test("x." + ext)) return { take: false };
    if (rules.types.size && !rules.types.has(ext)) return { take: false };
    if (rules.minKb > 0 && item.fileSize > 0 && item.fileSize < rules.minKb * 1024) {
        return { take: false };
    }
    const post = takePost(item.url) || takePost(url);
    return { take: true, url, post, rules };
}

// Hand the confirmed download to the app. Returns whether WDM took it.
function handOff(item, info) {
    return new Promise((res) => {
        const url = info.url;
        pageCtx(url, (ctx) => {
            sendToApp({
                cmd: "add",
                url,
                intercepted: true,
                // The force key: the user asked for WDM — the app skips its
                // File Types / "don't take over" gates for this one.
                forced: info.forced || undefined,
                referer: item.referrer && item.referrer !== "about:blank" ? item.referrer : undefined,
                yt_vid: ytVidFor(url, item.referrer),
                filename: item.filename || fileNameFromUrl(url),
                start: true,
                cookies: ctx.cookies,
                cookie_url: ctx.cookie_url,
                user_agent: ctx.user_agent,
                post: info.post ? info.post.body : undefined,
                post_type: info.post ? info.post.type : undefined,
                headers: takeHeaders(url, item.url),
                proxy: browserProxy || undefined,
                incognito: item.incognito || undefined,
                mime: item.mime || undefined,
                size: item.fileSize > 0 ? item.fileSize : undefined,
                // The address before redirects: an expiring final link
                // can be refreshed through it.
                orig_url: item.url && item.url !== url && /^https?:/i.test(item.url) ? item.url : undefined,
                server_ip: takeIp(url, item.url),
            }, (r) => {
                lastHostOk = !!r;
                updateBadge(lastHostOk);
                res(!!(r && r.ok));
            }, 45e3); // the app's add path persists state on the UI
            // thread — a 4s timeout let the browser download proceed
            // AFTER the app had already accepted it (WDM-012)
        }, item.referrer);
    });
}

// Cancel first. If the transfer already finished, preserve its file and record.
function seizeDownload(id) {
    return new Promise((resolve) => {
        chrome.downloads.cancel(id, () => {
            if (chrome.runtime.lastError) return resolve(false);
            chrome.downloads.erase({ id }, () => { void chrome.runtime.lastError; });
            resolve(true);
        });
    });
}
chrome.tabs.onCreated.addListener((t) => {
    if (t.url) tabBorn.set(t.id, { url: t.url, t: Date.now() });
});
// The page a tab's media list belongs to: a new page (or a different
// YouTube video) starts a fresh list on committed or history-state
// navigation. Hash-only changes and the same /watch?v= keep it.
const tabPage = new Map();     // tabId -> page key
function pageKey(u) {
    try {
        const x = new URL(u);
        if (/(^|\.)youtube\.com$/i.test(x.hostname) && x.pathname === "/watch") {
            return "yt:" + x.searchParams.get("v");
        }
        return x.origin + x.pathname + x.search;
    } catch (e) { return u || ""; }
}
chrome.tabs.onUpdated.addListener((id, chg) => {
    if (chg.url && tabBorn.has(id)) tabBorn.get(id).url = chg.url;
    if (chg.url) {
        const k = pageKey(chg.url);
        if (tabPage.has(id) && tabPage.get(id) !== k) setMedia(id, null);
        tabPage.set(id, k);
    }
    if (chg.url || chg.status === "complete") refreshUnhideMenu(id);
});
chrome.tabs.onRemoved.addListener((id) => {
    setMedia(id, null);
    tabPage.delete(id);
    tabBorn.delete(id);
});
// An MV3 worker is stopped when idle; the sniffed lists are mirrored in
// session storage so the panel still has them after it wakes.
function setMedia(tabId, list) {
    const key = "media_" + tabId;
    if (list && list.length) {
        media.set(tabId, list);
        try { chrome.storage.session.set({ [key]: list }); } catch (e) { /* no session storage */ }
    } else {
        media.delete(tabId);
        try { chrome.storage.session.remove(key); } catch (e) { /* no session storage */ }
    }
}
try {
    chrome.storage.session.get(null, (all) => {
        if (chrome.runtime.lastError || !all) return;
        for (const [k, v] of Object.entries(all)) {
            const id = Number(k.startsWith("media_") ? k.slice(6) : NaN);
            if (id && Array.isArray(v) && !media.has(id)) media.set(id, v);
        }
    });
} catch (e) { /* no session storage */ }

// Add a media candidate to a tab's sniffed list (dedup + cap).
// Facebook/Instagram and VK/OK players fetch their mp4s in byte-range
// pieces; dropping the range parameters addresses the whole file.
function wholeFileUrl(url) {
    try {
        const u = new URL(url);
        const h = u.hostname;
        if (/(^|\.)(fbcdn\.net|cdninstagram\.com)$/i.test(h)) {
            u.searchParams.delete("bytestart");
            u.searchParams.delete("byteend");
            return u.toString();
        }
        if (/(^|\.)(vkuser\.net|mycdn\.me|okcdn\.ru|vkvd\d*\.mycdn\.me)$/i.test(h)) {
            u.searchParams.delete("bytes");
            return u.toString();
        }
    } catch (e) { /* not a URL */ }
    return url;
}
// A stream's playlist (HLS / DASH) — the row a user downloads.
function isManifest(e) {
    return /\.(m3u8|mpd)([?#]|$)/i.test(e.url || "") || /mpegurl|dash\+xml/i.test(e.mime || "");
}
// A piece of a stream rather than a file: fMP4/CMAF segments, MPEG-TS
// segments, numbered chunks and init sections of a tab that already
// shows the stream's playlist. Hundreds arrive per minute of playback.
function isSegmentEntry(e, list) {
    const url = e.url || "", mime = e.mime || "";
    let parsed;
    try { parsed = new URL(url); } catch (x) { /* use the supplied path */ }
    const path = parsed?.pathname || url;
    if (/\.m4s$/i.test(path) || /iso\.segment/i.test(mime)) return true;
    if (/\/frag\(\d+\)/i.test(path) && list.some((m) =>
        legacyFlvManifest(m.url, m.mime) === "lumberjack" && hostOf(m.url) === hostOf(url))) return true;
    for (const m of list) {
        if (isManifest(m) && PAGE_MANIFESTS.get(manifestKey(m))?.segments?.has(url)) return true;
    }
    if (e.playerSource) return false;
    const hasManifest = list.some(isManifest);
    if (!hasManifest) return false;
    const name = path.slice(path.lastIndexOf("/") + 1);
    if (name.toLowerCase() === "segment.mp4" && parsed?.searchParams.has("sid")
        && parsed.searchParams.has("st") && /(^|\.)vimeo\.com$/i.test(hostOf(e.referer || ""))) return true;
    if (/\.(?:ts|m2ts)$/i.test(path) || /mp2t/i.test(mime)) {
        return /^(?:(?:seg(?:ment)?|chunk|frag(?:ment)?|part)[-_.]?)?\d+\.(?:ts|m2ts)$/i.test(name);
    }
    return /(^|[-_.])(seg(ment)?|chunk|frag(ment)?|part)[-_]?\d+/i.test(name)
        || /^init[-_.]/i.test(name) || /[-_]\d{3,}\.(mp4|m4a|m4v|aac|webm)$/i.test(name);
}
// The tab's list, newest first, capped — stream playlists are kept over
// older plain rows so a burst of other requests can't push them out.
function capMedia(list) {
    if (list.length <= MAX_MEDIA) return list;
    const keep = list.filter(isManifest).slice(0, MAX_MEDIA);
    let room = MAX_MEDIA - keep.length;
    return list.filter((x) => isManifest(x) ? keep.includes(x) : room-- > 0);
}
function noteMedia(tabId, entry) {
    if (!tabId || !entry.url) return;
    entry.url = wholeFileUrl(entry.url);
    entry.tabId = tabId;
    const list = media.get(tabId) || [];
    const sameFrame = (row) => inMediaFrame(row, entry);
    if (isSegmentEntry(entry, list.filter(sameFrame))) return;
    // A Google video file URL needs an itag and must address the stream
    // from its start. HLS and DASH manifests have their own rendition lists.
    if (ytMediaUrl(entry.url) && !isManifest(entry)) {
        if (!/[?&]itag=\d+/i.test(entry.url) || /[?&](rn|alr|sq|rbuf|sabr)=/i.test(entry.url)) return;
        const rm = /[?&]range=([^&]*)/i.exec(entry.url);
        if (rm && rm[1] !== "0-" && rm[1] !== "0") return;
    }
    // c=WEB links are session-bound. The app replays them with the page's
    // cookie jar, referer and UA. Stale links fall back to yt_remint.
    if (legacyFlvManifest(entry.url, entry.mime)) entry.filename = ".flv";
    if (!entry.label) entry.label = describeMedia(entry.url, entry.mime || "");
    if (entry.size > 0 && !/ · \d/.test(entry.label)) entry.label += " · " + fmtSize(entry.size);
    const existing = list.find((x) => sameFrame(x) && x.url === entry.url);
    if (existing) {
        let updated = false;
        if (!existing.documentId && entry.documentId) {
            Object.assign(existing, { documentId: entry.documentId, referer: entry.referer });
            updated = true;
        }
        if (entry.mime && (!existing.mime || (isManifest(entry) && !isManifest(existing)))) {
            existing.mime = entry.mime;
            existing.label = describeMedia(entry.url, entry.mime);
            updated = true;
        }
        if (!entry.playerSource && !entry.metadataOnly && (existing.declaredOnly || existing.metadataOnly)) {
            existing.declaredOnly = false;
            existing.metadataOnly = false;
            autoCaptureFromPlayer(tabId, entry);
            updated = true;
        }
        if (entry.size > 0 && !existing.size) { existing.size = entry.size; updated = true; }
        if (entry.filename && entry.filename !== fileNameFromUrl(entry.url) && entry.filename !== existing.filename) {
            existing.filename = entry.filename;
            updated = true;
        }
        if (updated && existing.size > 0 && !/ · \d/.test(existing.label)) existing.label += " · " + fmtSize(existing.size);
        if (entry.playerSource && !existing.playerSource) { existing.playerSource = true; updated = true; }
        if (updated) setMedia(tabId, list);
        return;
    }
    entry.declaredOnly = !!entry.playerSource;
    if (!entry.playerSource && !entry.metadataOnly) autoCaptureFromPlayer(tabId, entry);
    pokePanel(tabId);
    // Same stream re-sniffed under a different request URL (range
    // params, fetch vs webRequest path): one row per shown label+kind.
    if (gvParams(entry.url)) {
        const kNew = streamKind(entry.url);
        const dup = list.findIndex((x) =>
            sameFrame(x) && x.label === entry.label && streamKind(x.url) === kNew);
        if (dup >= 0) {
            const newLen = (gvParams(entry.url) || {}).clen || 0;
            const oldLen = (gvParams(list[dup].url) || {}).clen || 0;
            if (newLen > oldLen) list.splice(dup, 1); else return;
        }
    }
    list.unshift(entry);
    setMedia(tabId, capMedia(list));
}

if (chrome.downloads.onDeterminingFilename) {
    // Chromium path — the browser suspends the download and waits for
    // our suggest() (or cancellation). It never writes a byte before
    // we decide, so there's nothing to pass back.
    chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
        shouldTake(item).then(async (info) => {
            if (info.take && await handOff(item, info) && await seizeDownload(item.id)) {
                cleanupTabFor(item);
            }
        }).catch(() => {
            // The browser still owns the transfer when WDM cannot accept it.
        }).finally(() => suggest());
        return true; // async suggest()
    });
} else {
    // Firefox — no onDeterminingFilename. Blocking webRequest still
    // exists there: a response the browser would save is decided before
    // a byte is written. WDM taking it cancels the request; WDM
    // declining lets it through untouched, so nothing downloads twice.
    const ffDecided = new Map(); // url -> t (decided at the response)
    const decided = (u) => {
        ffDecided.set(u, Date.now());
        if (ffDecided.size > 200) ffDecided.delete(ffDecided.keys().next().value);
    };
    try {
        chrome.webRequest.onHeadersReceived.addListener((d) => {
            if (d.statusCode < 200 || d.statusCode >= 300) return;
            if (d.method !== "GET" && d.method !== "POST") return;
            const hv = (n) => ((d.responseHeaders || []).find((h) => h.name.toLowerCase() === n) || {}).value || "";
            const cd = hv("content-disposition");
            const mime = hv("content-type").split(";")[0].trim().toLowerCase();
            const attach = /^\s*attachment/i.test(cd);
            const uext = extOf(d.url) || "";
            // Only what the browser would save: an attachment, a type a
            // tab can't show, or an inline type the user wants WDM for.
            const viewable = !mime || /^(text\/|image\/|multipart\/|application\/(xhtml\+xml|xml|json|javascript|ecmascript|pdf|x-javascript))/.test(mime)
                || MEDIA_MIME.test(mime);
            const wantedInline = BROWSER_OPENED.includes(uext) && rulesCache && rulesCache.types.has(uext);
            if (!attach && viewable && !wantedInline) return;
            const fname = dispositionFilename(cd);
            const item = {
                id: -1, url: d.url, finalUrl: d.url, filename: fname || fileNameFromUrl(d.url) || "",
                mime, fileSize: +hv("content-length") || 0,
                referrer: d.originUrl || d.documentUrl || "", incognito: !!d.incognito,
            };
            return shouldTake(item).then((info) => {
                if (!info.take) { decided(d.url); return {}; }
                return handOff(item, info).then((took) => {
                    decided(d.url);
                    if (took) cleanupTabFor(item);
                    return took ? { cancel: true } : {};
                });
            }).catch(() => ({}));
        }, { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame"] }, ["blocking", "responseHeaders"]);
    } catch (e) { /* no blocking webRequest: the download path alone */ }
    // Downloads the response hook didn't decide (downloads.download,
    // <a download>, XHR-started files): hold the browser's copy while WDM
    // answers — "no" resumes it, only an unresumable one is asked again.
    const passBack = new Set();
    chrome.downloads.onCreated.addListener((item) => {
        if (item.state !== "in_progress" && item.state !== "interrupted") return;
        const url = item.finalUrl || item.url;
        if (passBack.has(url)) { passBack.delete(url); return; }
        const at = ffDecided.get(url) || ffDecided.get(item.url);
        if (at && Date.now() - at < 60e3) return;
        shouldTake(item).then((info) => {
            if (!info.take) return;
            chrome.downloads.pause(item.id, () => {
                const paused = !chrome.runtime.lastError;
                handOff(item, info).catch(() => false).then((took) => {
                    if (took) return seizeDownload(item.id);
                    if (!paused) return;
                    chrome.downloads.resume(item.id, () => {
                        if (!chrome.runtime.lastError || info.post) return;
                        passBack.add(url);
                        chrome.downloads.download({ url }, () => {
                            if (chrome.runtime.lastError) passBack.delete(url);
                        });
                    });
                });
            });
        });
    });
}
function cleanupTabFor(item) {
    const url = item.finalUrl || item.url;
    for (const [tid, t] of tabBorn) {
        if (Date.now() - t.t > 15e3) { tabBorn.delete(tid); continue; }
        if (t.url === url || t.url === item.url) {
            chrome.tabs.remove(tid, () => { if (chrome.runtime.lastError) { /* closed */ } });
            tabBorn.delete(tid);
        }
    }
}

// ------------------------------------------------------- media labeling/pairing
// googlevideo/videoplayback URLs carry player-resolved itag, MIME,
// and duration parameters for the panel.
const ITAG = {
    17:"144p",18:"360p",22:"720p",37:"1080p",59:"480p",
    133:"240p",134:"360p",135:"480p",136:"720p",137:"1080p",
    138:"2160p",160:"144p",167:"360p",168:"480p",169:"720p",170:"1080p",
    212:"480p",218:"480p",219:"480p",242:"240p",243:"360p",244:"480p",
    245:"480p",246:"480p",247:"720p",248:"1080p",264:"1440p",266:"2160p",
    271:"1440p",272:"2160p",298:"720p60",299:"1080p60",302:"720p60",
    303:"1080p60",308:"1440p60",313:"2160p",315:"2160p60",
    330:"144p60 HDR",331:"240p60 HDR",332:"480p60 HDR",333:"720p60 HDR",
    334:"1080p60 HDR",335:"1440p60 HDR",336:"2160p60 HDR",337:"2160p60 HDR",
    394:"144p",395:"240p",396:"360p",397:"480p",398:"720p60",399:"1080p",
    400:"1440p",401:"2160p",402:"2160p",571:"2160p60",
    139:"audio 48k",140:"audio 128k",141:"audio 256k",
    171:"audio 128k",172:"audio 256k",249:"audio 50k",250:"audio 70k",
    251:"audio 160k",256:"audio 192k",258:"audio 384k",
    325:"audio", 328:"audio", 599:"audio 30k", 600:"audio 36k",
};
const AUDIO_ITAGS = new Set([139,140,141,171,172,249,250,251,256,258,325,328,599,600]);
const AV_ITAGS = new Set([17,18,22,37,59]); // progressive (v+a in one)
// Codec family per itag — two "MP4 1080p" rows are meaningless unless
// the codec is named: AVC, VP9 and AV1 differ wildly in quality-per-bit.
const ITAG_CODEC = {
    137:"AVC",136:"AVC",135:"AVC",134:"AVC",133:"AVC",160:"AVC",
    18:"AVC",22:"AVC",37:"AVC",59:"AVC",298:"AVC",299:"AVC",
    242:"VP9",243:"VP9",244:"VP9",247:"VP9",248:"VP9",271:"VP9",
    272:"VP9",302:"VP9",303:"VP9",308:"VP9",313:"VP9",315:"VP9",
    394:"AV1",395:"AV1",396:"AV1",397:"AV1",398:"AV1",399:"AV1",
    139:"AAC",140:"AAC",141:"AAC",599:"AAC",
    171:"Vorbis",172:"Vorbis",249:"Opus",250:"Opus",251:"Opus",600:"Opus",
};
// codecs= token on a mimeType is ground truth when it exists.
function codecShort(mimeType) {
    const c = /codecs="?([^";]+)/i.exec(mimeType || "");
    const s = (c ? c[1] : "").toLowerCase();
    if (/^avc1|^avc3/.test(s)) return "AVC";
    if (/^vp9|^vp09/.test(s)) return "VP9";
    if (/^av01/.test(s)) return "AV1";
    if (/^hev1|^hvc1/.test(s)) return "HEVC";
    if (/^mp4a/.test(s)) return "AAC";
    if (/^opus/.test(s)) return "Opus";
    if (/^vorbis/.test(s)) return "Vorbis";
    return "";
}
function gvParams(url) {
    try {
        const u = new URL(url);
        if (u.protocol !== "https:" || !hostListed(u.hostname, ["googlevideo.com"])
            || u.pathname.startsWith("/api/manifest/")) return null;
        const p = u.searchParams;
        const itag = Number(p.get("itag"));
        if (!Number.isSafeInteger(itag) || itag <= 0) return null;
        return {
            itag,
            mime: decodeURIComponent(p.get("mime") || ""),
            dur: +((p.get("dur") || 0)),
            clen: +(p.get("clen") || 0),
        };
    } catch (e) { return null; }
}
function streamKind(url) {
    const g = gvParams(url);
    if (!g) return "file";
    if (AUDIO_ITAGS.has(g.itag) || /^audio\//i.test(g.mime)) return "audio";
    if (AV_ITAGS.has(g.itag)) return "av";
    return "video";
}
// Human label for the panel: "MP4 1080p60 · video only", "M4A audio 128k"…
function describeMedia(url, mime) {
    const legacy = legacyFlvManifest(url, mime);
    if (legacy) return legacy === "hds" ? "Adobe HDS stream" : "Lumberjack stream";
    const g = gvParams(url);
    if (g) {
        const cont = /webm/i.test(g.mime) ? "WebM" : /mp4/i.test(g.mime) ? "MP4"
            : /m4a|audio/i.test(g.mime) ? "M4A" : "";
        const q = ITAG[g.itag] || (g.itag ? "itag " + g.itag : "");
        const codec = ITAG_CODEC[g.itag] || "";
        const kind = streamKind(url);
        const kindTxt = kind === "video" ? "video only" : kind === "audio" ? "audio" : "";
        if (q) {
            return [cont, codec, q + (kind === "video" ? " · video only" : kind === "audio" ? " · audio" : "")]
                .filter(Boolean).join(" ");
        }
        return [cont, kindTxt].filter(Boolean).join(" ") || "Video stream";
    }
    if (/\.m3u8([?#]|$)/i.test(url) || /mpegurl/i.test(mime)) return "HLS stream";
    if (/\.mpd([?#]|$)/i.test(url) || /dash\+xml/i.test(mime)) return "DASH stream";
    if (mime && /^video\/mp4/i.test(mime)) return "MP4 video";
    if (mime && /^audio\//i.test(mime)) return mime.split("/")[1].toUpperCase() + " audio";
    const ext = extOf(url);
    return ext ? ext.toUpperCase() + " file" : "Media";
}
// Panel order: best quality first —
// resolution desc, progressive (av) streams ahead of bare video-only,
// audio last.
function mediaRank(m) {
    // Subtitle tracks come last, after audio.
    if (m && m.subtitle) return 0;
    // Rows of a stream's quality list: best first, audio-only last.
    if (m && m.ladder) return m.audioOnly ? 1 : (m.height || 0) * 4 + 11;
    const g = (m && gvParams(m.url)) || {};
    const itag = g.itag || (m && m.itag) || 0;
    if (itag) {
        if (m.audioOnly || AUDIO_ITAGS.has(itag)) return 1;
        const px = m.height || parseInt(ITAG[itag] || m.label || "", 10) || 0;
        return px * 4 + (AV_ITAGS.has(itag) ? 2 : 0) + 10;
    }
    if (m && isManifest(m)) return 3;
    return 2;
}
function inMediaFrame(row, frame) {
    return frame?.frameId == null || ((row.frameId ?? 0) === frame.frameId
        && (!row.documentId || !frame.documentId || row.documentId === frame.documentId));
}
function mediaSorted(tabId, frame) {
    const rows = (media.get(tabId) || []).filter((row) => inMediaFrame(row, frame));
    const manifests = rows.filter(isManifest);
    const seen = new Set();
    return rows.sort((a, b) => mediaRank(b) - mediaRank(a)).filter((row) => {
        if (frame?.playerUrls && (row.declaredOnly || (row.playerSource && frame.playerUrls.size))
            && !frame.playerUrls.has(row.url)) return false;
        if (!isManifest(row) && isSegmentEntry(row, manifests.filter((m) => inMediaFrame(m, row)))) return false;
        if (seen.has(row.url)) return false;
        seen.add(row.url);
        return true;
    });
}
function panelPage(sender) {
    return /^https?:\/\//i.test(sender.url || "") ? sender.url : sender.tab?.url;
}
function isMeetPanel(sender) {
    // A meeting can load incidental HTTP media, but its call tiles aren't downloads.
    return hostOf(panelPage(sender)) === "meet.google.com" || hostOf(sender.tab?.url) === "meet.google.com";
}

// "<page title>.<ext>" — CDN basenames like "videoplayback" are not
// filenames. Ext follows the stream's container, not a blind .mp4.
function pageTitle(tab) {
    return (tab && tab.title || "")
        .replace(/\s*-\s*YouTube$/, "")
        .replace(/[\\/:*?"<>|]/g, " ").trim();
}
// A row named ".<lang>.vtt" (a subtitle track) is saved after the page.
function rowFileName(filename, title) {
    return filename && filename.startsWith(".") ? (title || "video") + filename : filename;
}
function downloadRowName(url, filename, title) {
    return filename && !/\.(m3u8|mpd)$/i.test(filename)
        ? rowFileName(filename, title) : mediaFileName(url, title);
}
function mediaFileName(url, title) {
    const g = gvParams(url);
    let ext = "";
    if (g) {
        ext = /webm/i.test(g.mime) ? ".webm" : ".mp4";
        if (AUDIO_ITAGS.has(g.itag)) ext = /webm/i.test(g.mime) ? ".weba" : ".m4a";
    } else {
        const e = extOf(url);
        // A playlist saves as the stream it describes.
        ext = e && !/^(m3u8|mpd)$/i.test(e) ? "." + e : ".mp4";
    }
    return (title || "video") + ext;
}

function audioBitrate(itag) {
    const kbps = /^audio (\d+)k$/.exec(ITAG[itag] || "")?.[1];
    return Number(kbps || 0) * 1000;
}
// Pick the best audio-only partner for a video-only googlevideo URL.
// Any audio container qualifies — the engine's native muxers cover
// both paths (isom → .mp4 for mp4 pairs, mkv → .mkv when either side
// is WebM). Prefer normal volume, the default language, a compatible
// container for MP4, and the highest bitrate in that order.
function findAudioIn(list, mp4v) {
    const cands = (list || []).filter((m) => streamKind(m.url) === "audio" || (m.sabrFormat && m.audioOnly));
    const ranked = cands.map((m) => {
        const g = gvParams(m.url) || {};
        const itag = g.itag || m.itag;
        const mime = m.mime || g.mime || "";
        const webm = mime ? /webm/i.test(mime) : /^(Opus|Vorbis)$/.test(ITAG_CODEC[itag] || "");
        const drc = m.drc || /[?&]xtags=[^&]*drc/i.test(m.url) || /[?&]drc=1(&|$)/.test(m.url);
        return { row: m, normal: !drc, primary: m.aDefault !== false, preferredContainer: mp4v && !webm,
            bitrate: m.bitrate || (g.dur > 0 ? (m.size || g.clen || 0) * 8 / g.dur : 0) || audioBitrate(itag) };
    });
    ranked.sort((a, b) => Number(b.normal) - Number(a.normal) || Number(b.primary) - Number(a.primary)
        || Number(b.preferredContainer) - Number(a.preferredContainer) || b.bitrate - a.bitrate);
    return ranked[0]?.row || null;
}
// "<title>.mp4" only when both parts are mp4-container — anything
// with a WebM side muxes to Matroska, so the name must say .mkv.
function pairFileName(title, vurl, aurl) {
    const vm = (gvParams(vurl) || {}).mime || "";
    const am = (gvParams(aurl) || {}).mime || "";
    const bothMp4 = !/webm/i.test(vm) && !/webm/i.test(am);
    return (title || "video") + (bothMp4 ? ".mp4" : ".mkv");
}

// ------------------------------------------------- YouTube player-response
const YT_CACHE = new Map(); // document and video → {at, list, ttl}
const YT_TTL = 120000;
function ytVideoId(url) {
    try {
        const u = new URL(url);
        if (/^youtu\.be$/i.test(u.hostname)) return u.pathname.slice(1).split("/")[0] || null;
        if (!/(^|\.)youtube\.com$/i.test(u.hostname)) return null;
        if (u.pathname === "/watch") return u.searchParams.get("v");
        const m = /^\/(shorts|embed|live)\/([\w-]+)/.exec(u.pathname);
        return m ? m[2] : null;
    } catch (e) { return null; }
}
function ytMediaUrl(url, includeYoutube = false) {
    try {
        const u = new URL(url);
        return u.protocol === "https:" && !u.username && !u.password
            && hostListed(u.hostname, includeYoutube ? ["googlevideo.com", "youtube.com"] : ["googlevideo.com"]);
    } catch { return false; }
}
function ytPlayback(list) {
    if (list.some(isManifest) || (list.some((r) => r.ytAdaptive && !r.audioOnly)
        && list.some((r) => r.audioOnly))) return 3;
    if (list.some((r) => r.ytProgressive)) return 2;
    return list.some((r) => !r.subtitle) ? 1 : 0;
}
// Keep the direct streams and, if needed, a manifest that the existing
// HLS or DASH downloader can expand into a rendition ladder.
function ytListFromData(d, page) {
    const sd = d && d.streamingData;
    // A live broadcast is recorded from its HLS manifest (the quality
    // rows come from it, and Stop keeps what was recorded); its adaptive
    // formats are segment streams, not files.
    const live = !!(d && d.videoDetails && d.videoDetails.isLive);
    const formats = sd && !live ? [
        ...(Array.isArray(sd.formats) ? sd.formats.map((f) => [f, false]) : []),
        ...(Array.isArray(sd.adaptiveFormats) ? sd.adaptiveFormats.map((f) => [f, true]) : []),
    ] : [];
    const list = [];
    for (const [f, adaptive] of formats) {
        if (!ytMediaUrl(f?.url)) continue;
        const mime = (f.mimeType || "").split(";")[0];
        if (!/^(audio|video)\//i.test(mime)) continue;
        const isAud = /^audio\//i.test(mime);
        const cont = /webm|opus/i.test(mime) ? "WebM"
            : /mp4|m4a/i.test(mime) ? (isAud ? "M4A" : "MP4") : "";
        const q = f.qualityLabel || (ITAG[f.itag] || "");
        const codec = codecShort(f.mimeType) || ITAG_CODEC[f.itag] || "";
        const bitrate = isAud ? (Number(f.averageBitrate) || Number(f.bitrate) || audioBitrate(f.itag)) : 0;
        const label = isAud
            ? [cont, codec || "audio", bitrate > 0 ? Math.round(bitrate / 1000) + " kbps" : ""].filter(Boolean).join(" ")
            : [cont, codec, q + (adaptive ? " · video only" : "")]
                .filter(Boolean).join(" ").replace(/\s+/g, " ").trim();
        // referer carries the video's page URL — `grab` derives yt_vid
        // from it; without it a popup-started download can't re-mint
        // the windowed link and 403s mid-download (B18).
        // Dubbed and "stable volume" (DRC) audio tracks are labelled and
        // never picked as the default partner.
        const at = f.audioTrack || null;
        const drc = !!f.isDrc || /drc/i.test(f.xtags || "");
        let lbl = label;
        if (isAud && at && at.displayName && !at.audioIsDefault) lbl += " · " + at.displayName;
        if (isAud && drc) lbl += " · stable volume";
        const size = +f.contentLength || 0;
        if (size) lbl += " · " + fmtSize(size);
        list.push({
            url: f.url, label: lbl, mime, itag: f.itag, yt: true, referer: page,
            height: isAud ? 0 : (Number(f.height) || parseInt(q, 10) || 0),
            audioOnly: isAud, ytAdaptive: adaptive, ytProgressive: !adaptive && !isAud,
            aDefault: at ? !!at.audioIsDefault : true, drc, size, bitrate,
        });
    }
    if (sd && ytPlayback(list) < 3) {
        for (const [key, mime] of [["hlsManifestUrl", "application/vnd.apple.mpegurl"],
            ["dashManifestUrl", "application/dash+xml"]]) {
            const url = sd[key];
            if (ytMediaUrl(url, true)) list.push({
                url, mime, label: live ? "Live stream" : describeMedia(url, mime), yt: true, live, referer: page,
            });
        }
    }
    // Subtitles from captionTracks:
    // "VTT EN · English", auto-generated tracks marked "(ASR)". The track
    // URL asks for WebVTT (fmt=vtt replaces the srv3 the player response
    // names). Translated tracks aren't offered: YouTube refuses them
    // outside its own player.
    const caps = (d && d.captions && d.captions.playerCaptionsTracklistRenderer) || {};
    for (const t of caps.captionTracks || []) {
        if (!t.baseUrl) continue;
        let url;
        try {
            const u = new URL(t.baseUrl, "https://www.youtube.com/");
            u.searchParams.set("fmt", "vtt");
            u.searchParams.delete("tlang");
            url = u.toString();
        } catch (e) { continue; }
        const lang = t.languageCode || "und";
        const name = (t.name && (t.name.simpleText
            || (t.name.runs || []).map((r) => r.text).join(""))) || lang;
        const asr = t.kind === "asr";
        list.push({
            url, mime: "text/vtt", yt: true, referer: page, subtitle: true, lang,
            label: "VTT " + lang.toUpperCase() + " · " + name.replace(/\s*\(auto-generated\)\s*$/i, "")
                + (asr ? " (ASR)" : ""),
            filename: "." + lang + (asr ? ".asr" : "") + ".vtt",
        });
    }
    return list;
}
const YT_BODY = (vid) => JSON.stringify({
    context: { client: { clientName: "ANDROID", clientVersion: "20.10.38", androidSdkVersion: 30, hl: "en" } },
    videoId: vid, contentCheckOk: true, racyCheckOk: true,
});
// The worker's own fetch is cross-origin — fine everywhere except
// browsers that filter extension requests. The same probe through the
// page realm (inject.js) is same-origin and cookie-carrying, so it is
// the escalation when the direct fetch yields nothing. It must run in
// the frame the video lives in — a probe relayed through a third-party
// page's top frame would fail CORS for embedded players.
function ytProbePage(tabId, frameId, vid, cb) {
    if (!tabId) return cb(null);
    try {
        chrome.tabs.sendMessage(tabId, { wdm: "yt_probe", videoId: vid },
            { frameId: frameId || 0 }, (r) => {
                if (chrome.runtime.lastError || !r) return cb(null);
                cb(r.data || null);
            });
    } catch (e) { cb(null); }
}
// The player response and resolved URLs belong to the document that
// requested them, including signed-in playback URLs and caption tracks.
const YT_PAGE = new Map(); // document and video → {at, data}
const YT_SABR = new Map(); // document → {at, url, resource}

function sabrScope(tabId, frame, pageUrl) {
    return manifestKey({ tabId, frameId: frame?.frameId, documentId: frame?.documentId, referer: pageUrl, url: "sabr" });
}

function sabrAddress(raw) {
    if (!ytMediaUrl(raw) || raw.length > 16384) return null;
    const url = new URL(raw);
    const resource = url.searchParams.get("id");
    if (url.port || url.hash || url.pathname !== "/videoplayback" || !resource
        || url.searchParams.get("sabr") !== "1") return null;
    return { url: raw, resource };
}

function ytSabrRows(pageUrl, tabId, frame) {
    const vid = ytVideoId(pageUrl);
    const source = YT_SABR.get(sabrScope(tabId, frame, pageUrl));
    const key = manifestKey({ tabId, frameId: frame?.frameId, documentId: frame?.documentId,
        referer: pageUrl, url: vid });
    const player = YT_PAGE.get(key)?.data;
    const initial = sabrAddress(player?.streamingData?.serverAbrStreamingUrl);
    if (!source || Date.now() - source.at > 20 * 60e3 || !initial || initial.resource !== source.resource
        || player.videoDetails?.isLive || typeof player.sabrConfig !== "string" || !player.sabrConfig
        || player.sabrConfig.length > 65536) return [];

    const adaptive = player.streamingData.adaptiveFormats;
    if (!Array.isArray(adaptive)) return [];
    const rows = [];
    for (const f of adaptive.slice(0, 150)) {
        if (!f || f.drmFamilies?.length || f.licenseInfos?.length || f.drmTrackType
            || !Number.isSafeInteger(f.itag) || f.itag <= 0 || !/^\d+$/.test(f.lastModified || "")) continue;
        const [row] = ytListFromData({ streamingData: { adaptiveFormats: [{ ...f, url: source.url }] } }, pageUrl);
        if (!row || !/^(audio|video)\/(mp4|webm)$/.test(row.mime)) continue;
        const modified = Number(f.lastModified);
        const height = row.audioOnly ? 0 : row.height;
        if (!Number.isSafeInteger(modified) || modified <= 0 || (!row.audioOnly && (!height || height > 16384))) continue;
        rows.push({ ...row, sabrFormat: { itag: f.itag, modified, tags: String(f.xtags || ""), mime: row.mime, height } });
    }
    const output = [];
    for (const row of rows) {
        const audio = row.audioOnly ? row : findAudioIn(rows, row.mime === "video/mp4");
        if (!audio) continue;
        const ext = row.audioOnly ? (row.mime === "audio/mp4" ? "m4a" : "weba")
            : (row.mime === "video/mp4" && audio.mime === "audio/mp4" ? "mp4" : "mkv");
        const variant = `wdm:sabr:${row.itag}:${row.sabrFormat.modified}:${row.sabrFormat.tags}`;
        const label = row.audioOnly ? row.label : row.label.replace(" · video only", "");
        output.push({ ...row, label, filename: "." + ext, variant,
            sabr: { config: player.sabrConfig, video: row.audioOnly ? null : row.sabrFormat, audio: audio.sabrFormat } });
    }
    return output;
}

function ytFormats(pageUrl, tabId, frame, cb) {
    const vid = ytVideoId(pageUrl);
    if (!vid) return cb(null);
    const key = manifestKey({ tabId, frameId: frame?.frameId, documentId: frame?.documentId,
        referer: pageUrl, url: vid });
    const deliver = (list) => {
        const rows = list || [];
        const supplemental = ytSabrRows(pageUrl, tabId, frame)
            .filter((s) => !rows.some((r) => r.itag === s.itag && s.audioOnly === r.audioOnly))
            .map(({ sabr, sabrFormat, ...row }) => row);
        cb(supplemental.length ? rows.concat(supplemental) : list);
    };
    const hit = YT_CACHE.get(key);
    if (hit && Date.now() - hit.at < hit.ttl) return deliver(hit.list);
    const page = YT_PAGE.get(key);
    const pageRows = page && Date.now() - page.at < YT_TTL ? ytListFromData(page.data, pageUrl) : [];
    let fallback = pageRows;
    const finish = (rows) => {
        const tier = ytPlayback(rows);
        if (!tier) return deliver(null);
        const list = rows.slice();
        const needCaptions = !rows.some((r) => r.subtitle);
        for (const row of [...pageRows, ...fallback]) {
            if (row.ytProgressive && !list.some((r) => r.ytProgressive && r.itag === row.itag)) list.push(row);
            if (needCaptions && row.subtitle && !list.some((r) => r.url === row.url)) list.push(row);
        }
        YT_CACHE.delete(key);
        YT_CACHE.set(key, { at: Date.now(), list, ttl: tier === 3 ? YT_TTL : 10000 });
        if (YT_CACHE.size > 40) YT_CACHE.delete(YT_CACHE.keys().next().value);
        deliver(list);
    };
    if (ytPlayback(pageRows) === 3) return finish(pageRows);
    const done = (d) => {
        const rows = ytListFromData(d, pageUrl);
        const tier = ytPlayback(rows);
        if (tier === 3) return finish(rows);
        if (tier > ytPlayback(fallback)) fallback = rows;
        ytViaApp(vid, (native) => {
            const nativeRows = ytListFromData(native, pageUrl);
            finish(ytPlayback(nativeRows) >= ytPlayback(fallback) ? nativeRows : fallback);
        });
    };
    // Page realm first — inject.js's probe is same-origin, carries
    // the session cookies, and escalates to the SAPISIDHASH-authed
    // request for gated videos. The worker's own fetch is only a
    // fallback: YouTube 403s chrome-extension Origins, so it almost
    // never answers.
    const sw = () => fetch("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: YT_BODY(vid),
    }).then((r) => r.json()).then(done, () => done(null));
    if (tabId) ytProbePage(tabId, frame?.frameId, vid, (d) => {
        if (d) done(d); else sw();
    });
    else sw();
}
// Ciphered formats, solved inside WDM (native host → crate::youtube,
// which runs the player script in an embedded JavaScript engine). The
// browser's YouTube cookies ride along so videos this session may watch
// resolve too. The answer has the player-response shape.
function ytViaApp(vid, cb) {
    pageCtx("https://www.youtube.com/", (ctx) => {
        sendToApp({ cmd: "yt_formats", video_id: vid, cookies: ctx.cookies },
            (r) => cb(r && r.ok ? r.data : null), 90e3);
    });
}
// ---------------------------------------------------- stream quality list
// An HLS master playlist or DASH manifest becomes one row per quality,
// labelled with the quality ("MP4 720p HD", "M4A 128 kbps") and
// a size when the stream's length is known. The native host fetches and
// parses the manifest; picking a row downloads that variant/representation.
const LADDER = new Map();
const LADDER_TTL = 60000;
function fmtSize(n) {
    if (!n || n <= 0) return "";
    const u = ["bytes", "KB", "MB", "GB", "TB"];
    let i = 0;
    let v = n;
    while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
    return i === 0 ? n + " bytes" : v.toFixed(2) + " " + u[i];
}
// Manifests the page's own player fetched (inject.js): the quality list
// is read from them, no second request (one-time tokens refuse one).
const PAGE_MANIFESTS = new Map();
const PAGE_MANIFEST_TTL = 10 * 60e3;
function manifestKey(m) {
    return JSON.stringify([m.tabId, m.frameId || 0, m.documentId || m.referer, m.url]);
}
function playlistSegments(body, base) {
    if (!body.trimStart().startsWith("#EXTM3U") || !/^#EXTINF:/m.test(body)) return;
    const segments = new Set();
    for (const line of body.split(/\r?\n/)) {
        const s = line.trim();
        const u = s.startsWith("#EXT-X-MAP:") ? /\bURI="([^"]+)"/.exec(s)?.[1]
            : s && !s.startsWith("#") ? s : null;
        if (u) {
            try { segments.add(new URL(u, base).href.split("#")[0]); } catch { /* invalid URI */ }
        }
    }
    return segments;
}

function notePlayerSources(sender, sources) {
    if (!sender.tab || !Array.isArray(sources)) return sender;
    const playerUrls = new Set();
    for (const s of sources.slice(0, 32)) {
        if (typeof s?.url !== "string" || !/^https?:\/\//i.test(s.url)) continue;
        playerUrls.add(wholeFileUrl(s.url));
        noteMedia(sender.tab.id, { url: s.url, mime: typeof s.mime === "string" ? s.mime : "",
            label: typeof s.label === "string" && s.label.length <= 120 ? s.label : undefined,
            filename: fileNameFromUrl(s.url), tabId: sender.tab.id, frameId: sender.frameId,
            documentId: sender.documentId, referer: panelPage(sender), playerSource: true, t: Date.now() });
    }
    return { ...sender, playerUrls };
}
function knownProtected(tabId, frame, referer, url) {
    if (!url) return false;
    const source = { tabId, frameId: frame?.frameId, documentId: frame?.documentId, referer, url };
    if (!source.documentId) {
        const row = mediaSorted(tabId, { frameId: source.frameId ?? 0 }).find((m) => m.url === url);
        if (row?.documentId) source.documentId = row.documentId;
    }
    const hit = LADDER.get(manifestKey(source));
    return !!hit?.protected && Date.now() - hit.at < LADDER_TTL;
}
async function readTextLimited(response, max) {
    if (!response.body || typeof response.body.getReader !== "function") {
        const text = await response.text();
        return text.length <= max ? text : null;
    }
    const reader = response.body.getReader();
    const chunks = [];
    let total = 0;
    for (;;) {
        const part = await reader.read();
        if (part.done) break;
        total += part.value ? part.value.byteLength : 0;
        if (total > max) {
            try { await reader.cancel(); } catch { /* already closed */ }
            return null;
        }
        if (part.value) chunks.push(part.value);
    }
    const bytes = new Uint8Array(total);
    let at = 0;
    for (const chunk of chunks) { bytes.set(chunk, at); at += chunk.byteLength; }
    return new TextDecoder().decode(bytes);
}
// Some media CDNs answer browser-shaped TLS much more readily than the
// native downloader's TLS (Dailymotion's manifest director is the observed
// case). The browser is already the playback client, so one exact retry of
// the manifest URL through it is both the compatible and least invasive path.
function fetchManifestBrowser(url, cb) {
    if (!/^https?:\/\//i.test(url) || typeof fetch !== "function") return cb(null);
    const ctrl = typeof AbortController === "function" ? new AbortController() : null;
    let done = false;
    const finish = (out) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        cb(out);
    };
    const timer = setTimeout(() => {
        try { ctrl?.abort(); } catch { /* unsupported */ }
        finish(null);
    }, 8000);
    fetch(url, {
        credentials: "include", cache: "no-store", redirect: "follow",
        signal: ctrl ? ctrl.signal : undefined,
    }).then((r) => {
        if (!r || !r.ok) return null;
        const len = Number(r.headers && r.headers.get && r.headers.get("content-length"));
        if (len > 4 * 1024 * 1024) return null;
        return readTextLimited(r, 4 * 1024 * 1024).then((body) => body && { body, url: r.url || url });
    }).then(finish).catch(() => finish(null));
}
function ladderFor(m, cb) {
    const key = manifestKey(m);
    const hit = LADDER.get(key);
    if (hit && Date.now() - hit.at < LADDER_TTL) {
        if (hit.waiters) { hit.waiters.push(cb); return; }
        return cb(hit.rows, hit.protected);
    }
    const pending = { at: Date.now(), waiters: [cb] };
    LADDER.set(key, pending);
    if (LADDER.size > MAX_MEDIA) LADDER.delete(LADDER.keys().next().value);
    const answer = (rows, protectedStream) => {
        if (LADDER.get(key) === pending) {
            if (rows?.length || protectedStream) LADDER.set(key, { at: Date.now(), rows, protected: protectedStream });
            else LADDER.delete(key);
        }
        for (const respond of pending.waiters) respond(rows, protectedStream);
    };
    const ask = (ctx, body, bodyUrl, browserTried) => {
        sendToApp({
            cmd: "media_ladder", url: m.url, referer: m.referer, body, body_url: bodyUrl,
            format: legacyFlvManifest(m.url, m.mime) === "hds" ? "hds" : undefined,
            cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
            proxy: browserProxy || undefined,
        }, (r) => {
            const rows = (r?.ok && Array.isArray(r.rows)) ? r.rows.map((q) => ({
                ...q, hls: r.kind === "hls", selfContained: r.self_contained_renditions === true,
                packedAac: r.packed_aac === true,
            })) : null;
            const protectedStream = !!r?.protected;
            if (!rows?.length && !protectedStream && body === undefined && !browserTried) {
                return fetchManifestBrowser(m.url, (got) => {
                    if (got?.body) return ask(ctx, got.body, got.url, true);
                    answer(null, false);
                });
            }
            answer(rows, protectedStream);
        }, 25e3);
    };
    const captured = PAGE_MANIFESTS.get(key);
    const body = captured && Date.now() - captured.at < PAGE_MANIFEST_TTL ? captured.body : undefined;
    pageCtx(m.url, (ctx) => ask(ctx, body, undefined, false), m.referer);
}
function expandLadders(list, cb) {
    const out = [];
    const blockedVariants = new Set();
    const packedAudio = new Set();
    const masters = [];
    let protectedStream = false;
    const finish = async () => {
        // A master can omit key information while every media playlist
        // declares FairPlay. PSSH or a known protected sibling warrants
        // checking the children. Only a parsed playlist can reject one.
        const children = new Map();
        for (const { master, urls } of masters) {
            const entries = urls.map((url) => ({ ...master, url }));
            if (!/[?&]pssh=[^&#]+/i.test(master.url)
                && !entries.some((m) => blockedVariants.has(manifestKey(m)))) continue;
            for (const m of entries) children.set(manifestKey(m), m);
        }
        const inspect = Array.from(children.values());
        for (let i = 0; i < inspect.length; i += 4) {
            const known = await Promise.all(inspect.slice(i, i + 4).map((m) =>
                new Promise((resolve) => ladderFor(m, (rows, blocked) => {
                    if (blocked) { blockedVariants.add(manifestKey(m)); protectedStream = true; }
                    resolve(!!rows || blocked);
                }))));
            if (known.some((ok) => !ok)) break;
        }
        // Playback can expose both the master and its selected media
        // playlist. Keep the master's quality label for that rendition.
        const variants = new Map();
        for (const row of out) {
            if (/^https?:/i.test(row.variant || "") && row.variant !== row.url) {
                variants.set(manifestKey({ ...row, url: row.variant }), row);
            }
        }
        const rows = out.flatMap((row) => {
            if (row.variant && blockedVariants.has(manifestKey({ ...row, url: row.variant }))) return [];
            const parent = variants.get(manifestKey(row));
            if (!parent) return [row];
            if (row.variant === row.url) return [];
            if (row.variant === "wdm:hls-original-ts" || row.variant === "wdm:hls-mkv") {
                const label = parent.height ? row.label + " " + parent.height + "p" : row.label;
                if (!parent.selfContained) {
                    if (row.variant === "wdm:hls-original-ts") {
                        if (!parent.audioRendition || !packedAudio.has(manifestKey({ ...parent, url: parent.audioRendition }))) return [];
                        const label = "MPEG-TS + AAC" + (parent.height ? " " + parent.height + "p" : "");
                        return [{ ...parent, variant: "wdm:hls-ts-aac:" + row.url, label, filename: ".ts" }];
                    }
                    return [{ ...parent, variant: "wdm:hls-mkv:" + row.url, label, filename: ".mkv" }];
                }
                return [{ ...row, label }];
            }
            return [row];
        });
        return cb(rows.sort((a, b) => mediaRank(b) - mediaRank(a)), protectedStream);
    };
    let i = 0;
    const next = () => {
        if (i >= list.length) return finish();
        const m = list[i++];
        if (!isManifest(m)) {
            const legacy = legacyFlvManifest(m.url, m.mime);
            if (legacy === "hds") {
                return ladderFor(m, (rows, blocked) => {
                    if (blocked) protectedStream = true;
                    else if (rows?.length) {
                        for (const q of rows.slice(0, 64)) {
                            out.push({ ...m, variant: q.id, label: q.label,
                                filename: q.extension === "mp4" ? ".mp4" : ".flv" });
                        }
                    } else {
                        out.push({ ...m, variant: "wdm:hds-flv" });
                        out.push({ ...m, variant: "wdm:hds-mp4", label: "MP4", filename: ".mp4" });
                    }
                    return next();
                });
            }
            out.push(legacy ? { ...m, variant: `wdm:${legacy}-flv` } : m);
            if (legacy || /\.flv([?#]|$)/i.test(m.url) || /^video\/x-flv/i.test(m.mime || "")) {
                out.push({ ...m, variant: `wdm:${legacy || "flv"}-mp4`, label: "MP4", filename: ".mp4" });
            }
            return next();
        }
        ladderFor(m, (rows, blocked) => {
            if (blocked) { protectedStream = true; blockedVariants.add(manifestKey(m)); return next(); }
            if (!rows) { out.push(m); return next(); }
            if (rows.some((q) => q.packedAac)) packedAudio.add(manifestKey(m));
            const children = rows.slice(0, 64).filter((q) => q.hls && !q.subtitle && /^https?:\/\//i.test(q.id) && q.id !== m.url);
            if (children.length) masters.push({ master: m, urls: children.map((q) => q.id) });
            for (const q of rows.slice(0, 64)) {
                const size = fmtSize(q.size);
                const row = Object.assign({}, m, {
                    variant: q.id,
                    selfContained: q.selfContained,
                    audioRendition: q.audio_rendition,
                    label: q.label + (size ? " · " + size : ""),
                    height: q.height || 0,
                    audioOnly: !!q.audio_only,
                    size: q.size || 0,
                    ladder: true,
                });
                if (!m.filename || m.filename === fileNameFromUrl(m.url) || /\.(m3u8|mpd)$/i.test(m.filename)) {
                    row.filename = q.audio_only ? ".m4a" : ".mp4";
                }
                if (q.subtitle) {
                    // Saved as "<page title>.<lang>.<vtt|ttml>".
                    row.subtitle = true;
                    row.lang = q.lang || "";
                    const ext = /^TTML/i.test(q.label) ? "ttml" : "vtt";
                    row.filename = (q.lang ? "." + q.lang : "") + "." + ext;
                }
                if (q.id === "wdm:hls-original-ts") row.filename = ".ts";
                if (q.id === "wdm:hls-mkv") row.filename = ".mkv";
                out.push(row);
            }
            next();
        });
    };
    next();
}

// Pages whose players build their streams from page data — the app's
// site extractors (crate::sites) read them: Vimeo/Dailymotion from
// their own config, the signed-in sites from this page's HTML.
const SITE_RE = /(^|\.)(vimeo\.com|dailymotion\.com|dai\.ly|facebook\.com|fb\.watch|workplace\.com|instagram\.com|vk\.com|vk\.ru|vkvideo\.ru|ok\.ru|x\.com|twitter\.com|reddit\.com|redditmedia\.com|tiktok\.com|tiktokv\.com|twitch\.tv|streamable\.com|rumble\.com|soundcloud\.com|bitchute\.com|odysee\.com|lbry\.tv|tumblr\.com|bilibili\.com|b23\.tv)$/i;
const PAGE_HTML_RE = /(^|\.)(facebook\.com|fb\.watch|workplace\.com|instagram\.com|vk\.com|vk\.ru|vkvideo\.ru|ok\.ru|x\.com|twitter\.com|reddit\.com|redditmedia\.com|tiktok\.com|tiktokv\.com|rumble\.com|tumblr\.com|bilibili\.com)$/i;
const PINTEREST_RE = /(^|\.)pinterest\.[a-z0-9.-]+$/i;
const SITE_CACHE = new Map(); // page url -> {at, rows}
function siteProbe(tabId, frame, site, cb, program) {
    if (!tabId) return cb(null);
    try {
        chrome.tabs.sendMessage(tabId, { wdm: "site_probe", site, rules: program || undefined }, { frameId: frame?.frameId || 0 }, (r) => {
            if (chrome.runtime.lastError) return cb(null);
            cb(r && r.data);
        });
    } catch (e) { cb(null); }
}
const RULE_CACHE = new Map(); // frame url -> {at, rows}; active catalog probes
function ruleMedia(tabId, tabUrl, frame, program, cb) {
    if (!tabId || !programHasProbes(program)) return cb([]);
    const key = (frame?.frameId || 0) + ":" + tabUrl;
    const hit = RULE_CACHE.get(key);
    if (hit && Date.now() - hit.at < (hit.rows.length ? 60000 : 15000)) return cb(hit.rows);
    siteProbe(tabId, frame, "rules", (data) => {
        const rows = [];
        for (const x of (data && data.kind === "media_rule_probe" && Array.isArray(data.rows) ? data.rows : []).slice(0, 64)) {
            if (!x || typeof x.url !== "string" || !/^https?:\/\//i.test(x.url) || x.url.length > 4096) continue;
            rows.push({
                url: x.url,
                mime: typeof x.mime === "string" ? x.mime.slice(0, 120) : "",
                label: typeof x.label === "string" && x.label ? x.label.slice(0, 120) : undefined,
                referer: tabUrl,
                rule: true,
            });
        }
        RULE_CACHE.set(key, { at: Date.now(), rows });
        if (RULE_CACHE.size > 200) RULE_CACHE.delete(RULE_CACHE.keys().next().value);
        cb(rows);
    }, program);
}
function siteMedia(tabId, tabUrl, cb, frame) {
    let host = "";
    try { host = new URL(tabUrl).hostname; } catch (e) { return cb([]); }
    if (!SITE_RE.test(host) && !PINTEREST_RE.test(host)) return cb([]);
    const hit = SITE_CACHE.get(tabUrl);
    if (hit && Date.now() - hit.at < 60000) return cb(hit.rows);
    pageCtx(tabUrl, (ctx) => {
        const probeSite = /(^|\.)rumble\.com$/i.test(host) ? "rumble"
            : /(^|\.)instagram\.com$/i.test(host) ? "instagram"
            : /(^|\.)bilibili\.com$/i.test(host) ? "bilibili"
            : /(^|\.)dailymotion\.com$/i.test(host) ? "dailymotion" : null;
        const ask = (html, probe) => {
            sendToApp({
                cmd: "site_media", page: tabUrl, html: html || undefined, probe: probe || undefined,
                cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
            }, (r) => {
                const rows = [];
                for (const x of (r && r.ok && r.rows) || []) {
                    const row = { url: x.url, label: x.label, referer: tabUrl, site: true };
                    if (x.audio) row.audio = x.audio;
                    if (x.kind === "hls") row.mime = "application/vnd.apple.mpegurl";
                    else if (x.kind === "dash") row.mime = "application/dash+xml";
                    else if (x.kind === "webm") row.mime = "video/webm";
                    else if (x.kind === "mp3") row.mime = "audio/mpeg";
                    else if (x.kind === "m4a") row.mime = "audio/mp4";
                    else if (x.kind === "opus") row.mime = "audio/ogg";
                    else if (x.kind === "aac") row.mime = "audio/aac";
                    else if (x.kind === "audio") row.mime = "application/octet-stream";
                    else if (x.kind === "subtitle") {
                        let subExt = "vtt";
                        try { subExt = (new URL(x.url).pathname.match(/\.([a-z0-9]+)$/i)?.[1] || subExt).toLowerCase(); } catch (e) { /* keep vtt */ }
                        row.mime = subExt === "srt" ? "application/x-subrip" : subExt === "vtt" ? "text/vtt" : "text/plain";
                        row.subtitle = true;
                        row.lang = x.lang || "";
                        row.filename = (x.lang ? "." + x.lang : "") + "." + subExt;
                    } else {
                        row.mime = "video/mp4";
                        row.height = x.height || 0;
                    }
                    rows.push(row);
                }
                if (rows.length) SITE_CACHE.set(tabUrl, { at: Date.now(), rows });
                cb(rows);
            }, 30e3);
        };
        const begin = (html) => {
            if (!probeSite || !tabId) return ask(html, null);
            siteProbe(tabId, frame, probeSite, (data) => {
                ask(html, data && !data.error && data.kind ? data : null);
            });
        };
        if (!PAGE_HTML_RE.test(host) || !tabId) return begin(null);
        try {
            chrome.tabs.sendMessage(tabId, { wdm: "page_html" }, { frameId: frame?.frameId || 0 }, (r) => {
                if (chrome.runtime.lastError) return begin(null);
                begin(r && r.html);
            });
        } catch (e) { begin(null); }
    });
}

// The candidate list a tab's UI should see, after the download-panel
// rules (types, minimum sizes).
function bestMediaList(tabId, tabUrl, cb, frame) {
    bestMediaListRaw(tabId, tabUrl, (list, protectedStream) => {
        getRules().then((r) => cb((list || []).filter((m) => panelAllows(m, r)), !!protectedStream));
    }, frame);
}
function bestMediaListRaw(tabId, tabUrl, cb, frame) {
    const scoped = (row) => ({ ...row, tabId, frameId: frame?.frameId, documentId: frame?.documentId, referer: tabUrl });
    const sniffed = () => mediaSorted(tabId, frame).map((row) => frame && /^https?:\/\//i.test(tabUrl)
        ? { ...row, referer: tabUrl } : row);
    const begin = (rules) => {
        const program = mediaProgramForHost(rules && rules.mediaRuleCatalog, hostOf(tabUrl));
        ruleMedia(tabId, tabUrl, frame, program, (ruleRows) => {
            const merged = (rows) => {
                const out = rows.slice();
                for (const row of ruleRows) {
                    if (!out.some((x) => x.url === row.url)) out.push(row);
                }
                return out;
            };
            if (!ytVideoId(tabUrl)) {
                return siteMedia(tabId, tabUrl, (rows) => {
                    const siteRows = merged(rows);
                    expandLadders(siteRows.map(scoped).concat(
                        sniffed().filter((m) => !siteRows.some((r) => r.url === m.url))), cb);
                }, frame);
            }
            ytFormats(tabUrl, tabId, frame, (yt) => {
                if (!yt?.length) {
                    const base = merged([]).map(scoped);
                    return expandLadders(base.concat(sniffed().filter((m) => !base.some((r) => r.url === m.url))), cb);
                }
                const ytRows = merged(yt);
                if (ytRows.some(isManifest)) return expandLadders(ytRows.map(scoped), cb);
                if (ytPlayback(ytRows) < 3) {
                    const manifests = sniffed().filter(isManifest);
                    if (manifests.length) return expandLadders(ytRows.map(scoped).concat(manifests), cb);
                }
                cb(ytRows.slice().sort((a, b) => mediaRank(b) - mediaRank(a)));
            });
        });
    };
    getRules().then(begin, () => begin(null));
}

// The toolbar spans the tab. A frame may already have navigated since
// a media response arrived, and Chrome's webRequest omits documentUrl.
async function tabMediaList(tab) {
    const listFor = (url, frame) => new Promise((resolve) => bestMediaList(tab.id, url, resolve, frame));
    let frames;
    try {
        frames = await chrome.scripting.executeScript({
            target: { tabId: tab.id, allFrames: true }, func: () => location.href,
        });
    } catch (e) { /* restricted pages can still have sniffed media */ }
    if (!frames?.length) return listFor(tab.url);
    const rules = await getRules().catch(() => null);
    const candidates = frames.filter((f) => f.frameId === 0 || ytVideoId(f.result)
        || mediaSorted(tab.id, f).length
        || !!mediaProgramForHost(rules && rules.mediaRuleCatalog, hostOf(f.result || "")));
    const lists = await Promise.all(candidates.map(async (f) => {
        const rows = await listFor(f.result, f);
        return rows.map((m) => ({ ...m, frameId: f.frameId, documentId: f.documentId }));
    }));
    const seen = new Set();
    return lists.flat().sort((a, b) => mediaRank(b) - mediaRank(a)).filter((row) => {
        const key = JSON.stringify([row.url, row.variant]);
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
    });
}
// A googlevideo URL needs its video id so the engine can re-mint
// windowed links mid-download — it lives in the page URL, not the
// stream URL.
function ytVidFor(url, referer) {
    return /googlevideo\.com/i.test(url) ? ytVideoId(referer || "") : undefined;
}
function grabPair(videoUrl, audioUrl, referer, filename, done) {
    pageCtx(videoUrl, (ctx) => {
        sendToApp({
            cmd: "add", url: videoUrl, audio: audioUrl,
            referer, filename, start: true,
            yt_vid: ytVidFor(videoUrl, referer),
            cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
            proxy: browserProxy || undefined,
        }, (r) => {
            lastHostOk = !!r; updateBadge(lastHostOk);
            if (done) done(!!(r && r.ok));
        });
    }, referer);
}

// ------------------------------------------------------------------ media sniff
chrome.webRequest.onHeadersReceived.addListener(
    (d) => {
        const mime = (d.responseHeaders || []).find((h) => h.name.toLowerCase() === "content-type");
        const mimeVal = mime ? mime.value : "";
        if (mimeVal.split(";")[0].trim().toLowerCase() === "application/vnd.yt-ump") {
            const source = d.statusCode === 200 && d.tabId >= 0 && sabrAddress(d.url);
            if (source) chrome.tabs.get(d.tabId, (tab) => {
                if (chrome.runtime.lastError || !tab) return;
                const key = sabrScope(d.tabId, d, d.documentUrl || tab.url);
                YT_SABR.delete(key);
                YT_SABR.set(key, { ...source, at: Date.now() });
                if (YT_SABR.size > 40) YT_SABR.delete(YT_SABR.keys().next().value);
            });
            return;
        }
        const fnameHdr = (d.responseHeaders || []).find((h) => h.name.toLowerCase() === "content-disposition");
        const fname = dispositionFilename(fnameHdr?.value);
        const isGV = ytMediaUrl(d.url) && /[?&]itag=\d/i.test(d.url);
        if (MEDIA_MIME.test(mimeVal) || legacyFlvManifest(d.url, mimeVal) || MEDIA_EXT.test(d.url) || isGV || isManifest({ mime: mimeVal })) {
            // The file's size: a ranged answer's total, else its length.
            const hv = (n) => ((d.responseHeaders || []).find((h) => h.name.toLowerCase() === n) || {}).value || "";
            const cr = /\/(\d+)\s*$/.exec(hv("content-range"));
            const size = cr ? +cr[1] : (d.statusCode === 200 ? +hv("content-length") || 0 : 0);
            chrome.tabs.get(d.tabId, (tab) => {
                if (chrome.runtime.lastError || !tab) return;
                noteMedia(d.tabId, {
                    url: d.url, referer: d.documentUrl || tab.url, filename: fname || fileNameFromUrl(d.url),
                    frameId: d.frameId, documentId: d.documentId,
                    mime: mimeVal, t: Date.now(), size: size || (gvParams(d.url) || {}).clen || 0,
                });
            });
        }
    },
    { urls: ["http://*/*", "https://*/*"] },
    ["responseHeaders"]
);

// ----------------------------------------------------------------- context menus
function buildMenus() {
    chrome.contextMenus.removeAll(() => {
        chrome.contextMenus.create({
            id: "wdm-link", title: i18n("menuLink", "Download with WDM"),
            contexts: ["link"],
        });
        chrome.contextMenus.create({
            id: "wdm-media", title: i18n("menuMedia", "Download with WDM"),
            contexts: ["image", "video", "audio"],
        });
        chrome.contextMenus.create({
            id: "wdm-video", title: i18n("menuVideo", "Download this video with WDM"),
            contexts: ["page"],
        });
        chrome.contextMenus.create({
            id: "wdm-page", title: i18n("menuLink", "Download with WDM"),
            contexts: ["frame"],
        });
        // chrome://downloads: hand a browser download over to WDM.
        if (!IS_FIREFOX) {
            chrome.contextMenus.create({
                id: "wdm-transfer", title: i18n("menuTransfer", "Transfer download to WDM"),
                contexts: ["link"], documentUrlPatterns: ["chrome://downloads/*", "edge://downloads/*"],
            }, () => void chrome.runtime.lastError);
        }
        // The toolbar button toggles the tab; its right-click menu keeps WDM's extras.
        chrome.contextMenus.create({
            id: "wdm-act-open", title: i18n("popOpen", "Open WDM"), contexts: ["action"],
        });
        chrome.contextMenus.create({
            id: "wdm-act-media", title: i18n("actMedia", "Media found on this page..."), contexts: ["action"],
        });
        chrome.contextMenus.create({
            id: "wdm-act-all", title: i18n("menuAll", "Download all links with WDM"), contexts: ["action"],
        });
        chrome.contextMenus.create({
            id: "wdm-all", title: i18n("menuAll", "Download all links with WDM"),
            contexts: ["page"],
        });
        chrome.contextMenus.create({
            id: "wdm-sel", title: i18n("menuSel", "Download selected links with WDM"),
            contexts: ["selection"],
        });
        // Recovery path for the pill's per-site hide:
        // the item only appears where the video button is actually hidden.
        chrome.contextMenus.create({
            id: "wdm-unhide", title: i18n("menuUnhide", "Show WDM video button on this site"),
            contexts: ["page", "video"],
            visible: false,
        });
        applyMenuVisibility();
    });
}
chrome.runtime.onInstalled.addListener((d) => {
    buildMenus();
    getRules();
    reinject();
    if (d && (d.reason === "install" || d.reason === "update")) {
        chrome.tabs.create({ url: "welcome.html?reason=" + d.reason });
    }
});
// Tabs open before the install/update get the content scripts now — no
// reload needed for the keys, link grabbing and the panel (the reference
// manager injects into existing tabs the same way).
function reinject() {
    if (!chrome.scripting || !chrome.scripting.executeScript) return;
    chrome.tabs.query({ url: ["http://*/*", "https://*/*"] }, (tabs) => {
        for (const t of tabs || []) {
            const target = { tabId: t.id, allFrames: true };
            const run = (o) => chrome.scripting.executeScript(Object.assign({ target }, o)).catch(() => {});
            run({ files: ["content.js"] });
            run({ files: ["inject.js"], world: "MAIN" });
            run({ files: ["video.js"] });
        }
    });
}
// WDM missing or not enabled for this browser: the welcome page explains
// once a session.
function welcomeIfMissing() {
    if (hostErr() !== "no_host") return;
    try {
        chrome.storage.session.get({ welcomedMissing: false }, (s) => {
            if (s && s.welcomedMissing) return;
            chrome.storage.session.set({ welcomedMissing: true });
            chrome.tabs.create({ url: "welcome.html?reason=missing" });
        });
    } catch (e) { /* no session storage */ }
}
chrome.runtime.onStartup.addListener(() => { buildMenus(); getRules(); });
buildMenus();
getRules();

// "Show video button" menu only where the pill is hidden for this host.
const HIDE_KEY = "video_pill_hide";
// One-time migration: the pill's X button used to write this list, so
// every stored entry is a stale session dismiss that hides the pill on
// the site forever. Persistent per-site hiding now belongs only to the
// popup's explicit checkbox — anything already there is a false positive.
chrome.storage.local.get({ pill_hide_v2: false }, (s) => {
    if (s.pill_hide_v2) return;
    chrome.storage.local.set({ [HIDE_KEY]: [], pill_hide_v2: true });
});
function refreshUnhideMenu(tabId) {
    chrome.tabs.get(tabId, (t) => {
        if (chrome.runtime.lastError || !t || !t.url) return;
        let host = "";
        try { host = new URL(t.url).hostname; } catch (e) {}
        chrome.storage.local.get({ [HIDE_KEY]: [] }, (s) => {
            const on = !!host && (s[HIDE_KEY] || []).includes(host);
            chrome.contextMenus.update("wdm-unhide", { visible: on });
        });
    });
}
chrome.tabs.onActivated.addListener((a) => refreshUnhideMenu(a.tabId));
chrome.storage.onChanged.addListener((chg, area) => {
    if (area === "local" && chg[HIDE_KEY]) {
        chrome.tabs.query({ active: true, currentWindow: true }, (ts) => {
            if (ts[0]) refreshUnhideMenu(ts[0].id);
        });
    }
});

// If a menu action fails to connect or finds nothing, the content
// script shows the alert in the top frame.
function pageAlert(tabId, key, fallback) {
    if (!tabId) return;
    try {
        chrome.tabs.sendMessage(tabId, { wdm: "alert", text: i18n(key, fallback) }, { frameId: 0 },
            () => void chrome.runtime.lastError);
    } catch (e) { /* tab gone */ }
}
function alertUnreachable(tabId) {
    pageAlert(tabId, "cannotContact",
        "WDM could not be reached. Make sure Web Download Manager is installed and running, then try again.");
}
// The tab a message is about: the one named, else the active tab.
function withTab(tabId, cb) {
    if (tabId != null) {
        chrome.tabs.get(+tabId, (t) => cb(chrome.runtime.lastError ? null : t));
        return;
    }
    chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => cb((tabs && tabs[0]) || null));
}

// Options → General → "Customize WDM menu items" (D334 Chrome/Edge, D335
// Firefox): which items appear.
const IS_FIREFOX = typeof navigator !== "undefined" && /Firefox\//.test(navigator.userAgent || "");
function applyMenuVisibility() {
    const m = rulesCache && rulesCache.menus;
    if (!m) return;
    const dl = IS_FIREFOX ? m.firefox_download_with : m.chrome_download_with;
    const all = IS_FIREFOX ? m.firefox_all_links : m.chrome_all_links;
    for (const [id, on] of [["wdm-link", dl], ["wdm-media", dl], ["wdm-page", dl], ["wdm-all", all]]) {
        try { chrome.contextMenus.update(id, { visible: on !== false }, () => void chrome.runtime.lastError); }
        catch (e) { /* menu not built yet */ }
    }
}

// A self-contained HLS rendition is itself the media playlist. Handing
// that playlist to the app avoids re-fetching a one-time or browser-TLS-only
// master; separate-audio, subtitle and conversion selections still need the
// master for their rendition relationships.
function directRenditionUrl(row) {
    const variant = row && row.variant;
    return row && row.selfContained && !row.subtitle && !row.audioRendition
        && /^https?:\/\//i.test(variant || "") && variant !== row.url ? variant : null;
}
function grab(url, referer, filename, done, variant, desc) {
    if (!url || !/^(https?|ftp):/i.test(url)) { if (done) done(false, true); return; }
    pageCtx(url, (ctx) => {
        sendToApp({
            cmd: "add", url, referer, filename, start: true,
            variant: variant || undefined,
            desc: desc ? String(desc).trim().slice(0, 500) || undefined : undefined,
            yt_vid: ytVidFor(url, referer),
            cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
            proxy: browserProxy || undefined,
        }, (r) => {
            lastHostOk = !!r; updateBadge(lastHostOk);
            if (done) done(!!(r && r.ok), !!r);
        });
    }, referer);
}
function grabSabr(tabId, frame, page, variant, title, reply = () => {}) {
    const row = ytSabrRows(page, tabId, frame).find((r) => r.variant === variant);
    if (!row) return reply({ ok: false, err: "Play the video in this tab to refresh its download address" });
    pageCtx(row.url, (ctx) => {
        sendToApp({ cmd: "add", url: row.url, referer: page, filename: rowFileName(row.filename, title),
            start: true, sabr: row.sabr, yt_vid: ytVideoId(page), proxy: browserProxy || undefined,
            cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
        }, (r) => reply(r || { ok: false, err: nativeErr || "app unreachable" }));
    }, page);
}

// Send a link list to the app's "Download all links" dialog.
function grabList(tab, urls, descriptions = {}) {
    pageCtx(tab.url, (ctx) => {
        sendToApp({
            cmd: "grab_list", urls, descriptions,
            referer: tab.url, page: tab.url,
            cookies: ctx.cookies, cookie_url: ctx.cookie_url, user_agent: ctx.user_agent,
        }, (r) => {
            lastHostOk = !!r; updateBadge(lastHostOk);
            if (!r) alertUnreachable(tab.id);
        });
    });
}
// Every frame answers a link query with its own message, so links in
// iframes count too (a direct reply would only keep the first frame's).
const linkReqs = new Map();    // req -> {urls:Set, t}
function collectFrames(tab, what, cb) {
    const req = "r" + Date.now() + Math.random();
    linkReqs.set(req, { tabId: tab.id, urls: new Set(), descriptions: Object.create(null), chars: 0 });
    chrome.tabs.sendMessage(tab.id, { wdm: what, req }, () => void chrome.runtime.lastError);
    setTimeout(() => {
        const r = linkReqs.get(req);
        linkReqs.delete(req);
        cb(r ? [...r.urls] : [], r?.descriptions || {});
    }, 600);
}
const onMenuDone = (tabId) => (ok, reachable) => { if (!reachable) alertUnreachable(tabId); };
chrome.contextMenus.onClicked.addListener((info, tab) => {
    const page = tab && tab.url;
    const tid = tab && tab.id;
    switch (info.menuItemId) {
        case "wdm-link": {
            // Ask the frame for the link's
            // `download` name and its text (the description).
            const go = (r) => grab(info.linkUrl, info.frameUrl || page, (r && r.name) || undefined,
                onMenuDone(tid), undefined, r && r.text);
            if (tid == null) { go(null); break; }
            try {
                chrome.tabs.sendMessage(tid, { wdm: "link_info", url: info.linkUrl },
                    { frameId: info.frameId || 0 }, (r) => { void chrome.runtime.lastError; go(r); });
            } catch (e) { go(null); }
            break;
        }
        case "wdm-page":
            grab(info.frameUrl || page, page, undefined, onMenuDone(tid));
            break;
        case "wdm-transfer": {
            // The browser's copy goes (unfinished ones are cancelled and
            // erased); WDM downloads the address with its referrer.
            const url = info.linkUrl;
            if (!url) break;
            chrome.downloads.search({ url }, (items) => {
                const it = (items || [])[0];
                for (const d of items || []) {
                    if (d.state === "in_progress") chrome.downloads.cancel(d.id, () => void chrome.runtime.lastError);
                    if (d.state !== "complete") chrome.downloads.erase({ id: d.id });
                }
                grab((it && it.finalUrl) || url, (it && it.referrer) || undefined,
                    it && it.filename ? it.filename.split(/[\\/]/).pop() : undefined);
            });
            break;
        }
        case "wdm-act-open":
            sendToApp({ cmd: "show" });
            break;
        case "wdm-act-media":
            if (tab) {
                chrome.windows.create({
                    url: "popup.html?tab=" + tab.id, type: "popup", width: 400, height: 540,
                });
            }
            break;
        case "wdm-act-all":
        case "wdm-media":
            grab(info.srcUrl, page, undefined, onMenuDone(tid));
            break;
        case "wdm-sel": {
            // Every link, image and URL inside
            // the selection, in any frame, goes to the links dialog (one
            // link goes straight in).
            if (!tab) break;
            collectFrames(tab, "collect_selection", (urls, descriptions) => {
                if (!urls.length && info.linkUrl) urls = [info.linkUrl];
                if (!urls.length) {
                    pageAlert(tid, "cannotFindLinks", "WDM could not find any links in the selection.");
                } else if (urls.length === 1) {
                    grab(urls[0], page, undefined, onMenuDone(tid));
                } else {
                    grabList(tab, urls, descriptions);
                }
            });
            break;
        }
        case "wdm-video": {
            const player = info.frameUrl || page;
            const pick = (frame) => bestMediaList(tid, player, (list) => {
                const src = /^https?:/i.test(info.srcUrl || "") ? info.srcUrl : null;
                const row = src ? list.find((m) => m.url === src) : list[0];
                const cand = src || row?.url;
                if (!cand || knownProtected(tid, frame, player, cand)
                    || knownProtected(tid, frame, player, row?.variant)) return;
                const title = pageTitle(tab);
                if (row?.variant?.startsWith("wdm:sabr:")) {
                    grabSabr(tid, frame, player, row.variant, title);
                    return;
                }
                if (row?.audio) {
                    grabPair(cand, row.audio, player, pairFileName(title, cand, row.audio));
                    return;
                }
                if (row?.variant) {
                    const direct = directRenditionUrl(row);
                    const address = direct || cand;
                    grab(address, player, downloadRowName(address, row.filename, title), undefined,
                        direct ? undefined : row.variant);
                    return;
                }
                if (streamKind(cand) === "video") {
                    const vg = gvParams(cand) || {};
                    const aud = findAudioIn(list, !/webm/i.test(vg.mime || ""));
                    if (aud) {
                        grabPair(cand, aud.url, player, pairFileName(title, cand, aud.url));
                        return;
                    }
                }
                grab(cand, player, mediaFileName(cand, title));
            }, frame);
            if (tid == null || info.documentId || !chrome.scripting?.executeScript) {
                pick(info);
                break;
            }
            chrome.scripting.executeScript({
                target: { tabId: tid, frameIds: [info.frameId ?? 0] }, func: () => location.href,
            }).then(([current]) => {
                if (!current?.result || pageKey(current.result) === pageKey(player)) {
                    pick({ ...info, documentId: current?.documentId });
                }
            }, () => pick(info));
            break;
        }
        case "wdm-unhide": {
            if (!tab || !tab.url) break;
            let host = "";
            try { host = new URL(tab.url).hostname; } catch (e) {}
            if (!host) break;
            chrome.storage.local.get({ [HIDE_KEY]: [] }, (s) => {
                const l = (s[HIDE_KEY] || []).filter((h) => h !== host);
                chrome.storage.local.set({ [HIDE_KEY]: l });
            });
            break;
        }
        case "wdm-all":
            if (!tab || !/^(https?|ftp):/i.test(tab.url || "")) break;
            // grab_list opens WDM's checked-list dialog (the reference
            // manager's "Download all links") — the user picks what to add.
            collectFrames(tab, "collect_links", (urls, descriptions) => {
                if (!urls.length) {
                    pageAlert(tid, "cannotFindLinks", "WDM could not find any links on this page.");
                } else {
                    grabList(tab, urls, descriptions);
                }
            });
            break;
    }
});

// ------------------------------------------------------- content/popup wiring
chrome.runtime.onMessage.addListener((msg, sender) => {
    // Per-frame answers to collectFrames().
    if (msg && msg.wdm === "links_part" && linkReqs.has(msg.req) && Array.isArray(msg.urls)) {
        const r = linkReqs.get(msg.req);
        if (r.tabId !== sender.tab?.id) return;
        for (const u of msg.urls.slice(0, 5000)) {
            if (typeof u !== "string" || r.urls.size >= 5000) continue;
            r.urls.add(u);
            const label = msg.descriptions?.[u];
            if (r.chars < 64000 && !r.descriptions[u] && typeof label === "string") {
                r.descriptions[u] = label.slice(0, 512);
                r.chars += r.descriptions[u].length + u.length;
            }
        }
    }
});
chrome.runtime.onMessage.addListener((msg, sender, reply) => {
    if (!msg || !msg.wdm) return;
    switch (msg.wdm) {
        case "media_list":
            withTab(msg.tabId, (t) => {
                if (!t) return reply({ list: [], tabId: null });
                tabMediaList(t).then((list) => reply({ list, tabId: t.id }));
            });
            return true;
        // The page's download panel asks whether to show itself: media
        // seen in this tab (or a site WDM reads itself), not an excepted
        // site, integration on for the tab.
        case "panel_state": {
            const t = sender.tab;
            if (!t || isMeetPanel(sender)) { reply({ show: false }); return; }
            const playerFrame = notePlayerSources(sender, msg.sources);
            getRules().then((r) => {
                const p = (r && r.panel) || {};
                const page = panelPage(sender);
                const host = hostOf(page || "");
                const off = disabledTabs.has(t.id);
                const excluded = hostListed(host, p.exceptions) || hostListed(hostOf(t.url || ""), p.exceptions);
                const list = mediaSorted(t.id, playerFrame).filter((m) => panelAllows(m, r));
                const reads = !!ytVideoId(page) || SITE_RE.test(host) || PINTEREST_RE.test(host)
                    || !!mediaProgramForHost(r && r.mediaRuleCatalog, host);
                if (off || excluded) { reply({ show: false }); return; }
                expandLadders(list, (rows, blocked) => {
                    const allowed = rows.filter((m) => panelAllows(m, r));
                    const count = allowed.length;
                    const prot = blocked && !count && !!p.show_protected;
                    reply({ show: count > 0 || (reads && !blocked) || prot,
                        mini: !!p.mini, count, protected: prot,
                        subtitlesOnly: count > 0 && allowed.every((m) => m.subtitle) });
                });
            });
            return true;
        }
        // The selected-links panel: allowed for this page?
        case "sel_panel_ok": {
            const t = sender.tab;
            if (!t || disabledTabs.has(t.id)) { reply({ ok: false }); return; }
            getRules().then((r) => {
                const p = (r && r.panel) || {};
                const host = hostOf(t.url || "");
                const ok = p.sel_mode === 1 ? false
                    : p.sel_mode === 2 ? hostListed(host, p.sel_sites) : true;
                reply({ ok, mini: !!p.sel_mini });
            });
            return true;
        }
        case "download_selection": {
            const t = sender.tab;
            if (!t) return;
            collectFrames(t, "collect_selection", (urls, descriptions) => {
                if (urls.length === 1) grab(urls[0], t.url);
                else if (urls.length) grabList(t, urls, descriptions);
            });
            return;
        }
        case "key_state":
            if (msg.keys) keysHeld = msg.keys;
            return;
        case "key_click":
            if (msg.url) {
                keyClicks.set(msg.url, { keys: msg.keys || {}, t: Date.now(), tab: sender.tab && sender.tab.id });
                if (keyClicks.size > 200) keyClicks.delete(keyClicks.keys().next().value);
            }
            return;
        case "download_media": {
            // A video-only adaptive row needs its audio partner and the
            // page title — same pairing the pill does (video_dl), or the
            // download lands as a bare mute "videoplayback" file.
            withTab(msg.tabId, (t) => {
                const page = msg.referer || (t && t.url);
                const title = pageTitle(t) || "video";
                if (knownProtected(t?.id, msg, page, msg.url) || knownProtected(t?.id, msg, page, msg.variant)) {
                    reply({ ok: false, err: "Protected content" });
                    return;
                }
                // A stream row is named after the page, never after its
                // playlist ("master.m3u8" → master.mp4).
                if (msg.audio && /^https?:/i.test(msg.url || "")) {
                    grabPair(msg.url, msg.audio, page, pairFileName(title, msg.url, msg.audio),
                        (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
                    return;
                }
                if (typeof msg.variant === "string" && msg.variant.startsWith("wdm:sabr:")) {
                    grabSabr(t?.id, msg, page, msg.variant, title, reply);
                    return;
                }
                if (msg.variant) {
                    const direct = directRenditionUrl(msg);
                    const address = direct || msg.url;
                    grab(address, page, downloadRowName(address, msg.filename, title),
                        (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }),
                        direct ? undefined : msg.variant);
                    return;
                }
                const finish = (list) => {
                    // Any video-only row pairs with its audio partner —
                    // isom mux for mp4 pairs, Matroska mux when either
                    // side is WebM (the name follows the container).
                    if (streamKind(msg.url) === "video") {
                        const vg = gvParams(msg.url) || {};
                        const aud = findAudioIn(list, !/webm/i.test(vg.mime || ""));
                        if (aud) {
                            grabPair(msg.url, aud.url, page, pairFileName(title, msg.url, aud.url),
                                (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
                            return;
                        }
                    }
                    grab(msg.url, page, downloadRowName(msg.url, msg.filename, title),
                        (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
                };
                if (t && streamKind(msg.url) === "video") bestMediaList(t.id, page, finish,
                    { frameId: msg.frameId ?? 0, documentId: msg.documentId });
                else finish(null);
            });
            return true;
        }
        case "download_all_links":
            // Same as the context menu: every frame's links.
            withTab(msg.tabId, (t) => {
                if (!t) return reply({ ok: false });
                collectFrames(t, "collect_links", (urls, descriptions) => {
                    if (!urls.length) return reply({ ok: false });
                    grabList(t, urls, descriptions);
                    reply({ ok: true, count: urls.length });
                });
            });
            return true;
        case "ping":
            alive((ok) => { lastHostOk = ok; updateBadge(ok); reply({ ok, ver: rulesCache && rulesCache.ver, err: ok ? "" : hostErr(), err_detail: ok ? "" : nativeErr }); });
            return true;
        case "show_app":
            sendToApp({ cmd: "show" });
            reply({ ok: true });
            return true;
        case "alt_dl":
            if (msg.url) altBypass.set(msg.url, Date.now());
            reply({ ok: true });
            return true;
        case "sniffed":
            // inject.js → content.js relay: media pulled through
            // fetch/XHR/MSE. Referer is the requesting page. blob:/MSE
            // object URLs are session-bound — the app could never fetch
            // them, so they never reach the list (B19).
            if (msg.kind === "yt_player") {
                // The page's own player response — kept for the quality
                // list, not a media row itself.
                const vid = msg.videoId && String(msg.videoId);
                const page = panelPage(sender);
                if (sender.tab && vid && /^[\w-]{11}$/.test(vid) && ytVideoId(page) === vid
                    && msg.data && typeof msg.data === "object") {
                    const key = manifestKey({ tabId: sender.tab.id, frameId: sender.frameId,
                        documentId: sender.documentId, referer: page, url: vid });
                    YT_PAGE.set(key, { at: Date.now(), data: msg.data });
                    if (YT_PAGE.size > 20) YT_PAGE.delete(YT_PAGE.keys().next().value);
                }
                reply({ ok: true });
                return true;
            }
            if (msg.kind === "manifest" && typeof msg.body === "string" && msg.url) {
                const key = manifestKey({ tabId: sender.tab?.id, frameId: sender.frameId,
                    documentId: sender.documentId, referer: panelPage(sender), url: msg.url });
                const body = msg.body.slice(0, 4 << 20);
                const previous = PAGE_MANIFESTS.get(key);
                if (previous?.body !== body) {
                    LADDER.delete(key);
                    const segments = playlistSegments(body, msg.url);
                    PAGE_MANIFESTS.set(key, { body, at: Date.now(), segments });
                    const rows = media.get(sender.tab?.id);
                    if (segments?.size && rows) {
                        const keep = rows.filter(row => !inMediaFrame(row, sender) || !segments.has(row.url));
                        if (keep.length !== rows.length) setMedia(sender.tab.id, keep);
                    }
                } else previous.at = Date.now();
                if (PAGE_MANIFESTS.size > 32) PAGE_MANIFESTS.delete(PAGE_MANIFESTS.keys().next().value);
            }
            if (sender.tab && msg.url && /^https?:/i.test(msg.url)) {
                noteMedia(sender.tab.id, {
                    url: msg.url,
                    referer: panelPage(sender),
                    frameId: sender.frameId, documentId: sender.documentId,
                    filename: fileNameFromUrl(msg.url),
                    mime: msg.mime || "",
                    label: typeof msg.label === "string" && msg.label.length <= 120 ? msg.label : undefined,
                    metadataOnly: msg.metadata === true,
                    t: Date.now(),
                });
            }
            reply({ ok: true });
            return true;
        case "media_list_for": {
            if (isMeetPanel(sender)) { reply({ list: [] }); return; }
            const playerFrame = notePlayerSources(sender, msg.sources);
            // video.js pill panel asks for this tab's candidates — probe
            // in the sender's frame so embedded players stay same-origin.
            bestMediaList(sender.tab && sender.tab.id, panelPage(sender), (list, protectedStream) => {
                reply({ list, protected: protectedStream });
            }, playerFrame);
            return true;
        }
        case "video_dl": {
            if (isMeetPanel(sender)) { reply({ ok: false }); return; }
            // A blob player needs its frame's captured stream URL.
            const title = pageTitle(sender.tab);
            const page = panelPage(sender) || msg.page;
            if (knownProtected(sender.tab?.id, sender, page, msg.src) || knownProtected(sender.tab?.id, sender, page, msg.variant)) {
                reply({ ok: false, err: "Protected content" });
                return true;
            }
            if (msg.audio && /^https?:/i.test(msg.src || "")) {
                grabPair(msg.src, msg.audio, page, pairFileName(title, msg.src, msg.audio),
                    (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
                return true;
            }
            if (typeof msg.variant === "string" && msg.variant.startsWith("wdm:sabr:")) {
                grabSabr(sender.tab?.id, sender, page, msg.variant, title, reply);
                return true;
            }
            if (msg.variant && msg.src) {
                const direct = directRenditionUrl(msg);
                const address = direct || msg.src;
                grab(address, page, downloadRowName(address, msg.filename, title),
                    (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }),
                    direct ? undefined : msg.variant);
                return true;
            }
            bestMediaList(sender.tab && sender.tab.id, page, (list) => {
                const src = (msg.src && /^(https?|ftp):/i.test(msg.src)) ? msg.src
                    : (list[0] || {}).url;
                if (knownProtected(sender.tab?.id, sender, page, src)) {
                    reply({ ok: false, err: "Protected content" });
                    return;
                }
                // YouTube-class adaptive: a video-only URL with an
                // audio partner → paired merge. isom for both-mp4,
                // Matroska for any pair with a WebM side.
                if (streamKind(src) === "video") {
                    const vg = gvParams(src) || {};
                    const aud = findAudioIn(list, !/webm/i.test(vg.mime || ""));
                    if (aud) {
                        grabPair(src, aud.url, page, pairFileName(title, src, aud.url),
                            (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
                        return;
                    }
                }
                grab(src, page, downloadRowName(src, msg.filename, title),
                    (ok) => reply(ok ? { ok: true } : { ok: false, err: nativeErr || "app unreachable" }));
            }, sender);
            return true;
        }
    }
});
// The persistent host connection, opened as the worker starts.
openPort();
