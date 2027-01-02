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

// WDM Integration Module: the "Download this video" panel.
// It appears over a web player
// only once WDM has seen downloadable media for the page (or the page is
// one WDM reads itself), follows the player, and stays out of the way:
// hidden while the tab is in the background, in fullscreen, when the
// player is covered, on excepted sites (Options -> General -> Download
// panels) and when integration is off for the tab. Full or Mini mode.

(() => {
    // Once per frame, but a copy orphaned by an extension update (its
    // runtime gone) gives way to the fresh one.
    const alive = () => { try { return !!chrome.runtime.id; } catch (e) { return false; } };
    if (window.__wdmVideoPill && window.__wdmVideoPill()) return;
    window.__wdmVideoPill = alive;

    const KEY = "video_pill_hide";
    let hidden = false;
    try {
        chrome.storage.local.get({ [KEY]: [] }, (s) => {
            hidden = (s[KEY] || []).includes(location.hostname);
        });
        chrome.storage.onChanged.addListener((chg, area) => {
            if (area === "local" && chg[KEY]) {
                hidden = ((chg[KEY].newValue) || []).includes(location.hostname);
            }
            if (area === "local" && chg[MINI_KEY]) {
                miniPick = chg[MINI_KEY].newValue;
                if (pill) paintPill();
            }
        });
    } catch (e) { /* storage races at startup */ }

    // What the background allows: {show, mini, count, protected}.
    let state = { show: false, mini: false, count: 0, protected: false };
    // The panel's own Full / Mini choice (its menu); unset = Options.
    const MINI_KEY = "video_pill_mini";
    let miniPick = null;
    try {
        chrome.storage.local.get({ [MINI_KEY]: null }, (s) => { miniPick = s[MINI_KEY]; });
    } catch (e) { /* storage races at startup */ }
    const isMini = () => (miniPick == null ? !!state.mini : !!miniPick);
    let host = null;
    let pill = null;
    let panel = null;
    let opts = null;
    let cur = null;
    let dragOff = null;
    let errorTimer = null;
    let dragged = false;
    const msg = (k, fb) => {
        try { return chrome.i18n.getMessage(k) || fb; } catch (e) { return fb; }
    };

    let stateRequest = 0;
    let siteAttributes = [];
    let siteSelectors = [];
    // A MediaStream carries live tracks (calls, cameras), not a file URL.
    // Do not reject blob URLs or every srcObject: MediaSource can play downloads.
    const isMediaStream = (player) => typeof player?.srcObject?.getTracks === "function";
    function hideStreamPlayer(player) {
        if (!isMediaStream(player)) return false;
        if (cur === player) hide();
        return true;
    }
    function playerSources(player) {
        if (!player || isMediaStream(player)) return [];
        const sources = new Map();
        const add = (value, mime, label) => {
            if (!value?.trim() || sources.size >= 32) return;
            try {
                const url = new URL(value, player.baseURI);
                if (url.protocol === "http:" || url.protocol === "https:") {
                    const old = sources.get(url.href);
                    if (!old || (mime && !old.mime)) sources.set(url.href, {
                        mime: mime || "", label: typeof label === "string" ? label.slice(0, 120) : "",
                    });
                }
            } catch { /* non-URL player attribute */ }
        };
        for (const el of [player, ...player.querySelectorAll("source")]) {
            if (el.src) add(el.src, el.type);
            if (!player.mediaKeys) {
                for (const [name, mime] of siteAttributes) add(el.getAttribute(name), mime);
            }
        }
        if (!player.mediaKeys) {
            for (const rule of siteSelectors) {
                let nodes = [];
                try {
                    if (rule.document) nodes = [...document.querySelectorAll(rule.query)].slice(0, 16);
                    else {
                        nodes = player.matches(rule.query) ? [player] : [];
                        nodes.push(...[...player.querySelectorAll(rule.query)].slice(0, 16 - nodes.length));
                    }
                } catch { continue; }
                for (const el of nodes) {
                    let value = rule.text ? el.textContent : el.getAttribute(rule.attribute);
                    if (typeof value === "string" && value.length > 512 * 1024) value = value.slice(0, 512 * 1024);
                    if (typeof value === "string" && rule.re) {
                        rule.re.lastIndex = 0;
                        const match = rule.re.exec(value);
                        value = match && match[rule.group || 0] || "";
                    }
                    add(typeof value === "string" ? value : "", rule.mime, rule.label);
                }
            }
        }
        if (player.currentSrc) add(player.currentSrc);
        if (player.mediaKeys) sources.delete(player.currentSrc || player.src);
        return Array.from(sources, ([url, data]) => ({ url, mime: data.mime, label: data.label }));
    }

    function refreshState(then, player = cur) {
        if (hideStreamPlayer(player)) return;
        const request = ++stateRequest;
        const page = location.href;
        if (!alive()) {
            // Orphaned by an update: take the panel down for good.
            if (host) host.remove();
            host = null;
            state = { show: false };
            return;
        }
        try {
            chrome.runtime.sendMessage({ wdm: "panel_state", sources: playerSources(player) }, (r) => {
                if (chrome.runtime.lastError || !r || request !== stateRequest || page !== location.href
                    || hideStreamPlayer(player)) return;
                state = r;
                if (pill) paintPill();
                if (then) then();
            });
        } catch (e) { /* worker asleep */ }
    }

    function label() {
        const audio = cur && cur.tagName === "AUDIO";
        if (state.subtitlesOnly) return msg("popSubs", "Subtitles");
        if (state.protected) return msg("videoPillProtected", "Protected content");
        return audio ? msg("audioPill", "Download this audio") : msg("videoPill", "Download this video");
    }

    function paintPill() {
        const b = pill.querySelector("#dl");
        const mini = isMini() && !errorTimer;
        const caption = errorTimer ? msg("videoPillErr", "WDM unreachable") : label();
        pill.classList.toggle("mini", mini);
        b.querySelector(".t").textContent = mini ? "" : caption;
        b.title = caption;
        b.setAttribute("aria-label", caption);
    }

    // "MP4 720p HD · 25.31 MB" -> quality and size apart, the way the panel
    // lists them (size right-aligned).
    const SIZE_TAIL = /\s+·\s+([\d.]+ (?:bytes|KB|MB|GB|TB))$/;
    function fmtSize(n) {
        if (!n || n <= 0) return "";
        const u = ["bytes", "KB", "MB", "GB", "TB"];
        let i = 0;
        let v = n;
        while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
        return i === 0 ? n + " bytes" : v.toFixed(2) + " " + u[i];
    }
    function splitRow(m, merged) {
        let text = m.label || m.filename || m.url;
        let size = "";
        const t = SIZE_TAIL.exec(text);
        if (t) { size = t[1]; text = text.slice(0, t.index); }
        // A video-only stream gets its audio merged in whenever the page has
        // one, so it isn't "video only" to the user.
        if (merged) text = text.replace(/\s+·\s+video only$/, "");
        return { text, size: fmtSize(m.size) || size };
    }
    const isAudio = (m) => !!m.audioOnly || /^audio\//i.test(m.mime || "");
    // The best video qualities and audio go up
    // front, everything else folded under "Other qualities".
    const MAIN_VIDEO = 5;
    function arrange(list) {
        const video = list.filter((m) => !m.subtitle && !isAudio(m));
        const audio = list.filter((m) => !m.subtitle && isAudio(m));
        const subs = list.filter((m) => m.subtitle);
        if (subs.length === list.length) return { main: subs, more: [] };
        if (list.length <= MAIN_VIDEO + 2) return { main: video.concat(audio, subs), more: [] };
        const main = video.slice(0, MAIN_VIDEO).concat(audio.slice(0, 1));
        return { main, more: video.slice(MAIN_VIDEO).concat(audio.slice(1), subs) };
    }

    function ensure() {
        if (host) return;
        host = document.createElement("div");
        host.style.cssText = "position:fixed;z-index:2147483647;inset:auto;margin:0;padding:0;border:0;"
            + "background:transparent;overflow:visible;display:none;max-width:var(--wdm-available-width, calc(100vw - 8px));";
        if (typeof host.showPopover === "function") host.setAttribute("popover", "manual");
        const sh = host.attachShadow({ mode: "closed" });
        sh.innerHTML = `
        <style>
            :host { all: initial; }
            #p { display:flex; align-items:stretch; font:12px "Segoe UI",Tahoma,sans-serif;
                 background:#f3f3f3; color:#1b1b1b; border:1px solid #9a9a9a; border-radius:3px;
                 overflow:hidden; box-shadow:0 1px 4px rgba(0,0,0,.35); cursor:grab;
                 user-select:none; }
            #p:active { cursor:grabbing; }
            #p button { border:0; background:none; color:inherit; font:inherit; cursor:pointer;
                        display:flex; align-items:center; gap:6px; white-space:nowrap; }
            #dl { padding:4px 8px 4px 6px; min-width:0; }
            #dl .t { overflow:hidden; text-overflow:ellipsis; }
            #dl:hover, #more:hover, #x:hover { background:#dcebfc; }
            #dl svg { width:16px; height:16px; flex:none; }
            #dl .v { font-size:9px; color:#555; }
            #more, #x { padding:4px 6px; color:#555; border-left:1px solid #c9c9c9 !important; }
            #p.mini #dl { padding:4px 5px; }
            #p.mini #dl .t { display:none; }
            #p.mini #more { padding:4px 4px; }
            #p.mini #x { padding:4px 4px; }
            .menu { box-sizing:border-box; position:fixed; width:max-content; min-width:min(260px, var(--wdm-available-width, calc(100vw - 8px)));
                    max-width:min(380px, var(--wdm-available-width, calc(100vw - 8px))); max-height:320px; overflow:auto; background:#fff;
                    color:#1b1b1b; border:1px solid #9a9a9a; box-shadow:2px 3px 8px rgba(0,0,0,.3);
                    display:none; font:12px "Segoe UI",Tahoma,sans-serif; padding:2px 0; }
            .hd { padding:5px 10px 4px; color:#666; font-size:11px; overflow:hidden;
                  text-overflow:ellipsis; white-space:nowrap; border-bottom:1px solid #e3e3e3;
                  margin-bottom:2px; }
            .q { display:flex; width:100%; align-items:baseline; gap:14px; border:0;
                 background:none; padding:5px 10px 5px 26px; font:inherit; color:inherit;
                 text-align:left; cursor:pointer; position:relative; }
            .q:hover, .q:focus { background:#cce4f7; outline:none; }
            .q .l { flex:1; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
            .q .s { color:#555; font-size:11px; white-space:nowrap; }
            .q.a::before { content:"♪"; position:absolute; left:10px; color:#777; }
            .q.sub::before { content:"T"; position:absolute; left:10px; color:#777; font-size:10px; }
            .q.fold { color:#0b5cad; }
            .q.fold::before { content:"▸"; position:absolute; left:10px; }
            .q.fold.open::before { content:"▾"; }
            .sep { height:1px; background:#e3e3e3; margin:2px 0; }
            .empty { padding:9px 10px; color:#777; white-space:normal; }
        </style>
        <div id="p">
            <button id="dl"><svg viewBox="0 0 16 16" aria-hidden="true">
                <rect x="1" y="1" width="14" height="14" rx="3" fill="#1e7e34"/>
                <path d="M8 3.5v6M5 7l3 3 3-3" stroke="#fff" stroke-width="1.7" fill="none"
                      stroke-linecap="round" stroke-linejoin="round"/>
                <path d="M4.5 12h7" stroke="#fff" stroke-width="1.5" stroke-linecap="round"/>
            </svg><span class="t"></span><span class="v">▼</span></button>
            <button id="more" title="">&#8943;</button>
            <button id="x">&#215;</button>
        </div>
        <div id="panel" class="menu" role="menu"></div>
        <div id="opts" class="menu" role="menu"></div>`;
        pill = sh.getElementById("p");
        panel = sh.getElementById("panel");
        opts = sh.getElementById("opts");
        sh.getElementById("x").title = msg("videoPillClose", "Close");
        sh.getElementById("more").title = msg("videoPillOptions", "Panel options");
        pill.addEventListener("click", (e) => {
            if (dragged && e.detail > 0) {
                dragged = false;
                e.preventDefault();
                e.stopPropagation();
            }
        }, true);
        sh.getElementById("more").addEventListener("click", (e) => {
            e.stopPropagation();
            toggleOpts();
        });
        sh.addEventListener("keydown", (e) => {
            if (e.key === "Escape") { closeMenus(); return; }
            if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
            const open = panel.style.display === "block" ? panel : opts.style.display === "block" ? opts : null;
            if (!open) return;
            const items = [...open.querySelectorAll("button.q")].filter((b) => b.offsetParent !== null);
            if (!items.length) return;
            e.preventDefault();
            const at = items.indexOf(sh.activeElement);
            const next = e.key === "ArrowDown" ? (at + 1) % items.length : (at <= 0 ? items.length - 1 : at - 1);
            items[next].focus();
        });
        paintPill();
        sh.getElementById("dl").addEventListener("click", (e) => {
            e.stopPropagation();
            togglePanel();
        });
        sh.getElementById("x").addEventListener("click", (e) => {
            e.stopPropagation();
            // Close the panel for this page view. To hide it persistently,
            // use Options -> General -> Download panels -> Exceptions.
            hidden = true;
            hide();
        });
        pill.addEventListener("mousedown", (e) => {
            if (e.button !== 0) return;
            const rect = host.getBoundingClientRect();
            dragOff = { x: e.clientX - rect.left, y: e.clientY - rect.top, startX: e.clientX, startY: e.clientY };
            dragged = false;
            e.preventDefault();
        });
        // Double-click to restore the panel to its initial position.
        pill.addEventListener("dblclick", () => { if (cur) place(cur, true); });
        document.addEventListener("mousedown", (e) => {
            if (host && !e.composedPath().includes(host)) closeMenus();
        }, true);
        (document.documentElement || document.body).appendChild(host);
    }

    function directSrc() {
        if (!cur) return "";
        return cur.currentSrc || cur.src ||
            (cur.querySelector("source") && cur.querySelector("source").src) || "";
    }

    function send(u, variant, filename, audio, stream) {
        if (!cur || hideStreamPlayer(cur)) return;
        try {
            chrome.runtime.sendMessage({ wdm: "video_dl", src: u, variant, filename, audio, page: location.href,
                selfContained: stream?.selfContained, audioRendition: stream?.audioRendition, subtitle: stream?.subtitle }, (r) => {
                // The add can still die downstream (app closed, host relay
                // failed); the worker replies honestly, so flash it on the
                // pill instead of looking broken.
                if (!chrome.runtime.lastError && r && r.ok) return;
                if (!pill) return;
                clearTimeout(errorTimer);
                errorTimer = setTimeout(() => {
                    errorTimer = null;
                    if (cur) place(cur);
                }, 2500);
                if (cur) place(cur);
            });
        } catch (err) { /* worker asleep */ }
        closeMenus();
    }

    function closeMenus() {
        if (panel) panel.style.display = "none";
        if (opts) opts.style.display = "none";
    }

    // One menu row: the quality on the left, its size on the right.
    function row(box, text, size, cls, onPick, title) {
        const b = document.createElement("button");
        b.className = "q" + (cls ? " " + cls : "");
        b.setAttribute("role", "menuitem");
        const l = document.createElement("span");
        l.className = "l";
        l.textContent = text;
        b.appendChild(l);
        if (size) {
            const z = document.createElement("span");
            z.className = "s";
            z.textContent = size;
            b.appendChild(z);
        }
        if (title) b.title = title;
        b.addEventListener("click", (e) => { e.stopPropagation(); onPick(b); });
        box.appendChild(b);
        return b;
    }
    function note(box, text) {
        const d = document.createElement("div");
        d.className = "empty";
        d.textContent = text;
        box.appendChild(d);
    }

    function togglePanel() {
        const player = cur;
        const page = location.href;
        if (!player || hideStreamPlayer(player)) return;
        if (panel.style.display === "block") {
            panel.style.display = "none";
            return;
        }
        if (opts) opts.style.display = "none";
        panel.style.display = "block";
        panel.innerHTML = "";
        const head = document.createElement("div");
        head.className = "hd";
        head.textContent = document.title || location.hostname;
        panel.appendChild(head);
        positionMenus();
        note(panel, msg("videoPillLooking", "Looking for the qualities…"));
        const src = directSrc();
        const own = src && /^https?:/i.test(src);
        const pick = (m) => () => send(m.url, m.variant, m.filename, m.audio, m);
        let merged = false;
        const add = (box, m) => {
            const { text, size } = splitRow(m, merged);
            // Quality-list rows share the manifest URL; the variant tells
            // the app which one to fetch.
            row(box, text, size, m.subtitle ? "sub" : isAudio(m) ? "a" : "", pick(m), m.url);
        };
        try {
            chrome.runtime.sendMessage({ wdm: "media_list_for", sources: playerSources(player) }, (r) => {
                if (chrome.runtime.lastError || page !== location.href || cur !== player
                    || hideStreamPlayer(player) || panel.style.display !== "block") return;
                panel.querySelectorAll(".empty").forEach((n) => n.remove());
                const list = ((r && r.list) || []).filter((m) => /^https?:/i.test(m.url));
                if (r?.protected && list.length && list.every((m) => m.subtitle)) {
                    note(panel, msg("popProtected", "This stream is protected (DRM) — WDM can't download it."));
                }
                merged = list.some((m) => !m.subtitle && isAudio(m));
                const { main, more } = arrange(list);
                for (const m of main) add(panel, m);
                if (more.length) {
                    const fold = document.createElement("div");
                    fold.style.display = "none";
                    const t = row(panel, msg("videoPillMore", "Other qualities") + " (" + more.length + ")", "", "fold",
                        (b) => {
                            const open = fold.style.display === "none";
                            fold.style.display = open ? "block" : "none";
                            positionMenus();
                            b.classList.toggle("open", open);
                        });
                    t.setAttribute("aria-haspopup", "true");
                    panel.appendChild(fold);
                    for (const m of more) add(fold, m);
                }
                if (!list.length) {
                    if (own && !r?.protected && !state.protected) {
                        // The element's own http src is the one link.
                        let name = src;
                        try { name = decodeURIComponent(new URL(src).pathname.split("/").pop()) || src; } catch (e) { /* keep */ }
                        row(panel, name, "", "", () => send(src), src);
                    } else {
                        note(panel, r?.protected || state.protected
                            ? msg("popProtected", "This stream is protected (DRM) — WDM can't download it.")
                            : msg("popNoMedia", "No videos found on this page"));
                    }
                }
                positionMenus();
                const first = panel.querySelector("button.q");
                if (first) first.focus({ preventScroll: true });
            });
        } catch (err) { /* worker asleep */ }
    }

    // The panel's own menu: hide it here or on the site, Full / Mini.
    function toggleOpts() {
        if (opts.style.display === "block") { opts.style.display = "none"; return; }
        panel.style.display = "none";
        opts.innerHTML = "";
        row(opts, msg("videoPillHidePage", "Hide the panel on this page"), "", "", () => {
            hidden = true;
            hide();
        });
        row(opts, msg("videoPillHideSite", "Don't show the panel on this site"), "", "", () => {
            try {
                chrome.storage.local.get({ [KEY]: [] }, (st) => {
                    const l = (st[KEY] || []).filter((h) => h !== location.hostname);
                    l.push(location.hostname);
                    chrome.storage.local.set({ [KEY]: l });
                });
            } catch (e) { /* storage gone */ }
            hidden = true;
            hide();
        });
        const sep = document.createElement("div");
        sep.className = "sep";
        opts.appendChild(sep);
        const mini = isMini();
        row(opts, mini ? msg("videoPillFull", "Full panel") : msg("videoPillMini", "Mini panel"), "", "", () => {
            miniPick = !mini;
            try { chrome.storage.local.set({ [MINI_KEY]: miniPick }); } catch (e) { /* storage gone */ }
            closeMenus();
            paintPill();
            if (cur) place(cur, true);
        });
        opts.style.display = "block";
        positionMenus();
        const first = opts.querySelector("button.q");
        if (first) first.focus({ preventScroll: true });
    }

    // Fixed elements use layout-viewport coordinates. Pinch zoom and scrollbars
    // can leave only part of that rectangle visible.
    function visibleBounds() {
        const v = window.visualViewport;
        const root = document.documentElement;
        const left = v?.offsetLeft ?? 0;
        const top = v?.offsetTop ?? 0;
        const width = Math.min(v?.width ?? root.clientWidth, root.clientWidth);
        const height = Math.min(v?.height ?? root.clientHeight, root.clientHeight);
        return { left, top, right: left + width, bottom: top + height, width };
    }
    function positionMenus() {
        const view = visibleBounds();
        const bounds = pill.getBoundingClientRect();
        for (const menu of [panel, opts]) {
            if (menu.style.display !== "block") continue;
            const below = Math.max(0, view.bottom - bounds.bottom - 6);
            const above = Math.max(0, bounds.top - view.top - 6);
            const up = below < Math.min(320, menu.scrollHeight + 2) && above > below;
            menu.style.maxHeight = Math.min(320, up ? above : below) + "px";
            menu.style.left = Math.max(view.left + 4, Math.min(bounds.right - menu.offsetWidth, view.right - menu.offsetWidth - 4)) + "px";
            menu.style.top = (up ? bounds.top - 2 - menu.offsetHeight : bounds.bottom + 2) + "px";
        }
    }
    function positionPill(x, y) {
        const view = visibleBounds();
        host.style.setProperty("--wdm-available-width", Math.max(1, view.width - 8) + "px");
        host.style.left = Math.max(view.left + 4, Math.min(x, view.right - pill.offsetWidth - 4)) + "px";
        host.style.top = Math.max(view.top + 4, Math.min(y, view.bottom - pill.offsetHeight - 4)) + "px";
        positionMenus();
    }
    document.addEventListener("mousemove", (e) => {
        if (!dragOff || !host) return;
        if (!dragged && Math.hypot(e.clientX - dragOff.startX, e.clientY - dragOff.startY) <= 3) return;
        dragged = true;
        host.dataset.dragged = "1";
        positionPill(e.clientX - dragOff.x, e.clientY - dragOff.y);
    });
    document.addEventListener("mouseup", () => { dragOff = null; });

    // The player is really on screen: in the viewport, big enough, and
    // not covered by something unrelated (a dialog, a sticky banner) —
    // its own controls overlay it, so the topmost element only has to
    // belong to the player's container.
    function onScreen(v) {
        const r = v.getBoundingClientRect();
        const audio = v.tagName === "AUDIO";
        if (audio ? (r.width < 120 || r.height < 20) : (r.width < 200 || r.height < 100)) return false;
        if (r.bottom <= 0 || r.top >= innerHeight || r.right <= 0 || r.left >= innerWidth) return false;
        const x = Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1);
        const y = Math.min(Math.max(r.top + Math.min(r.height / 2, 40), 0), innerHeight - 1);
        let top = document.elementFromPoint(x, y);
        // The floating controls themselves must not count as covering the player.
        if (host && top === host) top = document.elementsFromPoint(x, y).find((el) => el !== host);
        if (!top || top === v || v.contains(top) || top.contains(v)) return true;
        let a = v.parentElement;
        for (let i = 0; a && i < 5; i++, a = a.parentElement) {
            if (a.contains(top)) return true;
        }
        return false;
    }
    function blocked() {
        return hidden || document.hidden || !!document.fullscreenElement || !state.show;
    }

    function place(v, reset) {
        if (!v || isMediaStream(v) || blocked() || !onScreen(v)) { hide(); return; }
        ensure();
        const moved = !reset && cur === v && host.style.display === "block" && host.dataset.dragged === "1";
        if (reset) host.dataset.dragged = "";
        cur = v;
        paintPill();
        host.style.display = "block";
        if (host.hasAttribute("popover") && !host.matches(":popover-open")) {
            try { host.showPopover(); } catch { host.removeAttribute("popover"); }
        }
        const r = moved ? host.getBoundingClientRect() : v.getBoundingClientRect();
        positionPill(moved ? r.left : r.right - pill.offsetWidth - 12, moved ? r.top : r.top + 8);
    }
    function hide() {
        if (host) {
            if (host.hasAttribute("popover") && host.matches(":popover-open")) host.hidePopover();
            host.style.display = "none";
        }
        closeMenus();
        cur = null;
    }
    function visible() {
        return host && host.style.display === "block";
    }
    const isMedia = (t) => t && (t.tagName === "VIDEO" || t.tagName === "AUDIO");

    function surface(v) {
        if (hidden) return;
        // Ask first: the panel only appears for media WDM has seen.
        refreshState(() => place(v), v);
    }
    document.addEventListener("mouseover", (e) => {
        if (isMedia(e.target) && e.target !== cur) surface(e.target);
    }, true);
    document.addEventListener("play", (e) => {
        if (isMedia(e.target)) surface(e.target);
    }, true);
    for (const event of ["emptied", "loadedmetadata"]) {
        document.addEventListener(event, (e) => {
            if (e.target === cur) hideStreamPlayer(cur);
        }, true);
    }
    document.addEventListener("mouseout", (e) => {
        if (!isMedia(e.target) || e.target !== cur) return;
        setTimeout(() => {
            if (cur !== e.target || !cur.paused || !host || host.matches(":hover")) return;
            if (panel.style.display === "block" || opts.style.display === "block") return;
            hide();
        }, 400);
    }, true);
    function reposition() {
        if (visible() && cur) place(cur);
    }
    addEventListener("scroll", reposition, { passive: true });
    addEventListener("resize", reposition);
    window.visualViewport?.addEventListener("resize", reposition);
    window.visualViewport?.addEventListener("scroll", reposition, { passive: true });
    document.addEventListener("visibilitychange", () => {
        if (document.hidden) hide(); else scan();
    });
    document.addEventListener("fullscreenchange", () => {
        if (document.fullscreenElement) hide(); else scan();
    });

    // A player already running when the page is opened, or media that
    // turns up later (the background says so): show the panel on the player.
    const scan = () => {
        hideStreamPlayer(cur);
        if (hidden || visible()) return;
        const player = Array.from(document.querySelectorAll("video,audio"))
            .find((v) => !isMediaStream(v) && !v.paused && !v.ended && onScreen(v));
        if (player) surface(player);
    };
    if (/(^|\.)youtube\.com$/i.test(location.hostname)) {
        const videoPage = () => {
            const url = new URL(location.href);
            return url.pathname === "/watch" ? `watch:${url.searchParams.get("v") || ""}` : url.pathname;
        };
        let lastPage = videoPage();
        document.addEventListener("yt-navigate-finish", () => {
            const page = videoPage();
            if (page === lastPage) return;
            lastPage = page;
            // The same player may still be running, without a new play event.
            ++stateRequest;
            dragOff = null;
            hide();
            scan();
            for (const delay of [350, 1200]) {
                setTimeout(() => { if (videoPage() === page) scan(); }, delay);
            }
        }, true);
    }
    // The worker caches native Options in extension storage. Legacy exact
    // attribute rules and matching v2 catalog programs opt player data into
    // media discovery here.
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
    function applySiteRules(rules) {
        const all = rules?.mediaSiteRules;
        const attributes = all && Object.hasOwn(all, location.hostname) ? all[location.hostname] : {};
        const next = Object.entries(attributes);
        const program = mediaProgramForHost(rules?.mediaRuleCatalog, location.hostname);
        if (program?.attributes) {
            const declared = Object.entries(program.attributes).slice(0, 16);
            const seen = new Set(next.map(([name]) => name));
            next.push(...declared.filter(([name]) => !seen.has(name)));
        }
        const selectors = Array.isArray(program?.selectors) ? program.selectors.slice(0, 16).map((rule) => {
            if (!rule || typeof rule.query !== "string" || rule.query.length > 256
                || typeof rule.mime !== "string" || rule.mime.length > 120) return null;
            const text = rule.text === true;
            if ((!text && !rule.attribute) || (text && rule.attribute)) return null;
            if (!text && rule.attribute.length > 80) return null;
            if (rule.pattern != null && (typeof rule.pattern !== "string" || rule.pattern.length > 512)) return null;
            const out = { ...rule, group: Math.min(8, Number(rule.group) || 0) };
            if (typeof rule.pattern === "string" && rule.pattern) {
                try { out.re = new RegExp(rule.pattern); } catch { return null; }
            }
            return out;
        }).filter(Boolean) : [];
        if (JSON.stringify(next) === JSON.stringify(siteAttributes)
            && JSON.stringify(selectors) === JSON.stringify(siteSelectors)) return;
        siteAttributes = next;
        siteSelectors = selectors;
        const player = cur || document.querySelector("video:hover,audio:hover");
        if (player) surface(player); else scan();
    }
    try {
        chrome.storage.local.get({ rules: null }, (s) => applySiteRules(s.rules));
        chrome.storage.onChanged.addListener((changes, area) => {
            if (area === "local" && changes.rules) applySiteRules(changes.rules.newValue);
        });
        chrome.runtime.onMessage.addListener((m) => {
            if (m && m.wdm === "media_found") {
                const player = cur;
                if (visible() && player && !isMediaStream(player)) refreshState(() => place(player), player);
                else scan();
            }
        });
    } catch (e) { /* no runtime */ }
    scan();
    setTimeout(scan, 1500);
    setTimeout(scan, 4000);
})();
