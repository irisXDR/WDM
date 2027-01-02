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

// Opened from the toolbar button's menu as a window for one tab
// ("Media found on this page..."); `?tab=<id>` names it.
const TAB_ID = (() => { const t = new URLSearchParams(location.search).get("tab"); return t ? +t : undefined; })();
const state = document.getElementById("state");
const mediaBox = document.getElementById("media");

// Localized strings: __MSG__ can't reach the DOM, so data-i18n attrs are
// filled here (English fallbacks for dev loads without _locales).
const msg = (k, fb) => {
    try { return chrome.i18n.getMessage(k) || fb; } catch (e) { return fb; }
};
for (const el of document.querySelectorAll("[data-i18n]")) {
    el.textContent = msg(el.dataset.i18n, el.dataset.i18n);
}
document.getElementById("all").textContent = msg("popAll", "Download all links");
document.getElementById("open").textContent = msg("popOpen", "Open WDM");
document.querySelector("#cap span").textContent = msg("popCapture", "Intercept browser downloads");
document.getElementById("none").textContent = msg("popNoMedia", "No videos found on this page");
document.querySelector("#pill span").textContent = msg("popShowPill", "Show video button on this site");

chrome.runtime.sendMessage({ wdm: "ping" }, (r) => {
    const ok = r && r.ok;
    state.textContent = ok
        ? (r.ver ? "WDM " + r.ver : msg("popOn", "connected"))
        : r && r.err === "no_host" ? msg("popNoHost", "not enabled in this browser")
        : r && r.err === "host_exit" ? msg("popHostExit", "host failed to start")
        : msg("popOff", "not running");
    if (r && r.err_detail) { state.title = r.err_detail; document.getElementById("err").textContent = r.err_detail; }
    state.className = ok ? "on" : "";
});

document.getElementById("all").addEventListener("click", () => {
    chrome.runtime.sendMessage({ wdm: "download_all_links", tabId: TAB_ID }, () => window.close());
});
document.getElementById("open").addEventListener("click", () => {
    chrome.runtime.sendMessage({ wdm: "show_app" }, () => window.close());
});

const cap = document.getElementById("capture");
chrome.storage.local.get({ capture: true }, (s) => { cap.checked = s.capture; });
cap.addEventListener("change", () => chrome.storage.local.set({ capture: cap.checked }));

// Per-site pill switch: the pill's X is a session dismiss, this is the
// persistent control. Checked by default; unchecking hides the pill on
// this host until re-checked.
const PILL_KEY = "video_pill_hide";
const showPill = document.getElementById("showpill");
const forTab = (cb) => TAB_ID != null
    ? chrome.tabs.get(TAB_ID, (t) => cb(chrome.runtime.lastError ? null : t))
    : chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => cb(tabs && tabs[0]));
forTab((tab) => {
    let host;
    try { host = tab && new URL(tab.url).hostname; } catch (e) { /* non-url tab */ }
    if (!host) { showPill.disabled = true; return; }
    chrome.storage.local.get({ [PILL_KEY]: [] }, (s) => {
        showPill.checked = !(s[PILL_KEY] || []).includes(host);
        showPill.addEventListener("change", () => {
            chrome.storage.local.get({ [PILL_KEY]: [] }, (s2) => {
                const l = (s2[PILL_KEY] || []).filter((h) => h !== host);
                if (!showPill.checked) l.push(host);
                chrome.storage.local.set({ [PILL_KEY]: l });
            });
        });
    });
});

// "MP4 720p HD · 25.31 MB" -> quality and size apart (size on the right).
const SIZE_TAIL = /\s+·\s+([\d.]+ (?:bytes|KB|MB|GB|TB))$/;
function splitRow(m, merged) {
    let text = m.label || m.filename || m.url;
    let size = "";
    const t = SIZE_TAIL.exec(text);
    if (t) { size = t[1]; text = text.slice(0, t.index); }
    // A video-only stream gets its audio merged in whenever the page has
    // one, so it isn't "video only" to the user.
    if (merged) text = text.replace(/\s+·\s+video only$/, "");
    if (!size && m.size > 0) {
        const u = ["bytes", "KB", "MB", "GB", "TB"];
        let i = 0;
        let v = m.size;
        while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
        size = i === 0 ? m.size + " bytes" : v.toFixed(2) + " " + u[i];
    }
    return { text, size };
}
const groupOf = (m) => (m.subtitle ? "subs" : m.audioOnly || /^audio\//i.test(m.mime || "") ? "audio" : "video");

chrome.runtime.sendMessage({ wdm: "media_list", tabId: TAB_ID }, (r) => {
    if (!r || !r.list || !r.list.length) return;
    document.getElementById("none").remove();
    // Video, then audio, then subtitles, each under its heading once there
    // is more than one kind.
    const order = ["video", "audio", "subs"];
    const list = r.list.slice().sort((a, b) => order.indexOf(groupOf(a)) - order.indexOf(groupOf(b)));
    const kinds = new Set(list.map(groupOf));
    const heads = {
        video: msg("popVideo", "Video"), audio: msg("popAudio", "Audio"), subs: msg("popSubs", "Subtitles"),
    };
    let lastGroup = "";
    const merged = list.some((m) => groupOf(m) === "audio");
    for (const m of list) {
        const g = groupOf(m);
        if (kinds.size > 1 && g !== lastGroup) {
            const h = document.createElement("div");
            h.className = "grp";
            h.textContent = heads[g];
            mediaBox.append(h);
        }
        lastGroup = g;
        const row = document.createElement("div");
        row.className = "mv";
        const { text, size } = splitRow(m, merged);
        const name = document.createElement("span");
        name.textContent = text;
        name.title = m.url;
        const sz = document.createElement("small");
        sz.textContent = size;
        const btn = document.createElement("button");
        btn.textContent = msg("popDownload", "Download");
        btn.onclick = () => {
            btn.disabled = true;
            chrome.runtime.sendMessage({
                wdm: "download_media", url: m.url,
                referer: m.referer, filename: m.filename,
                frameId: m.frameId, documentId: m.documentId,
                variant: m.variant, audio: m.audio, tabId: TAB_ID,
                selfContained: m.selfContained, audioRendition: m.audioRendition, subtitle: m.subtitle,
            }, (r) => {
                if (r && r.ok) { row.remove(); return; }
                btn.disabled = false;
                document.getElementById("err").textContent =
                    (r && r.err) || msg("popDlFail", "WDM did not accept the download");
            });
        };
        row.append(name, sz, btn);
        mediaBox.append(row);
    }
});
