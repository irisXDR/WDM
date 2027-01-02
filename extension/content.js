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

// WDM Integration Module content script.
// Collects downloadable links on demand ("Download all links"), reports the
// special keys held (Options -> General -> Keys), and answers
// media-collection queries.

// Injected again into open tabs after an install or update: one live copy
// per frame, an orphaned copy (its runtime gone) gives way. Everything sits
// in one closure so a second injection doesn't collide on top-level names.
(() => {
const alive = () => { try { return !!chrome.runtime.id; } catch (e) { return false; } };
if (window.__wdmContent && window.__wdmContent()) return;
window.__wdmContent = alive;

const DL_EXT = /\.(zip|rar|7z|tar|gz|bz2|xz|iso|img|exe|msi|msix|apk|aab|dmg|pkg|deb|rpm|cab|pdf|epub|mobi|docx?|xlsx?|pptx?|csv|mp[34]|m4[av]|mkv|avi|mov|webm|wmv|flv|wav|flac|ogg|aac|bin|dat|jar|vsix|psd|ai|torrent|zst)(\?|#|$)/i;

function normalize(h) {
    try {
        const u = new URL(h, location.href);
        return /^(https?|ftp):$/.test(u.protocol) ? u.href : null;
    } catch (e) { return null; }
}

// Collect page links: anchors and image-map areas, images, frames, embedded media and
// URLs in inline scripts. The links dialog filters them (pages,
// pictures...).
function collectLinks() {
    const out = new Set();
    const add = (v) => { const u = v && normalize(v); if (u) out.add(u); };
    for (const a of document.querySelectorAll("a[href],area[href]")) add(a.getAttribute("href"));
    for (const el of document.querySelectorAll(
        "img[src],iframe[src],frame[src],embed[src],video[src],video source[src],audio[src],audio source[src],object[data]")) {
        add(el.getAttribute(el.tagName === "OBJECT" ? "data" : "src"));
    }
    for (const sc of document.querySelectorAll("script:not([src])")) {
        const t = sc.textContent || "";
        if (t.length > 2e6) continue;
        for (const m of t.matchAll(/\b(?:https?|ftp):\/\/[^\s"'<>\\)]+/gi)) add(m[0]);
    }
    return [...out];
}
// DL_EXT is kept for the selection panel's count of file links.
void DL_EXT;

// Links, images and URLs inside the current selection ("Download selected
// links").
function collectSelection() {
    const out = new Set();
    const sel = window.getSelection && window.getSelection();
    const addText = (t) => {
        for (const m of (t || "").matchAll(/\b(?:https?|ftp):\/\/[^\s"'<>]+/gi)) {
            const u = normalize(m[0]);
            if (u) out.add(u);
        }
    };
    if (sel && sel.rangeCount) {
        for (let i = 0; i < sel.rangeCount; i++) {
            const r = sel.getRangeAt(i);
            const root = r.commonAncestorContainer.nodeType === 1
                ? r.commonAncestorContainer : r.commonAncestorContainer.parentElement;
            if (!root) continue;
            const cands = [root.closest ? root.closest("a[href],area[href]") : null,
                ...root.querySelectorAll("a[href],area[href],img[src]")];
            for (const el of cands) {
                if (!el || !r.intersectsNode(el)) continue;
                const u = normalize(el.getAttribute(el.tagName === "IMG" ? "src" : "href"));
                if (u) out.add(u);
            }
        }
        addText(sel.toString());
    }
    // Text selected inside a textarea or input isn't in the selection.
    const a = document.activeElement;
    if (a && (a.tagName === "TEXTAREA" || a.tagName === "INPUT") && a.selectionEnd > a.selectionStart) {
        addText(a.value.substring(a.selectionStart, a.selectionEnd));
    }
    return [...out];
}

// The link the context menu was opened on: its `download` name and text go
// with "Download with WDM".
let lastContext = null;
document.addEventListener("contextmenu", (e) => {
    lastContext = e.target && e.target.closest ? e.target.closest("a[href],area[href]") : null;
}, true);
function linkInfo(url) {
    let a = lastContext && normalize(lastContext.getAttribute("href")) === url ? lastContext : null;
    if (!a) {
        for (const el of document.querySelectorAll("a[href]")) {
            if (normalize(el.getAttribute("href")) === url) { a = el; break; }
        }
    }
    if (!a) return null;
    const name = (a.getAttribute("download") || "").trim().replace(/[\\/:*?"<>|]/g, "_");
    const text = (a.textContent || a.getAttribute("title") || "").replace(/\s+/g, " ").trim();
    return { name: name || undefined, text: text || undefined };
}

// After a selection
// containing links, a small "Download selected file(s) with WDM (N files)"
// button appears at the mouse (Options -> General -> Download panels ->
// selected links).
let selPanel = null;
function hideSelPanel() { if (selPanel) selPanel.style.display = "none"; }
function showSelPanel(x, y, n, mini) {
    if (!selPanel) {
        selPanel = document.createElement("div");
        selPanel.style.cssText = "position:fixed;z-index:2147483646;display:none;";
        const sh = selPanel.attachShadow({ mode: "closed" });
        sh.innerHTML = `<style>
            button { max-width:100%; overflow-wrap:anywhere; font:12px "Segoe UI",Tahoma,sans-serif; background:#1a73e8; color:#fff; border:0;
                     border-radius:4px; padding:5px 10px; cursor:pointer; box-shadow:0 2px 8px rgba(0,0,0,.35); }
            button:hover { background:#1557b0; }</style><button id="b"></button>`;
        selPanel._b = sh.getElementById("b");
        selPanel._b.addEventListener("mousedown", (e) => { e.preventDefault(); e.stopPropagation(); });
        selPanel._b.addEventListener("click", (e) => {
            e.stopPropagation();
            hideSelPanel();
            try { chrome.runtime.sendMessage({ wdm: "download_selection" }); } catch (err) { /* worker asleep */ }
        });
        (document.documentElement || document.body).appendChild(selPanel);
    }
    let t = "Download selected file(s) with WDM";
    try { t = chrome.i18n.getMessage("selPanel") || t; } catch (e) { /* no i18n */ }
    selPanel._b.textContent = mini ? "⬇ " + n : t + " (" + n + ")";
    selPanel._b.title = mini ? t : "";
    const view = window.visualViewport;
    const left = view?.offsetLeft ?? 0, top = view?.offsetTop ?? 0;
    const width = Math.min(view?.width ?? Infinity, document.documentElement.clientWidth);
    const height = Math.min(view?.height ?? Infinity, document.documentElement.clientHeight);
    selPanel.style.maxWidth = Math.max(1, width - 8) + "px";
    selPanel.style.width = "max-content";
    selPanel.style.display = "block";
    const box = selPanel.getBoundingClientRect();
    selPanel.style.left = Math.max(left + 4, Math.min(x + 8, left + width - box.width - 4)) + "px";
    const below = y + 12;
    selPanel.style.top = Math.max(top + 4, below + box.height <= top + height - 4 ? below : y - 4 - box.height) + "px";
}
addEventListener("scroll", hideSelPanel, { passive: true, capture: true });
addEventListener("resize", hideSelPanel);
window.visualViewport?.addEventListener("resize", hideSelPanel);
window.visualViewport?.addEventListener("scroll", hideSelPanel);
document.addEventListener("mouseup", (e) => {
    if (e.button !== 0 || (selPanel && e.composedPath().includes(selPanel))) return;
    setTimeout(() => {
        const sel = window.getSelection && window.getSelection();
        if (!sel || sel.isCollapsed) { hideSelPanel(); return; }
        const n = collectSelection().length;
        if (!n) { hideSelPanel(); return; }
        try {
            chrome.runtime.sendMessage({ wdm: "sel_panel_ok" }, (r) => {
                if (chrome.runtime.lastError || !r || !r.ok) return;
                showSelPanel(e.clientX, e.clientY, n, r.mini);
            });
        } catch (err) { /* worker asleep */ }
    }, 0);
}, true);
document.addEventListener("mousedown", (e) => {
    if (selPanel && !e.composedPath().includes(selPanel)) hideSelPanel();
}, true);

// Report the prevent/force keys held in this frame and any left-clicks
// made with them. The background decides per download. Use the capture
// phase so a page that stops propagation can't hide the clicks.
const held = { alt: false, shift: false, ctrl: false, ins: false, del: false };
function sendKeys() {
    try { chrome.runtime.sendMessage({ wdm: "key_state", keys: Object.assign({}, held) }); }
    catch (err) { /* worker waking */ }
}
function trackKeys(e, down) {
    let changed = false;
    const set = (k, v) => { if (held[k] !== v) { held[k] = v; changed = true; } };
    if (e.key === "Insert") set("ins", down);
    if (e.key === "Delete") set("del", down);
    set("alt", !!e.altKey || (down && e.key === "Alt"));
    set("shift", !!e.shiftKey || (down && e.key === "Shift"));
    set("ctrl", !!e.ctrlKey || (down && e.key === "Control"));
    if (!down && e.key === "Alt") set("alt", false);
    if (!down && e.key === "Shift") set("shift", false);
    if (!down && e.key === "Control") set("ctrl", false);
    if (changed) sendKeys();
}
addEventListener("keydown", (e) => trackKeys(e, true), true);
addEventListener("keyup", (e) => trackKeys(e, false), true);
addEventListener("blur", () => {
    if (Object.values(held).some(Boolean)) {
        for (const k of Object.keys(held)) held[k] = false;
        sendKeys();
    }
});
document.addEventListener("click", (e) => {
    if (e.button !== 0) return;
    const keys = { alt: e.altKey, shift: e.shiftKey, ctrl: e.ctrlKey, ins: held.ins, del: held.del };
    if (!Object.values(keys).some(Boolean)) return;
    const a = e.target && e.target.closest ? e.target.closest("a[href],area[href]") : null;
    if (!a) return;
    const u = normalize(a.getAttribute("href"));
    if (!u) return;
    try { chrome.runtime.sendMessage({ wdm: "key_click", url: u, keys }); }
    catch (err) { /* worker waking — the key may miss, harmless */ }
}, true);

// Relay for inject.js (MAIN world): it postMessage()s media URLs seen
// through fetch/XHR/MediaSource, the blob/MSE pipeline header sniffing can't
// reach. Page scripts can speak the same shape, so the first token seen is
// pinned and required after that: a forged row must race the real injector
// or observe a legit message first (a page reads postMessage, so this is a
// bar, not proof).
let wdmTok = null;
let injectTok = null;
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
function sendMediaRuleConfig(tok) {
    if (!tok) return;
    try {
        chrome.storage.local.get({ rules: null }, (s) => {
            if (chrome.runtime.lastError) return;
            const program = mediaProgramForHost(s.rules && s.rules.mediaRuleCatalog, location.hostname);
            try {
                window.postMessage({ __wdm: true, tok, rule_config: true, rules: program || null },
                    location.origin && location.origin !== "null" ? location.origin : "*");
            } catch (err) { /* frame is gone */ }
        });
    } catch (err) { /* worker waking */ }
}
try {
    chrome.storage.onChanged.addListener((changes, area) => {
        if (area === "local" && changes.rules && injectTok) sendMediaRuleConfig(injectTok);
    });
} catch (err) { /* no runtime */ }
window.addEventListener("message", (e) => {
    if (e.source !== window || !e.data || e.data.__wdm !== true) return;
    if (e.data.rule_config_request) {
        injectTok = e.data.tok || null;
        sendMediaRuleConfig(injectTok);
        return;
    }
    if (!e.data.url || !/^https?:/i.test(e.data.url)) return;
    if (wdmTok === null) wdmTok = e.data.tok;
    if (e.data.tok !== wdmTok) return;
    const kind = e.data.kind || "media";
    const m = { wdm: "sniffed", url: e.data.url, mime: e.data.mime || "", kind };
    if (typeof e.data.label === "string" && e.data.label.length <= 120) m.label = e.data.label;
    if (e.data.metadata === true) m.metadata = true;
    // A master playlist / MPD body, or YouTube's player response, as the
    // page's player got it.
    if (kind === "manifest" && typeof e.data.body === "string") m.body = e.data.body.slice(0, 2 << 20);
    if (kind === "yt_player" && e.data.data && typeof e.data.data === "object") {
        m.videoId = String(e.data.videoId || "");
        m.data = e.data.data;
    }
    try { chrome.runtime.sendMessage(m); } catch (err) { /* worker waking */ }
});

chrome.runtime.onMessage.addListener((msg, _s, reply) => {
    // Link queries reach every frame; each answers on its own so the worker
    // can merge them (a direct reply keeps only one frame's).
    if (msg && (msg.wdm === "collect_links" || msg.wdm === "collect_selection")) {
        const urls = msg.wdm === "collect_links" ? collectLinks() : collectSelection();
        if (msg.req) {
            const descriptions = Object.create(null);
            const wanted = new Set(urls.slice(0, 5000));
            let chars = 0;
            for (const a of document.querySelectorAll("a[href],area[href]")) {
                const href = normalize(a.href);
                if (!wanted.has(href) || descriptions[href]) continue;
                const label = (a.textContent || a.alt || a.title || "").trim().slice(0, 512);
                if (label) { descriptions[href] = label; chars += label.length + href.length; }
                if (chars > 64000) break;
            }
            try { chrome.runtime.sendMessage({ wdm: "links_part", req: msg.req, urls: [...wanted], descriptions }); }
            catch (err) { /* worker gone */ }
        }
        reply({ urls, page: location.href });
        return true;
    }
    // Site extractors (Facebook, Instagram, VK, OK.ru) read the stream links
    // out of the page as this signed-in session sees it.
    if (msg && msg.wdm === "page_html" && window.top === window) {
        const html = document.documentElement ? document.documentElement.outerHTML : "";
        reply({ html: html.length > 8e6 ? html.slice(0, 8e6) : html, page: location.href });
        return;
    }
    if (msg && msg.wdm === "link_info" && msg.url) {
        reply(linkInfo(msg.url));
        return;
    }
    if (msg && msg.wdm === "alert" && window.top === window && msg.text) {
        setTimeout(() => window.alert(String(msg.text)), 0);
        return;
    }
    // Site API probe relay: like youtubei below, some site endpoints only
    // answer correctly from the browser page's own network/TLS/session.
    if (msg && msg.wdm === "site_probe" && msg.site) {
        const site = String(msg.site);
        let done = false;
        const finish = (data) => {
            if (done) return;
            done = true;
            window.removeEventListener("message", onRes);
            reply({ data: data || null });
        };
        const ptok = "s" + Math.random() + Date.now();
        const onRes = (e) => {
            if (e.source !== window || !e.data || e.data.__wdm !== true) return;
            if (e.data.probed !== "site" || e.data.site !== site) return;
            if (e.data.tok !== ptok) return;
            finish(e.data.data);
        };
        window.addEventListener("message", onRes);
        try {
            window.postMessage(
                { __wdm: true, tok: ptok, probe: "site", site, rules: msg.rules || undefined },
                location.origin && location.origin !== "null" ? location.origin : "*"
            );
        } catch (err) {
            finish(null);
            return true;
        }
        setTimeout(() => finish(null), 8000);
        return true;
    }
    // youtubei probe relay: the background asks us to run its player request
    // in the page realm (inject.js), where the fetch is same-origin and
    // ad-shields can't touch it.
    if (msg && msg.wdm === "yt_probe" && msg.videoId) {
        const vid = msg.videoId;
        let done = false;
        const finish = (data) => {
            if (done) return;
            done = true;
            window.removeEventListener("message", onRes);
            reply({ data: data || null });
        };
        const ptok = "p" + Math.random() + Date.now();
        const onRes = (e) => {
            if (e.source !== window || !e.data || e.data.__wdm !== true) return;
            if (e.data.probed !== "yt" || e.data.videoId !== vid) return;
            // Only the echo of THIS request's token counts as the answer: a
            // blind forged reply poisons the format list.
            if (e.data.tok !== ptok) return;
            finish(e.data.data);
        };
        window.addEventListener("message", onRes);
        try {
            window.postMessage(
                { __wdm: true, tok: ptok, probe: "yt", videoId: vid },
                // A sandboxed frame's "null" origin is no valid target.
                location.origin && location.origin !== "null" ? location.origin : "*"
            );
        } catch (err) {
            finish(null);
            return true;
        }
        setTimeout(() => finish(null), 8000);
        return true;
    }
});
})();
