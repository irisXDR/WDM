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

// WDM Integration Module MAIN-world sniffer.
// Runs in the page's own JS realm (MV3 "world": "MAIN") and wraps
// fetch/XHR/MediaSource so media pulled through blob pipelines (MSE players,
// HLS.js, dash.js) still surfaces to WDM; isolated-world content scripts
// can't see these requests. Reports upward through window.postMessage and
// content.js relays to the background worker. No chrome.* APIs exist here.

(() => {
    if (window.__wdmSniff) return;
    window.__wdmSniff = true;

    const MEDIA = /\.(m3u8|mpd|f4m|mp4|m4v|webm|mov|mkv|flv|avi|wmv|mp3|m4a|aac|ogg|opus|wav|flac|ts|m4s|m2ts)(\?|#|$)/i;
    const HINT = /videoplayback|manifest|\.googlevideo\.|playlist|chunklist|media-[^/]*\.(ts|m4s|mp4)/i;
    // googlevideo noise (initplayback, generate_204, ad beacons, SABR
    // fragments) carries no itag; only full-file stream URLs do.
    // rn/alr/sq/rbuf/sabr and bounded range=N-M are continuation/fragment
    // requests: a replayed continuation 403s, a bounded range is a stub.
    const GV = /(^|\.)googlevideo\.com/i;
    const GV_PLAY = /[?&]itag=\d/i;
    const GV_FRAG = /[?&](rn|alr|sq|rbuf|sabr)=|range=(?!0-?(?=&|$))/i;
    const seen = new Set();
    const MAX = 400;
    // Per-load token stamped on every __wdm message. The content script
    // pins the first one it sees, so a forged row must race the real
    // injector or observe a legit message first. This raises the bar only:
    // a page CAN read postMessage, so it is no proof against a forger.
    const TOK = (crypto.randomUUID ? crypto.randomUUID() : String(Math.random()));
    // Messages go to this window only. A sandboxed frame's origin is
    // "null", which postMessage refuses as a target, so there "*" is the
    // only way to reach our own content script.
    const TARGET = location.origin && location.origin !== "null" ? location.origin : "*";

    function report(url, kind, mime) {
        try {
            if (!url || typeof url !== "string") return;
            if (!/^https?:/i.test(url)) return;
            const key = url.split("#")[0];
            if (seen.has(key)) return;
            if (!MEDIA.test(key) && !HINT.test(key)) return;
            if (GV.test(key) && (!GV_PLAY.test(key) || GV_FRAG.test(key))) return;
            // c=WEB links are session-bound but still worth reporting: the
            // app replays them with this page's cookies, referer and UA. A dead
            // link mints a fresh URL via yt_remint.
            seen.add(key);
            if (seen.size > MAX) seen.delete(seen.values().next().value);
            window.postMessage({
                __wdm: true,
                tok: TOK,
                kind: kind || "media",
                url: key,
                mime: mime || "",
                page: location.href,
            }, TARGET);
        } catch (e) { /* never break the page */ }
    }

    // The page's manifests and player data, as its player received them:
    // WDM reads the quality list from these instead of asking the server
    // again. A media playlist also identifies its component segments.
    const MANIFEST_URL = /\.(m3u8|mpd)(\?|#|$)|manifest|playlist/i;
    const MANIFEST_MIME = /mpegurl|dash\+xml/i;
    const MAX_BODY = 2 * 1024 * 1024;
    const sentBody = new Map();
    function reportManifest(url, text) {
        try {
            if (typeof text !== "string" || !/^https?:/i.test(url || "")) return;
            const key = url.split("#")[0];
            if (text.length > MAX_BODY || sentBody.get(key) === text) return;
            const head = text.slice(0, 4096).trimStart();
            const hls = head.startsWith("#EXTM3U") && /^#(?:EXTINF:|EXT-X-STREAM-INF:|EXT-X-MEDIA:)/m.test(text);
            const mpd = /<MPD[\s>]/.test(head);
            if (!hls && !mpd) return;
            sentBody.set(key, text);
            if (sentBody.size > 4) sentBody.delete(sentBody.keys().next().value);
            window.postMessage({
                __wdm: true, tok: TOK, kind: "manifest",
                url: key, body: text.slice(0, MAX_BODY),
                mime: mpd ? "application/dash+xml" : "application/vnd.apple.mpegurl",
                page: location.href,
            }, TARGET);
        } catch (e) { /* never break the page */ }
    }
    // A YouTube player response, trimmed to what the quality list uses.
    function reportYtPlayer(d) {
        try {
            const vid = d && d.videoDetails && d.videoDetails.videoId;
            if (!vid || !(d.streamingData || d.captions)) return;
            window.postMessage({
                __wdm: true, tok: TOK, kind: "yt_player",
                url: "https://www.youtube.com/watch?v=" + vid, videoId: vid,
                data: {
                    videoDetails: {
                        videoId: vid, isLive: !!d.videoDetails.isLive,
                        title: d.videoDetails.title || "",
                    },
                    streamingData: d.streamingData || null,
                    captions: d.captions || null,
                    sabrConfig: d.playabilityStatus?.status === "OK"
                        ? d.playerConfig?.mediaCommonConfig?.mediaUstreamerRequestConfig?.videoPlaybackUstreamerConfig
                        : undefined,
                },
                page: location.href,
            }, TARGET);
        } catch (e) { /* never break the page */ }
    }
    const YT_PLAYER = /^https:\/\/(www\.|m\.)?youtube\.com\/youtubei\/v1\/player\b/i;
    // Players often ask with a relative address.
    function absUrl(u) {
        try { return new URL(u, location.href).href; } catch (e) { return u; }
    }
    async function readManifest(response) {
        const reader = response.clone().body?.getReader();
        if (!reader) return;
        const decoder = new TextDecoder();
        let bytes = 0, text = "";
        try {
            while (true) {
                const { done, value } = await reader.read();
                if (done) return text + decoder.decode();
                bytes += value.length;
                if (bytes > MAX_BODY) { reader.cancel().catch(() => {}); return; }
                text += decoder.decode(value, { stream: true });
            }
        } finally { reader.releaseLock(); }
    }
    function peekResponse(u, r) {
        try {
            if (!r || !r.ok || typeof u !== "string") return;
            if (YT_PLAYER.test(u)) {
                r.clone().json().then(reportYtPlayer, () => {});
            } else if (MANIFEST_MIME.test(r.headers.get("content-type")) || MANIFEST_URL.test(r.url || u)) {
                const len = +(r.headers.get("content-length") || 0);
                if (len > MAX_BODY) return;
                readManifest(r).then((t) => reportManifest(r.url || u, t), () => {});
            }
        } catch (e) { /* never break the page */ }
    }

    // fetch(): most modern players pull segments this way.
    const of = window.fetch;
    if (of) {
        window.fetch = function (input, init) {
            let u;
            try {
                u = typeof input === "string" ? input : (input && (input.url || input.href));
                if (u && typeof u !== "string") u = String(u);
                if (u) u = absUrl(u);
                report(u, "fetch");
            } catch (e) { /* pass through */ }
            const p = of.apply(this, arguments);
            try {
                if (u && p && p.then) {
                    p.then((r) => peekResponse(u, r), () => {});
                }
            } catch (e) { /* pass through */ }
            return p;
        };
    }

    // XHR: the hls.js/dash.js legacy path.
    const XP = window.XMLHttpRequest && window.XMLHttpRequest.prototype;
    const oo = XP && XP.open;
    if (oo) {
        const xhrUrl = new WeakMap();
        XP.open = function (method, url) {
            try {
                const u = absUrl(typeof url === "string" ? url : String(url));
                report(u, "xhr");
                xhrUrl.set(this, u);
            } catch (e) { /* pass through */ }
            return oo.apply(this, arguments);
        };
        const os = XP.send;
        XP.send = function () {
            try {
                if (xhrUrl.has(this)) {
                    const x = this;
                    x.addEventListener("load", () => {
                        try {
                            if (x.status < 200 || x.status >= 300) return;
                            const u = x.responseURL || xhrUrl.get(x);
                            if (YT_PLAYER.test(u)) {
                                if (x.responseType === "json") reportYtPlayer(x.response);
                                else if (!x.responseType || x.responseType === "text") reportYtPlayer(JSON.parse(x.responseText));
                            } else if (MANIFEST_URL.test(u) || MANIFEST_MIME.test(x.getResponseHeader("content-type"))) {
                                if (!x.responseType || x.responseType === "text") reportManifest(u, x.responseText);
                                else if (x.responseType === "arraybuffer" && x.response?.byteLength <= MAX_BODY) {
                                    reportManifest(u, new TextDecoder().decode(x.response));
                                }
                            }
                        } catch (e) { /* not ours to read */ }
                    }, { once: true });
                }
            } catch (e) { /* pass through */ }
            return os.apply(this, arguments);
        };
    }

    // The player response a watch page starts with (later videos arrive
    // through youtubei/v1/player, seen above).
    if (/(^|\.)youtube\.com$/i.test(location.hostname)) {
        const initial = () => {
            try { if (window.ytInitialPlayerResponse) reportYtPlayer(window.ytInitialPlayerResponse); }
            catch (e) { /* not a watch page */ }
        };
        document.addEventListener("DOMContentLoaded", initial, { once: true });
        window.addEventListener("yt-navigate-finish", initial);
    }

    // youtubei probe: the background worker's fetch is cross-origin (YouTube
    // 403s chrome-extension origins), while the page's own fetch is
    // same-origin with session cookies, so gated replies still arrive.
    // content.js relays the request down and the reply back up.
    async function ytPost(body) {
        const r = await fetch(
            "https://www.youtube.com/youtubei/v1/player?prettyPrint=false",
            {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(body),
            }
        );
        return r.json();
    }
    // Session-authenticated request, identical to the page player's:
    // ytcfg's innertube context and key, the SAPISIDHASH Authorization header
    // from the SAPISID cookie, and the visitor id. Bare clients get
    // LOGIN_REQUIRED on age-gated videos; this answers session-authorized
    // formats.
    async function ytAuthedPost(body, key, vis) {
        const sapi = (document.cookie.match(/SAPISID=([^;]+)/) || [])[1];
        if (!key || !sapi) return null;
        const t = Math.floor(Date.now() / 1000);
        const buf = await crypto.subtle.digest(
            "SHA-1",
            new TextEncoder().encode(t + " " + sapi + " " + location.origin)
        );
        const hash = [...new Uint8Array(buf)]
            .map((b) => b.toString(16).padStart(2, "0"))
            .join("");
        const r = await fetch(
            "https://www.youtube.com/youtubei/v1/player?key=" + key +
                "&prettyPrint=false",
            {
                method: "POST",
                headers: {
                    "Content-Type": "application/json",
                    Authorization: "SAPISIDHASH " + t + "_" + hash,
                    "X-Goog-Visitor-Id": vis || "",
                },
                body: JSON.stringify(body),
            }
        );
        return r.json();
    }
    function ytOk(d) {
        const sd = d && d.streamingData;
        const fmts = sd
            ? (sd.formats || []).concat(sd.adaptiveFormats || [])
            : [];
        return fmts.some((f) => f.url) ? d : null;
    }
    // Rumble's watch page is often visible to the browser while the same
    // embed metadata endpoint refuses the native downloader's TLS/client.
    // Ask the endpoint from the page realm instead and return only the
    // public video metadata object.
    function rumbleEmbedId() {
        const parts = location.pathname.split("/").filter(Boolean);
        if (parts[0] === "embed" && parts[1]) {
            const id = parts[1].split(".").pop();
            if (/^[a-z0-9]+$/i.test(id)) return id;
        }
        try {
            const html = document.documentElement.outerHTML.split("\\/").join("/");
            const embed = html.match(/rumble\.com\/embed\/([a-z0-9.]+)/i);
            if (embed) return embed[1].split(".").pop();
            const direct = html.match(/"video"\s*:\s*"([a-z0-9]+)"/i);
            if (direct) return direct[1];
        } catch (e) { /* no document data */ }
        return null;
    }
    function htmlJsonString(html, key) {
        const needle = '"' + key + '":"';
        const at = html.indexOf(needle);
        if (at < 0) return null;
        const start = at + needle.length;
        const end = html.indexOf('"', start);
        return end > start ? html.slice(start, end) : null;
    }
    function instagramLsdToken(html) {
        const direct = htmlJsonString(html, "lsd");
        if (direct) return direct;
        // Current Instagram shells expose it in the boot data as
        // ["LSD",[],{"token":"…"},…] (the same shape yt-dlp searches).
        // Quotes can be backslash-escaped when that payload is nested in a
        // JavaScript string.
        const boot = html.match(/(?:\\)?["']LSD(?:\\)?["']\s*,\s*\[\]\s*,\s*\{(?:\\)?["']token(?:\\)?["']\s*:\s*(?:\\)?["']([^"'\\]+)/);
        return boot && boot[1] || null;
    }
    function instagramShortcode() {
        const parts = location.pathname.split("/").filter(Boolean);
        if (!["p", "reel", "reels", "tv"].includes(parts[0]) || !parts[1]) return null;
        return parts[1];
    }
    function instagramMediaId(shortcode) {
        const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        const code = shortcode.length > 28 ? shortcode.slice(0, -28) : shortcode;
        let id = 0n;
        for (const c of code) {
            const n = chars.indexOf(c);
            if (n < 0) return null;
            id = id * 64n + BigInt(n);
        }
        return id.toString();
    }
    function instagramTrimMedia(media) {
        if (!media || typeof media !== "object") return null;
        const out = {
            video_versions: media.video_versions,
            video_url: media.video_url,
            video_dash_manifest: media.video_dash_manifest,
        };
        if (Array.isArray(media.carousel_media)) {
            out.carousel_media = media.carousel_media.map(instagramTrimMedia).filter(Boolean);
        }
        return out;
    }
    async function probeInstagram() {
        const shortcode = instagramShortcode();
        const mediaId = shortcode && instagramMediaId(shortcode);
        if (!shortcode || !mediaId) return { error: "no Instagram media id" };
        const html = document.documentElement.outerHTML;
        const lsd = instagramLsdToken(html);
        const csrf = (document.cookie.match(/csrftoken=([^;]+)/) || [])[1];
        if (!lsd) return { error: "no Instagram LSD token" };
        const body = new URLSearchParams({
            lsd,
            fb_api_caller_class: "RelayModern",
            fb_api_req_friendly_name: "PolarisLoggedOutDesktopWWWPostRootContentQuery",
            server_timestamps: "true",
            variables: JSON.stringify({ media_id: mediaId }),
            doc_id: "27130156389949648",
        });
        const r = await fetch("https://www.instagram.com/api/graphql", {
            method: "POST",
            credentials: "include",
            headers: {
                "X-FB-Friendly-Name": "PolarisLoggedOutDesktopWWWPostRootContentQuery",
                "X-CSRFToken": csrf || "",
                "X-FB-LSD": lsd,
                "X-Requested-With": "XMLHttpRequest",
            },
            body,
        });
        const text = await r.text();
        if (!r.ok) return { error: "HTTP " + r.status };
        let media = null;
        try { media = JSON.parse(text)?.data?.xig_polaris_media; } catch (e) { /* handled below */ }
        const product = media && (media.if_not_gated_logged_out || media);
        const data = instagramTrimMedia(product);
        if (!data) return { error: "Instagram returned no media" };
        return { kind: "instagram_media", id: shortcode, data };
    }

    function bilibiliPageInfo() {
        const state = window.__INITIAL_STATE__ && typeof window.__INITIAL_STATE__ === "object"
            ? window.__INITIAL_STATE__ : null;
        const video = state && (state.videoData || state.videoInfo);
        let bvid = video && video.bvid || state && state.bvid || "";
        let aid = video && video.aid || state && state.aid || 0;
        const bv = location.pathname.match(/\/(BV[a-z0-9]+)/i);
        const av = location.pathname.match(/\/av(\d+)/i);
        if (!bvid && bv) bvid = bv[1];
        if (!aid && av) aid = Number(av[1]);
        const query = new URLSearchParams(location.search);
        const part = Math.max(1, Number(query.get("p") || state && state.p || 1) || 1);
        let cid = video && video.pages && video.pages[part - 1] && video.pages[part - 1].cid
            || video && video.cid || state && state.cid || 0;
        if (!cid) {
            const html = document.documentElement.outerHTML;
            const media = html.match(/upgcxcode\/\d+\/\d+\/(\d{4,})\//);
            if (media) cid = Number(media[1]);
        }
        return { bvid, aid, cid };
    }
    async function probeBilibili() {
        const info = bilibiliPageInfo();
        if (!info.cid || (!info.bvid && !info.aid)) return { error: "no Bilibili video id" };
        let loggedIn = false;
        try {
            const nav = await fetch("https://api.bilibili.com/x/web-interface/nav", { credentials: "include" });
            const answer = await nav.json();
            loggedIn = answer && answer.data && answer.data.isLogin === true;
        } catch (e) { /* anonymous preview parameters are the safe fallback */ }
        const params = new URLSearchParams({
            cid: String(info.cid),
            fnval: "4048",
        });
        if (!loggedIn) params.set("try_look", "1");
        if (info.bvid) params.set("bvid", info.bvid);
        else params.set("aid", String(info.aid));
        const r = await fetch("https://api.bilibili.com/x/player/playurl?" + params, { credentials: "include" });
        const text = await r.text();
        if (!r.ok) return { error: "HTTP " + r.status };
        let answer = null;
        try { answer = JSON.parse(text); } catch (e) { /* handled below */ }
        if (!answer || answer.code !== 0 || !answer.data) {
            return { error: "Bilibili playurl code " + (answer && answer.code) };
        }
        return { kind: "bilibili_playinfo", id: info.bvid || String(info.aid), data: answer.data };
    }

    function dailymotionVideoId() {
        const parts = location.pathname.split("/").filter(Boolean);
        for (let i = 0; i < parts.length; i++) {
            if ((parts[i] === "video" || parts[i] === "embed") && /^x[a-z0-9]+$/i.test(parts[i + 1] || "")) {
                return parts[i + 1];
            }
            if (/^x[a-z0-9]+$/i.test(parts[i])) return parts[i];
        }
        return new URLSearchParams(location.search).get("video");
    }
    async function probeDailymotion() {
        const id = dailymotionVideoId();
        if (!id) return { error: "no Dailymotion video id" };
        const api = "https://www.dailymotion.com/player/metadata/video/" + encodeURIComponent(id) +
            "?embedder=" + encodeURIComponent(location.href);
        const r = await fetch(api, { credentials: "include" });
        const text = await r.text();
        if (!r.ok) return { error: "HTTP " + r.status };
        let data = null;
        try { data = JSON.parse(text); } catch (e) { /* handled below */ }
        if (!data || typeof data !== "object") return { error: "bad Dailymotion metadata" };
        return { kind: "dailymotion_metadata", id, data };
    }

    async function probeSite(site) {
        if (site === "dailymotion") {
            try { return await probeDailymotion(); } catch (e) { return { error: String(e || "Dailymotion probe failed") }; }
        }
        if (site === "bilibili") {
            try { return await probeBilibili(); } catch (e) { return { error: String(e || "Bilibili probe failed") }; }
        }
        if (site === "instagram") {
            try { return await probeInstagram(); } catch (e) { return { error: String(e || "Instagram probe failed") }; }
        }
        if (site !== "rumble") return null;
        const id = rumbleEmbedId();
        if (!id) return { error: "no Rumble embed id" };
        const api = "https://rumble.com/embedJS/u3/?request=video&ver=2&v=" + encodeURIComponent(id);
        const r = await fetch(api, { credentials: "include" });
        const text = await r.text();
        if (!r.ok) return { error: "HTTP " + r.status };
        try {
            return { kind: "rumble_embed", id, data: JSON.parse(text) };
        } catch (e) {
            return { error: "bad Rumble metadata" };
        }
    }

    window.addEventListener("message", async (e) => {
        if (e.source !== window || !e.data || e.data.__wdm !== true) return;
        if (e.data.probe === "site" && e.data.site) {
            const site = String(e.data.site);
            let data = null;
            try { data = await probeSite(site); } catch (err) { data = { error: String(err || "probe failed") }; }
            try {
                window.postMessage(
                    { __wdm: true, tok: e.data.tok, probed: "site", site, data },
                    TARGET
                );
            } catch (err) { /* page is gone */ }
            return;
        }
        if (e.data.probe !== "yt" || !e.data.videoId) return;
        const vid = e.data.videoId;
        let data = null;
        try {
            // Tier 1: plain-URL client identities, tried in order. No session
            // needed, unciphered URLs. The engine re-mints with the same list.
            const clients = [
                { clientName: "ANDROID", clientVersion: "20.10.38", androidSdkVersion: 30 },
                { clientName: "ANDROID_VR", clientVersion: "1.62.27", androidSdkVersion: 32,
                  deviceMake: "Oculus", deviceModel: "Quest 3", osName: "Android", osVersion: "12L" },
                { clientName: "IOS", clientVersion: "20.10.4", deviceMake: "Apple",
                  deviceModel: "iPhone16,2", osName: "iPhone", osVersion: "18.3.2.22D82" },
            ];
            for (const c of clients) {
                try {
                    data = ytOk(await ytPost({
                        context: { client: Object.assign({ hl: "en" }, c) },
                        videoId: vid,
                        contentCheckOk: true,
                        racyCheckOk: true,
                    }));
                } catch (err) { data = null; }
                if (data) break;
            }
            if (!data) {
                // Tier 2: the page's player identity (ytcfg's innertube
                // context, API key and SAPISIDHASH auth), which unlocks
                // videos the session is entitled to (age-gated/member).
                const cfg = window.ytcfg && ytcfg.get ? ytcfg.get : () => null;
                const ctx = cfg("INNERTUBE_CONTEXT");
                if (ctx) {
                    const d2 = await ytAuthedPost(
                        {
                            context: ctx,
                            videoId: vid,
                            contentCheckOk: true,
                            racyCheckOk: true,
                        },
                        cfg("INNERTUBE_API_KEY"),
                        cfg("VISITOR_DATA")
                    );
                    data = ytOk(d2) || d2 || data;
                }
            }
        } catch (err) { /* data stays null — caller falls back */ }
        try {
            window.postMessage(
                // Echo the request's token so the isolated world can match
                // this reply to ITS probe, not a forged one.
                { __wdm: true, tok: e.data.tok, probed: "yt", videoId: vid, data },
                TARGET
            );
        } catch (err) { /* page is gone */ }
    });

    // MediaSource: tag the video element's blob: URL with the source MIME
    // so the panel can say "video/mp4" instead of "blob".
    try {
        const MS = window.MediaSource || window.ManagedMediaSource;
        if (MS && MS.prototype.addSourceBuffer) {
            const blobMime = new WeakMap();
            const oc = URL.createObjectURL;
            if (oc) {
                URL.createObjectURL = function (obj) {
                    const u = oc.apply(this, arguments);
                    try { if (obj instanceof MS) blobMime.set(obj, u); } catch (e) {}
                    return u;
                };
            }
            const oa = MS.prototype.addSourceBuffer;
            MS.prototype.addSourceBuffer = function (mime) {
                const u = blobMime.get(this);
                // Never let the report break the player's own call.
                try {
                    if (u && /^video|^audio|mp2t|mpegurl|dash/i.test(mime || "")) {
                        window.postMessage({
                            __wdm: true, tok: TOK, kind: "mse",
                            url: u, mime: mime || "",
                            page: location.href,
                        }, TARGET);
                    }
                } catch (e) { /* report lost, playback goes on */ }
                return oa.apply(this, arguments);
            };
        }
    } catch (e) { /* MediaSource absent */ }
})();
