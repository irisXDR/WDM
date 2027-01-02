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

// Exercise the extension's registered download listeners and content scripts without a user profile.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../extension/background.js"), "utf8");
const videoSource = fs.readFileSync(path.join(__dirname, "../extension/video.js"), "utf8");
const injectSource = fs.readFileSync(path.join(__dirname, "../extension/inject.js"), "utf8");
const item = { id: 7, state: "in_progress", url: "https://example.invalid/sample.zip" };

function worker(firefox = false) {
    const idle = { addListener() {} };
    let listener;
    let onMessage;
    let onMenuClick;
    const responseHeaders = [];
    const updated = [];
    const capture = { addListener(fn) { listener = fn; } };
    const events = [];
    const chrome = {
        downloads: {
            onDeterminingFilename: firefox ? undefined : capture,
            onCreated: capture,
            cancel(id, cb) { events.push(["cancel", id]); cb(); },
            erase(query, cb) { events.push(["erase", query.id]); cb(); },
        },
        tabs: { onCreated: idle, onRemoved: idle, onUpdated: { addListener(fn) { updated.push(fn); } }, onActivated: idle },
        storage: { local: { get() {} }, onChanged: idle },
        runtime: { onInstalled: idle, onStartup: idle, onMessage: { addListener(fn) { onMessage = fn; } } },
        contextMenus: { onClicked: { addListener(fn) { onMenuClick = fn; } }, removeAll() {} },
        webRequest: { onBeforeRequest: idle, onSendHeaders: idle,
            onHeadersReceived: { addListener(fn) { responseHeaders.push(fn); } } },
    };
    const context = vm.createContext({ chrome, setTimeout() {}, clearTimeout() {}, URL });
    vm.runInContext(source, context);
    const message = (msg, sender) => new Promise((resolve) => onMessage(msg, sender, resolve));
    const clickMenu = (info, tab) => onMenuClick(info, tab);
    return { listener, chrome, context, events, message, clickMenu, responseHeaders, updated };
}

test("a panel notification tolerates a tab with no content script", () => {
    const { chrome, context } = worker();
    let errorRead = false;
    Object.defineProperty(chrome.runtime, "lastError", { get() {
        errorRead = true;
        return { message: "Could not establish connection. Receiving end does not exist." };
    } });
    chrome.tabs.sendMessage = (id, msg, callback) => {
        assert.equal(id, 42);
        assert.equal(msg.wdm, "media_found");
        callback();
    };
    context.pokePanel(42);
    assert.equal(errorRead, true);
});

test("media response filenames preserve literal percents and prefer valid extended names", async () => {
    const { chrome, context, message, responseHeaders } = worker();
    const tab = { id: 42, url: "https://example.invalid/player" };
    const frame = { tab, frameId: 0, url: tab.url };
    chrome.tabs.get = (_, cb) => cb(tab);
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    for (const [i, [header, filename]] of [
        ['filename="100% ready.mp4"', "100% ready.mp4"],
        ['filename="part%20one.mp4"', "part%20one.mp4"],
        ['filename="one;two.mp4"; filename*=UTF-8\'en\'caf%C3%A9.mp4', "café.mp4"],
        ['filename="one;two.mp4"; filename*=UTF-8\'\'bad%XY', "one;two.mp4"],
    ].entries()) {
        const url = "https://example.invalid/stream/" + i;
        for (const cb of responseHeaders) cb({ url, tabId: tab.id, frameId: 0, statusCode: 200,
            responseHeaders: [{ name: "Content-Type", value: "video/mp4" },
                { name: "Content-Disposition", value: "inline; " + header }] });
        assert.equal((await message({ wdm: "panel_state" }, frame)).show, true);
        assert.equal((await message({ wdm: "media_list_for" }, frame)).list.find((m) => m.url === url).filename, filename);
    }
});

test("download handoff scopes the cookie lookup to the actual request hostname", async () => {
    const { chrome, context } = worker();
    context.navigator = { userAgent: "WDM browser fixture" };
    context.updateBadge = () => {};
    const lookups = [];
    chrome.cookies = {
        getAll({ url }, cb) {
            lookups.push(url);
            cb([{ name: "session", value: new URL(url).hostname }]);
        },
    };
    const sent = [];
    context.sendToApp = (msg, cb) => { sent.push(msg); cb({ ok: true }); };
    for (const [url, scope, referrer] of [
        ["https://r1.googlevideo.com/videoplayback", "https://www.youtube.com/"],
        ["https://ytimg.com/image", "https://www.youtube.com/"],
        ["https://video.twimg.com/v.mp4", "https://x.com/", "https://x.com/user/status/1"],
        ["https://v.redd.it/id/HLSPlaylist.m3u8", "https://www.reddit.com/", "https://www.reddit.com/r/videos/comments/x"],
        ["https://x.cdninstagram.com/v.mp4", "https://www.instagram.com/", "https://www.instagram.com/reel/x"],
        ["https://video.fra.fbcdn.net/v.mp4", "https://www.facebook.com/", "https://www.facebook.com/watch/?v=1"],
        ["https://sf16.tiktokcdn.com/v.mp4", "https://www.tiktok.com/", "https://www.tiktok.com/@user/video/1"],
        ["https://static2.dmcdn.net/v.mp4", "https://www.dailymotion.com/", "https://www.dailymotion.com/video/x"],
        ["https://vod-progressive.vimeocdn.com/v.mp4", "https://vimeo.com/", "https://vimeo.com/1"],
        ["https://vd1.vkusercdn.com/v.mp4", "https://vk.com/", "https://vk.com/video1"],
        ["https://vdok.mycdn.me/v.mp4", "https://ok.ru/", "https://ok.ru/video/1"],
        ["https://hugh.cdn.rumble.cloud/v.mp4", "https://rumble.com/", "https://rumble.com/vx.html"],
        ["https://cf-media.sndcdn.com/a.mp3", "https://soundcloud.com/", "https://soundcloud.com/a/b"],
        ["https://playback.media-streaming.soundcloud.cloud/x/playlist.m3u8", "https://soundcloud.com/", "https://soundcloud.com/a/b"],
        ["https://v1.pinimg.com/videos/v.mp4", "https://www.pinterest.com/", "https://www.pinterest.com/pin/1"],
        ["https://player.odycdn.com/v.mp4", "https://odysee.com/", "https://odysee.com/@a/b"],
        ["https://upos-sz-mirrorcosov.bilivideo.com/upgcxcode/v.m4s", "https://www.bilibili.com/", "https://www.bilibili.com/video/BV1test"],
        ["https://upos-hz-mirrorakam.akamaized.net/upgcxcode/v.m4s", "https://www.bilibili.com/", "https://www.bilibili.com/video/BV1test"],
        ["https://unrelated.akamaized.net/v", null, "https://www.bilibili.com/video/BV1test"],
        ["https://sub.googlevideo.com.example.invalid/movie", null],
        ["https://example.invalid/file?next=.googlevideo.com", null],
    ]) {
        assert.equal(await context.handOff({ url, referrer }, { url }), true);
        assert.equal(lookups.at(-1), scope || url);
        assert.equal(sent.at(-1).cookie_url, scope || url);
        assert.equal(sent.at(-1).cookies, "session=" + new URL(scope || url).hostname);
    }
});

test("a failed native manifest fetch retries once through the browser network", async () => {
    const { chrome, context } = worker();
    context.navigator = { userAgent: "WDM manifest browser fixture" };
    chrome.cookies = { getAll(_q, cb) { cb([]); } };
    const manifest = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nv/index.m3u8\n";
    const sent = [];
    context.sendToApp = (req, cb) => {
        sent.push(req);
        if (sent.length === 1) return cb({ ok: false, err: "status code 403" });
        cb({ ok: true, kind: "hls", rows: [{ id: "https://cdn.invalid/final/v/index.m3u8", label: "MP4" }],
            self_contained_renditions: true });
    };
    const fetches = [];
    context.fetch = async (url, opts) => {
        fetches.push([url, opts]);
        return {
            ok: true,
            url: "https://cdn.invalid/final/master.m3u8",
            headers: { get: () => null },
            text: async () => manifest,
        };
    };
    const rows = await new Promise((resolve) => context.ladderFor({
        tabId: 44, frameId: 0, documentId: "doc", url: "https://director.invalid/master.m3u8",
        referer: "https://www.dailymotion.com/video/x",
    }, resolve));
    assert.equal(rows.length, 1);
    assert.equal(sent.length, 2);
    assert.equal(sent[0].body, undefined);
    assert.equal(sent[1].body, manifest);
    assert.equal(sent[1].body_url, "https://cdn.invalid/final/master.m3u8");
    assert.equal(fetches.length, 1);
    assert.equal(fetches[0][0], "https://director.invalid/master.m3u8");
    assert.equal(fetches[0][1].credentials, "include");
});

test("the Instagram probe accepts current boot-data LSD token shapes", () => {
    const cut = (name, next) => {
        const start = injectSource.indexOf(`function ${name}(`);
        const end = injectSource.indexOf(`function ${next}(`, start);
        assert.ok(start >= 0 && end > start, `${name} missing`);
        return injectSource.slice(start, end);
    };
    const instagramLsdToken = vm.runInNewContext(
        `${cut("htmlJsonString", "instagramLsdToken")}\n${cut("instagramLsdToken", "instagramShortcode")}\ninstagramLsdToken`,
        {},
    );
    assert.equal(instagramLsdToken('["LSD",[],{"token":"boot-token"},323]'), "boot-token");
    assert.equal(instagramLsdToken('[\\"LSD\\",[],{\\"token\\":\\"escaped-token\\"},323]'), "escaped-token");
    assert.equal(instagramLsdToken(`['LSD',[],{'token':'quoted-token'},323]`), "quoted-token");
    assert.equal(instagramLsdToken('{"lsd":"direct-token"}'), "direct-token");
    assert.equal(instagramLsdToken("<html></html>"), null);
});

test("site extraction forwards page HTML, cookies and browser identity", async () => {
    const { chrome, context, message } = worker();
    const page = "https://x.com/CaptainAmerica/status/719944021058060289";
    const tab = { id: 43, url: page, title: "Captain America on X" };
    const frame = { tab, frameId: 0, documentId: "doc", url: page };
    context.navigator = { userAgent: "WDM X browser fixture" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    chrome.tabs.get = (_, cb) => cb(tab);
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        assert.equal(id, tab.id);
        assert.equal(msg.wdm, "page_html");
        assert.equal(options.frameId, 0);
        cb({ html: "<html>post</html>" });
    };
    chrome.cookies = {
        getAll({ url }, cb) {
            assert.equal(url, page);
            cb([{ name: "auth_token", value: "secret" }, { name: "ct0", value: "csrf" }]);
        },
    };
    const sent = [];
    context.sendToApp = (req, cb) => {
        sent.push(req);
        assert.equal(req.cmd, "site_media");
        cb({ ok: true, rows: [{ url: "https://video.twimg.com/v.mp4", label: "MP4 720p HD", kind: "mp4", height: 720 }] });
    };
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list[0].url, "https://video.twimg.com/v.mp4");
    assert.equal(sent.length, 1);
    assert.equal(sent[0].page, page);
    assert.equal(sent[0].html, "<html>post</html>");
    assert.equal(sent[0].cookies, "auth_token=secret; ct0=csrf");
    assert.equal(sent[0].cookie_url, page);
    assert.equal(sent[0].user_agent, "WDM X browser fixture");
});

test("a Rumble extraction uses the browser page network proactively", async () => {
    const { chrome, context, message } = worker();
    const page = "https://rumble.com/v7hs16e-cleanest-street-food-in-china.html";
    const tab = { id: 45, url: page, title: "Rumble fixture" };
    const frame = { tab, frameId: 0, documentId: "doc", url: page };
    context.navigator = { userAgent: "WDM Rumble browser fixture" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    chrome.tabs.get = (_, cb) => cb(tab);
    const pageMessages = [];
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        pageMessages.push(msg);
        if (msg.wdm === "page_html") return cb({ html: "<html>rumble watch</html>" });
        if (msg.wdm === "site_probe") {
            assert.equal(msg.site, "rumble");
            return cb({ data: { kind: "rumble_embed", data: { ua: {
                hls: { 360: { url: "https://rumble.com/hls-vod/x/playlist-360.m3u8", meta: { h: 360 } } },
                audio: { 192: { url: "https://hugh.cdn.rumble.cloud/audio.aac", meta: { bitrate: 192 } } },
            } } } });
        }
        cb(null);
    };
    chrome.cookies = { getAll({ url }, cb) { cb([{ name: "rumble", value: new URL(url).hostname }]); } };
    const sent = [];
    context.sendToApp = (req, cb) => {
        if (req.cmd === "media_ladder") return cb({ ok: false, err: "manifest unavailable" });
        sent.push(req);
        assert.equal(req.cmd, "site_media");
        assert.equal(req.probe.kind, "rumble_embed");
        cb({ ok: true, rows: [
            { url: "https://rumble.com/hls-vod/x/playlist-360.m3u8", label: "HLS 360p", kind: "hls", height: 360 },
            { url: "https://hugh.cdn.rumble.cloud/audio.aac", label: "AAC audio 192k", kind: "aac" },
        ] });
    };
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(sent.length, 1);
    assert.deepEqual(pageMessages.map((m) => m.wdm), ["page_html", "site_probe"]);
    assert.ok(list.some((m) => m.url === "https://rumble.com/hls-vod/x/playlist-360.m3u8"));
    assert.ok(list.some((m) => m.url === "https://hugh.cdn.rumble.cloud/audio.aac" && m.mime === "audio/aac"));
});

test("an Instagram extraction can use the page's GraphQL probe", async () => {
    const { chrome, context, message } = worker();
    const page = "https://www.instagram.com/reel/C6kq4auLanf/";
    const tab = { id: 46, url: page, title: "Instagram fixture" };
    const frame = { tab, frameId: 0, documentId: "doc", url: page };
    context.navigator = { userAgent: "WDM Instagram browser fixture" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    chrome.tabs.get = (_, cb) => cb(tab);
    const pageMessages = [];
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        pageMessages.push(msg);
        if (msg.wdm === "page_html") return cb({ html: "<html>empty instagram shell</html>" });
        if (msg.wdm === "site_probe") {
            assert.equal(msg.site, "instagram");
            return cb({ data: { kind: "instagram_media", id: "C6kq4auLanf", data: {
                video_versions: [{ url: "https://cdn.example/reel.mp4", height: 720 }],
            } } });
        }
        cb(null);
    };
    chrome.cookies = { getAll(_q, cb) { cb([]); } };
    const sent = [];
    context.sendToApp = (req, cb) => {
        sent.push(req);
        assert.equal(req.cmd, "site_media");
        assert.equal(req.probe.kind, "instagram_media");
        cb({ ok: true, rows: [{ url: "https://cdn.example/reel.mp4", label: "MP4 720p HD", kind: "mp4", height: 720 }] });
    };
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(sent.length, 1);
    assert.deepEqual(pageMessages.map((m) => m.wdm), ["page_html", "site_probe"]);
    assert.equal(list[0].url, "https://cdn.example/reel.mp4");
});

test("a Dailymotion extraction uses browser metadata proactively", async () => {
    const { chrome, context, message } = worker();
    const page = "https://www.dailymotion.com/video/x5kesuj";
    const tab = { id: 47, url: page, title: "Dailymotion fixture" };
    const frame = { tab, frameId: 0, documentId: "doc", url: page };
    context.navigator = { userAgent: "WDM Dailymotion browser fixture" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    chrome.tabs.get = (_, cb) => cb(tab);
    const pageMessages = [];
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        pageMessages.push(msg);
        if (msg.wdm === "site_probe") {
            assert.equal(msg.site, "dailymotion");
            return cb({ data: { kind: "dailymotion_metadata", id: "x5kesuj", data: {
                qualities: { auto: [{ type: "application/x-mpegURL", url: "https://dm.example/master.m3u8" }] },
            } } });
        }
        cb(null);
    };
    chrome.cookies = { getAll(_q, cb) { cb([]); } };
    const sent = [];
    context.sendToApp = (req, cb) => {
        sent.push(req);
        if (req.cmd === "media_ladder") return cb({ ok: false, err: "director unavailable" });
        assert.equal(req.cmd, "site_media");
        assert.equal(req.probe.kind, "dailymotion_metadata");
        cb({ ok: true, rows: [{ url: "https://dm.example/master.m3u8", label: "HLS stream", kind: "hls" }] });
    };
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(sent.filter((req) => req.cmd === "site_media").length, 1);
    assert.deepEqual(pageMessages.map((m) => m.wdm), ["site_probe"]);
    assert.equal(list[0].url, "https://dm.example/master.m3u8");
});

test("site rows carry a separate audio partner into the paired handoff", async () => {
    const { chrome, context, message } = worker();
    const page = "https://www.bilibili.com/video/BV1test";
    const tab = { id: 44, url: page, title: "Bilibili fixture" };
    const frame = { tab, frameId: 0, documentId: "doc", url: page };
    context.navigator = { userAgent: "WDM Bilibili browser fixture" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    chrome.tabs.get = (_, cb) => cb(tab);
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        if (msg.wdm === "site_probe") {
            assert.equal(msg.site, "bilibili");
            return cb({ data: { kind: "bilibili_playinfo", data: { dash: { video: [], audio: [] } } } });
        }
        cb({ html: "<html>bilibili</html>" });
    };
    chrome.cookies = { getAll({ url }, cb) { cb([{ name: "SESSDATA", value: "session" }]); } };
    const sent = [];
    context.sendToApp = (req, cb) => {
        sent.push(req);
        if (req.cmd === "site_media") {
            assert.equal(req.probe.kind, "bilibili_playinfo");
            return cb({ ok: true, rows: [
            { url: "https://upos.example/video.m4s", label: "MP4 1080p · video only", kind: "mp4", height: 1080,
                audio: "https://upos.example/audio.m4s" },
            { url: "https://upos.example/audio.m4s", label: "M4A audio 128k", kind: "m4a" },
        ] });
        }
        if (req.cmd === "add") return cb({ ok: true, id: 1 });
        cb({ ok: true });
    };
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list[0].audio, "https://upos.example/audio.m4s");
    const reply = await message({ ...list[0], wdm: "download_media", tabId: tab.id, frameId: 0,
        documentId: frame.documentId, referer: page }, {});
    assert.equal(reply.ok, true);
    const add = sent.find((req) => req.cmd === "add");
    assert.equal(add.url, "https://upos.example/video.m4s");
    assert.equal(add.audio, "https://upos.example/audio.m4s");
    assert.equal(add.referer, page);
    assert.equal(add.filename, "Bilibili fixture.mp4");
});

for (const [protocol, mime] of [
    ["hds", "application/f4m"],
    ["hds", "application/vnd.adobe.f4m+xml"],
    ["lumberjack", "application/vnd.lumberjack.manifest"],
]) test(`an extensionless ${mime} response offers original and converted downloads`, async () => {
    const { chrome, context, message, responseHeaders } = worker();
    const tab = { id: 9, title: "Lecture", url: "https://example.invalid/class" };
    const frame = { tab, url: tab.url, frameId: 0 };
    const src = "https://cdn.invalid/play?lecture=1";
    const adds = [];
    chrome.tabs.get = (_, cb) => cb(tab);
    context.getRules = async () => ({});
    context.pageCtx = (_, cb) => cb({});
    context.updateBadge = () => {};
    context.sendToApp = (req, cb) => {
        if (req.cmd === "media_ladder") {
            assert.equal(req.format, "hds");
            cb({ ok: false });
            return;
        }
        assert.equal(req.cmd, "add");
        adds.push(req);
        cb({ ok: true });
    };
    for (const handler of responseHeaders) handler({ url: src, tabId: tab.id, frameId: 0,
        statusCode: 200, type: "xmlhttprequest", responseHeaders: [
            { name: "Content-Type", value: mime + "; charset=utf-8" }
        ] });
    if (protocol === "lumberjack") {
        for (const handler of responseHeaders) handler({ url: "https://cdn.invalid/video/frag(1)",
            tabId: tab.id, frameId: 0, statusCode: 200, type: "xmlhttprequest",
            responseHeaders: [{ name: "Content-Type", value: "video/x-flv" }] });
    }
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list.length, 2);
    for (const { url, variant, filename } of list) {
        await message({ wdm: "video_dl", src: url, variant, filename }, frame);
    }
    assert.ok(adds.some((r) => r.url === src && r.variant === `wdm:${protocol}-flv` && r.filename === "Lecture.flv"));
    assert.ok(adds.some((r) => r.url === src && r.variant === `wdm:${protocol}-mp4` && r.filename === "Lecture.mp4"));
});

test("an HDS audio language stays attached to the selected output", async () => {
    const { chrome, context, message, responseHeaders } = worker();
    const tab = { id: 10, title: "Broadcast", url: "https://example.invalid/player" };
    const frame = { tab, url: tab.url, frameId: 0 };
    const src = "https://cdn.invalid/view?id=1";
    const adds = [];
    chrome.tabs.get = (_, cb) => cb(tab);
    context.getRules = async () => ({});
    context.pageCtx = (_, cb) => cb({});
    context.updateBadge = () => {};
    context.sendToApp = (req, cb) => {
        if (req.cmd === "media_ladder") {
            assert.equal(req.format, "hds");
            cb({ ok: true, kind: "hds", rows: [
                { id: "wdm:hds-flv", label: "Adobe HDS stream", extension: "flv" },
                { id: "wdm:hds-mp4:audio=es", label: "MP4 · Spanish", extension: "mp4" },
                { id: "wdm:hds-mp4:audio=es:codec=mp3", label: "MP4 · Spanish (MP3)", extension: "mp4" },
                { id: "wdm:hds-flv:audio=de", label: "FLV · German", extension: "flv" },
            ] });
        } else {
            assert.equal(req.cmd, "add");
            adds.push(req);
            cb({ ok: true });
        }
    };
    for (const handler of responseHeaders) handler({ url: src, tabId: tab.id, frameId: 0,
        statusCode: 200, type: "xmlhttprequest",
        responseHeaders: [{ name: "Content-Type", value: "application/f4m" }] });
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list.length, 4);
    const picked = list.find((row) => row.label === "MP4 · Spanish (MP3)");
    assert.equal(picked.filename, ".mp4");
    await message({ wdm: "video_dl", src: picked.url, variant: picked.variant,
        filename: picked.filename }, frame);
    assert.equal(adds[0].variant, "wdm:hds-mp4:audio=es:codec=mp3");
    assert.equal(adds[0].filename, "Broadcast.mp4");
});

test("MyCDN and VK byte-range captures resolve to one download per file", async () => {
    const { chrome, context, message, responseHeaders } = worker();
    const tab = { id: 41, title: "Video", url: "https://example.invalid/player" };
    const frame = { tab, url: tab.url, frameId: 0 };
    chrome.tabs.get = (_, cb) => cb(tab);
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    const sources = [
        "https://video.mycdn.me/movie.mp4?token=test",
        "https://video.vkuser.net/movie.mp4?token=test",
    ];
    for (const source of sources) {
        for (const bytes of ["0-1023", "1024-2047"]) {
            for (const handler of responseHeaders) handler({ url: source + "&bytes=" + bytes,
                tabId: tab.id, frameId: 0, statusCode: 206, type: "xmlhttprequest",
                responseHeaders: [{ name: "Content-Type", value: "video/mp4" }] });
        }
    }
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.deepEqual(Array.from(list, ({ url }) => url).sort(), sources.slice().sort());
});

test("local player rules resolve relative URLs only on the configured frame hostname", () => {
    const video = fs.readFileSync(path.join(__dirname, "../extension/video.js"), "utf8");
    for (const [hostname, protectedPlayer, expected] of [
        ["school.invalid", false, ["https://school.invalid/path/media?id=4"]],
        ["other.school.invalid", false, []], ["school.invalid", true, []],
    ]) {
        const messages = [];
        const listeners = {};
        const player = { tagName: "VIDEO", baseURI: "https://" + hostname + "/path/lesson",
            mediaKeys: protectedPlayer ? {} : null, querySelectorAll: () => [],
            getAttribute: (key) => key === "data-lecture" ? "media?id=4" : null };
        const settings = { mediaSiteRules: { "school.invalid": { "data-lecture": "video/mp4" } } };
        const chrome = {
            runtime: { id: "wdm", sendMessage(msg) { messages.push(msg); }, onMessage: { addListener() {} } },
            storage: { local: { get(defaults, cb) { cb({ ...defaults, rules: settings }); } },
                onChanged: { addListener() {} } },
        };
        const document = { addEventListener(name, cb) { listeners[name] = cb; },
            querySelector: () => null, querySelectorAll: () => [] };
        vm.runInNewContext(video, { chrome, document, window: {}, location: { hostname }, URL,
            addEventListener() {}, setTimeout() {} });
        listeners.mouseover({ target: player });
        const request = messages.find((m) => m.wdm === "panel_state");
        assert.deepEqual(Array.from(request.sources, (row) => row.url), expected);
        if (expected.length) assert.equal(request.sources[0].mime, "video/mp4");
    }
});

test("two players in one document show their own declared alternatives", async () => {
    const { context, message } = worker();
    const frame = { tab: { id: 15, url: "https://school.invalid/lesson" }, frameId: 0, documentId: "players" };
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    const one = { url: "https://cdn.invalid/lesson-one.mp4", mime: "video/mp4" };
    const two = { url: "https://cdn.invalid/lesson-two.mp4", mime: "video/mp4" };
    for (const player of [one, two, one]) {
        const reply = await message({ wdm: "media_list_for", sources: [player] }, frame);
        assert.deepEqual(Array.from(reply.list, (row) => row.url), [player.url]);
    }
    assert.equal((await message({ wdm: "media_list_for", sources: [] }, frame)).list.length, 0);
});

test("a protected DASH stream obeys panel settings only in the document that captured it", async () => {
    const { context, chrome, message, updated } = worker();
    const url = "https://cdn.invalid/movie.mpd";
    const tab = { id: 43, url: "https://example.invalid/one" };
    const frame = { tab, frameId: 0, documentId: "one", url: tab.url };
    let enabled = false;
    context.getRules = async () => ({ panel: { show_protected: enabled } });
    context.pageCtx = (_, cb) => cb({});
    context.refreshUnhideMenu = context.updateBadge = () => {};
    context.sendToApp = (req, cb) => {
        assert.equal(req.cmd, "media_ladder");
        cb(req.body === "protected fixture"
            ? { ok: false, protected: true } : { ok: true, rows: [{ id: "v", label: "MP4" }] });
    };
    chrome.tabs.get = (_, cb) => cb(tab);
    const sniff = (f, body) => message({ wdm: "sniffed", url, kind: "manifest", mime: "application/dash+xml", body }, f);
    const panel = (f) => message({ wdm: "panel_state" }, f);
    for (const cb of updated) cb(tab.id, { url: tab.url });
    await sniff(frame, "protected fixture");
    assert.equal((await panel(frame)).show, false);
    assert.equal((await message({ wdm: "media_list_for" }, frame)).list.length, 0);
    enabled = true;
    assert.equal((await panel(frame)).protected, true);
    assert.equal((await message({ wdm: "video_dl", src: url, variant: "v" }, frame)).ok, false);
    assert.equal((await message({ wdm: "download_media", tabId: tab.id, frameId: 0,
        documentId: frame.documentId, referer: tab.url, url, variant: "v" }, {})).ok, false);
    const other = { ...frame, frameId: 1, documentId: "sibling" };
    assert.equal((await panel(other)).show, false);
    await sniff(other, "clear fixture");
    assert.equal((await panel(other)).count, 1);
    tab.url = "https://example.invalid/two";
    for (const cb of updated) cb(tab.id, { url: tab.url });
    const next = { ...frame, url: tab.url, documentId: "two" };
    assert.equal((await panel(next)).show, false);
    await sniff(next, "clear fixture");
    const state = await panel(next);
    assert.equal(state.show, true);
    assert.equal(state.protected, false);
});

test("numbered TS files, HLS segments and clear alternatives stay distinct in the player", async () => {
    const { context, message } = worker();
    context.getRules = async () => ({});
    context.pageCtx = (_, cb) => cb({});
    context.updateBadge = () => {};
    const frame = { tab: { id: 24, url: "https://school.invalid/player" }, frameId: 0, documentId: "one" };
    const base = "https://cdn.invalid/";
    const sniff = (file, mime, body) => message({ wdm: "sniffed", url: base + file, mime,
        kind: body ? "manifest" : "media", body }, frame);
    const menu = (sources) => message({ wdm: "media_list_for", sources }, frame);
    context.sendToApp = (req, cb) => {
        assert.equal(req.cmd, "media_ladder");
        if (req.url.endsWith("protected.mpd")) return cb({ protected: true });
        cb({ ok: true, rows: [{ id: req.url, label: "HLS stream" }, { id: "wdm:hls-original-ts", label: "MPEG-TS (original)" }] });
    };
    await sniff("lesson1.ts", "video/mp2t");
    await sniff("piece1.ts", "video/mp2t");
    assert.deepEqual(Array.from((await menu()).list, (r) => r.url).sort(), [base+"lesson1.ts", base+"piece1.ts"]);
    await sniff("playlist.php", "application/vnd.apple.mpegurl", "#EXTM3U\n#EXTINF:2,\npiece1.ts\n#EXT-X-ENDLIST");
    await sniff("protected.mpd", "application/dash+xml", "<MPD/>");
    const { list, protected: blocked } = await menu([{ url: base+"alternate.mp4", mime: "video/mp4" }]);
    assert.equal(blocked, true);
    assert.equal((await message({ wdm: "video_dl", src: base+"playlist.php", variant: base+"protected.mpd" }, frame)).ok, false);
    await sniff("playlist.php", "application/vnd.apple.mpegurl", "#EXTM3U\n#EXTINF:2,\npiece2.ts");
    assert.ok(!(await menu()).list.some((row) => row.url === base+"piece1.ts"));
    assert.ok(list.some((m) => m.url === base+"alternate.mp4"));
    assert.ok(list.some((m) => m.url === base+"lesson1.ts"));
    assert.ok(list.some((m) => m.variant === "wdm:hls-original-ts" && m.filename === ".ts"));
    assert.ok(!list.some((m) => /piece1\.ts|protected\.mpd/.test(m.url)));
});

test("an audio-only HLS playlist is offered and handed off as M4A", async () => {
    const { context, message } = worker();
    context.getRules = async () => ({});
    context.pageCtx = (_, cb) => cb({});
    context.updateBadge = () => {};
    const adds = [];
    context.sendToApp = (req, cb) => {
        if (req.cmd === "add") { adds.push(req); return cb({ ok: true, id: 1 }); }
        assert.equal(req.cmd, "media_ladder");
        cb({ ok: true, rows: [{ id: req.url, label: "M4A audio", audio_only: true }] });
    };
    const url = "https://cdn.invalid/aac_160k/playlist.m3u8";
    const frame = { tab: { id: 25, url: "https://music.invalid/track", title: "Track" }, frameId: 0, documentId: "one", url: "https://music.invalid/track" };
    await message({ wdm: "sniffed", url, mime: "application/vnd.apple.mpegurl", kind: "manifest",
        body: "#EXTM3U\n#EXTINF:10,\ndata0.m4s\n#EXT-X-ENDLIST" }, frame);
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list[0].audioOnly, true);
    assert.equal(list[0].filename, ".m4a");
    assert.equal((await message({ wdm: "video_dl", src: url, variant: url, filename: list[0].filename }, frame)).ok, true);
    assert.equal(adds[0].filename, "Track.m4a");
});

test("an embedded YouTube player and the toolbar offer and pair the same MP4 tracks", async () => {
    const { context, chrome, message } = worker();
    context.getRules = async () => ({});
    context.pageCtx = (_url, cb) => cb({});
    const adds = [];
    context.sendToApp = (msg, cb) => { adds.push(msg); cb({ ok: true }); };
    context.updateBadge = () => {};
    const tab = { id: 8, title: "Lesson", url: "https://school.invalid/lesson" };
    const id = "Lesson12345";
    const frame = { tab, frameId: 4, documentId: "player", url: "https://www.youtube.com/embed/" + id };
    chrome.tabs.get = (_id, cb) => cb(tab);
    chrome.scripting = { executeScript: async () => [
        { frameId: 0, result: tab.url }, { ...frame, result: frame.url },
    ] };
    const video = "https://cdn.googlevideo.com/videoplayback?itag=137&mime=video%2Fmp4";
    const audio = "https://cdn.googlevideo.com/videoplayback?itag=140&mime=audio%2Fmp4";
    await message({ wdm: "sniffed", kind: "yt_player", videoId: id, data: { streamingData: {
        adaptiveFormats: [{ itag: 137, url: video, mimeType: "video/mp4", qualityLabel: "1080p" },
            { itag: 140, url: audio, mimeType: "audio/mp4" }],
    } } }, frame);
    assert.equal((await message({ wdm: "panel_state" }, frame)).show, true);
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.deepEqual(Array.from(list, (m) => m.url), [video, audio]);
    assert.deepEqual(Array.from(list, (m) => [m.height, m.audioOnly]), [[1080, false], [0, true]]);
    const result = await message({ wdm: "video_dl", src: list[0].url, page: frame.url }, frame);
    assert.equal(result.ok, true);
    assert.equal(adds.length, 1);
    assert.deepEqual([adds[0].cmd, adds[0].url, adds[0].audio, adds[0].filename, adds[0].referer, adds[0].yt_vid],
        ["add", video, audio, "Lesson.mp4", frame.url, id]);
    const toolbar = (await message({ wdm: "media_list", tabId: tab.id }, {})).list;
    assert.deepEqual(Array.from(toolbar, (m) => [m.url, m.frameId]), [[video, 4], [audio, 4]]);
    await message({ ...toolbar[0], wdm: "download_media", tabId: tab.id }, {});
    assert.deepEqual(adds[1], adds[0]);
});

test("YouTube keeps progressive and caption choices while resolving adaptive tracks", async () => {
    const { context, chrome, message } = worker();
    const id = "Lesson12345";
    const page = `https://www.youtube.com/watch?v=${id}`;
    const frame = { tab: { id: 27, url: page }, frameId: 0, documentId: "first", url: page };
    const url = (itag, mime) => `https://cdn.googlevideo.com/videoplayback?itag=${itag}&mime=${encodeURIComponent(mime)}`;
    const progressive = { itag: 18, url: url(18, "video/mp4"), mimeType: "video/mp4" };
    const video = { itag: 137, url: url(137, "video/mp4"), mimeType: "video/mp4", qualityLabel: "1080p" };
    const audio = { itag: 140, url: url(140, "audio/mp4"), mimeType: "audio/mp4" };
    const caption = "https://www.youtube.com/api/timedtext?lang=en";
    const pageData = {
        streamingData: { formats: [progressive], adaptiveFormats: [{ ...video, url: undefined }] },
        captions: { playerCaptionsTracklistRenderer: { captionTracks: [{ baseUrl: caption, languageCode: "en" }] } },
    };
    let probes = 0;
    let native = 0;
    const adds = [];
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.pageCtx = (_, cb) => cb({});
    chrome.tabs.sendMessage = (_, msg, __, cb) => {
        assert.equal(msg.videoId, id);
        probes++;
        cb({ data: { streamingData: { formats: [progressive] } } });
    };
    context.sendToApp = (req, cb) => {
        if (req.cmd === "yt_formats") {
            assert.equal(req.video_id, id);
            native++;
            if (native > 1) return cb({ ok: false });
            return cb({ ok: true, data: { streamingData: { adaptiveFormats: [video, audio] } } });
        }
        adds.push(req);
        cb({ ok: true });
    };
    await message({ wdm: "sniffed", kind: "yt_player", videoId: id, data: pageData }, frame);
    const listFor = (sender) => message({ wdm: "media_list_for" }, sender);
    const { list } = await listFor(frame);
    assert.deepEqual(Array.from(list, (m) => m.url), [video.url, progressive.url, audio.url, caption + "&fmt=vtt"]);
    assert.equal((await message({ wdm: "video_dl", src: video.url }, frame)).ok, true);
    assert.equal(adds[0].audio, audio.url);
    assert.equal(probes, 1);
    assert.equal(native, 1);

    // A new document watching the same video has its own response and cache.
    const next = { ...frame, documentId: "second" };
    assert.deepEqual(Array.from((await listFor(next)).list, (m) => m.url), [progressive.url]);
    assert.deepEqual(Array.from((await listFor(next)).list, (m) => m.url), [progressive.url]);
    assert.equal(probes, 2);
    assert.equal(native, 2);
});

test("YouTube pairs the highest bitrate of compatible default audio tracks", async () => {
    const { context, message } = worker();
    const id = "Lesson12345";
    const page = `https://www.youtube.com/watch?v=${id}`;
    const frame = { tab: { id: 30, url: page }, frameId: 0, documentId: "audio", url: page };
    const video = "https://cdn.googlevideo.com/videoplayback?itag=137&mime=video%2Fmp4";
    const audio = (itag, name, options = {}) => ({ itag, mimeType: "audio/mp4", ...options,
        url: `https://cdn.googlevideo.com/videoplayback?itag=${itag}&mime=audio%2Fmp4&name=${name}` });
    const lower = audio(599, "low");
    const best = audio(140, "default", { averageBitrate: 128000 });
    const dubbed = audio(141, "dubbed", { audioTrack: { audioIsDefault: false, displayName: "Spanish" } });
    const drc = audio(141, "drc", { isDrc: true });
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.pageCtx = (_, cb) => cb({});
    const adds = [];
    context.sendToApp = (req, cb) => { adds.push(req); cb({ ok: true }); };
    await message({ wdm: "sniffed", kind: "yt_player", videoId: id, data: { streamingData: {
        adaptiveFormats: [{ itag: 137, url: video, mimeType: "video/mp4" }, lower, best, dubbed, drc],
    } } }, frame);
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.match(list.find((m) => m.url === best.url).label, /128 kbps/);
    assert.match(list.find((m) => m.url === lower.url).label, /30 kbps/);
    assert.equal((await message({ wdm: "video_dl", src: video }, frame)).ok, true);
    assert.equal(adds[0].audio, best.url);
});


test("YouTube offers captured SABR formats with typed, document-scoped downloads", async () => {
    const { context, chrome, message, clickMenu, responseHeaders } = worker();
    const id = "Lesson12345";
    const page = "https://www.youtube.com/watch?v=" + id;
    const tab = { id: 31, url: page, title: "Lesson - YouTube" };
    const frame = { tab, url: page, frameId: 0, documentId: "sabr-player" };
    const base = "https://media.googlevideo.com/videoplayback?sabr=1&id=resource&c=WEB&cver=2.1";
    const endpoint = base + "&rn=2";
    const video = { itag: 136, lastModified: "170000000001", mimeType: "video/mp4", height: 720 };
    const audio = { itag: 140, lastModified: "170000000002", mimeType: "audio/mp4" };
    const protectedVideo = { ...video, itag: 298, drmFamilies: ["WIDEVINE"] };
    const adds = [];
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.pageCtx = (_, cb) => cb({ cookies: "SID=1", cookie_url: "https://www.youtube.com/", user_agent: "fixture UA" });
    chrome.tabs.get = (_, cb) => cb(tab);
    chrome.tabs.sendMessage = (_, __, ___, cb) => cb({ data: {} });
    chrome.scripting = { executeScript: async () => [{ frameId: 0, documentId: frame.documentId, result: page }] };
    context.sendToApp = (req, cb) => {
        if (req.cmd === "yt_formats") return cb({ ok: false });
        adds.push(req);
        cb({ ok: true, id: 8 });
    };
    await message({ wdm: "sniffed", kind: "yt_player", videoId: id, data: {
        sabrConfig: "AQID", streamingData: { serverAbrStreamingUrl: base, adaptiveFormats: [video, audio, protectedVideo] },
    } }, frame);
    const observe = (statusCode, url) => {
        for (const receive of responseHeaders) receive({ url, statusCode, tabId: tab.id,
            frameId: 0, documentId: frame.documentId,
            responseHeaders: [{ name: "Content-Type", value: "application/vnd.yt-ump" }] });
    };
    const listFor = (sender) => message({ wdm: "media_list_for" }, sender);
    observe(403, endpoint);
    assert.equal((await listFor(frame)).list.length, 0);
    observe(200, endpoint.replace("id=resource", "id=other-resource"));
    assert.equal((await listFor(frame)).list.length, 0);
    observe(200, endpoint);
    const list = (await listFor(frame)).list;
    assert.deepEqual(Array.from(list, (row) => row.itag), [136, 140]);
    assert.ok(list.every((row) => !row.sabr && !row.sabrFormat));
    const pick = { wdm: "video_dl", src: endpoint, variant: list[0].variant };
    assert.equal((await message(pick, frame)).ok, true);
    assert.equal(adds[0].url, endpoint);
    assert.equal(adds[0].filename, "Lesson.mp4");
    assert.equal(adds[0].sabr.config, "AQID");
    assert.equal(adds[0].sabr.video.itag, 136);
    assert.equal(adds[0].sabr.audio.itag, 140);
    assert.equal(adds[0].cookies, "SID=1");
    assert.equal(adds[0].cookie_url, "https://www.youtube.com/");
    assert.equal(adds[0].user_agent, "fixture UA");
    const next = { ...frame, documentId: "other-document" };
    assert.equal((await message(pick, next)).ok, false);
    assert.equal(adds.length, 1);
    clickMenu({ menuItemId: "wdm-video", pageUrl: page, frameId: 0 }, tab);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(adds[1], adds[0]);
});

test("YouTube expands a manifest when no direct adaptive pair is available", async () => {
    const { context, message } = worker();
    const id = "Lesson12345";
    const page = `https://www.youtube.com/watch?v=${id}`;
    const frame = { tab: { id: 28, url: page }, frameId: 0, documentId: "live", url: page };
    const manifest = "https://manifest.googlevideo.com/api/manifest/dash";
    const segment = "https://cdn.googlevideo.com/videoplayback?itag=137";
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.pageCtx = (_, cb) => cb({});
    context.sendToApp = (req, cb) => {
        assert.equal(req.cmd, "media_ladder");
        assert.equal(req.url, manifest);
        cb({ ok: true, kind: "dash", rows: [{ id: "137", label: "1080p", height: 1080 }] });
    };
    await message({ wdm: "sniffed", kind: "yt_player", videoId: id, data: {
        videoDetails: { isLive: true }, streamingData: { dashManifestUrl: manifest, formats: [
            { itag: 137, url: segment, mimeType: "video/mp4" },
        ] },
    } }, frame);
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.deepEqual(Array.from(list, (row) => [row.url, row.variant, row.height]), [[manifest, "137", 1080]]);
});

test("YouTube can use a captured manifest alongside the progressive link", async () => {
    const { context, chrome, message, clickMenu, responseHeaders } = worker();
    const id = "Lesson12345";
    const page = `https://www.youtube.com/watch?v=${id}`;
    const frame = { tab: { id: 29, url: page }, frameId: 0, documentId: "manifests", url: page };
    const manifest = "https://manifest.googlevideo.com/api/manifest/hls_variant";
    const fragment = "https://cdn.googlevideo.com/videoplayback?itag=137&range=8-15";
    const progressive = "https://cdn.googlevideo.com/videoplayback?itag=18";
    const audio = "https://cdn.googlevideo.com/videoplayback?itag=140&mime=audio%2Fmp4";
    const mime = "application/vnd.apple.mpegurl";
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.pageCtx = (_, cb) => cb({});
    chrome.tabs.get = (_, cb) => cb(frame.tab);
    chrome.tabs.sendMessage = (_, __, ___, cb) => cb({ data: { streamingData: {
        formats: [{ itag: 18, mimeType: "video/mp4", url: progressive }],
        adaptiveFormats: [{ itag: 140, mimeType: "audio/mp4", url: audio }],
    } } });
    const manifestBodies = [];
    const adds = [];
    context.sendToApp = (req, cb) => {
        if (req.cmd === "yt_formats") return cb({ ok: false });
        if (req.cmd === "add") { adds.push(req); return cb({ ok: true }); }
        assert.equal(req.cmd, "media_ladder");
        assert.equal(req.url, manifest);
        manifestBodies.push(req.body);
        if (!req.body) return cb({ ok: false });
        cb({ ok: true, kind: "hls", rows: [{ id: "https://manifest.googlevideo.com/720p.m3u8", label: "720p", height: 720 }] });
    };
    for (const receive of responseHeaders) {
        for (const [url, statusCode, type] of [[fragment, 206, "video/mp4"], [manifest, 200, mime]]) {
            receive({ url, tabId: frame.tab.id, frameId: 0, documentId: frame.documentId, statusCode,
                responseHeaders: [{ name: "Content-Type", value: type }] });
        }
    }
    const urls = async () => Array.from((await message({ wdm: "media_list_for" }, frame)).list, (row) => row.url);
    assert.deepEqual(await urls(), [progressive, manifest, audio]);
    assert.equal((await message({ wdm: "video_dl", src: manifest }, frame)).ok, true);
    assert.equal(adds[0].url, manifest);
    assert.equal(adds[0].audio, undefined);
    const body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1200\n/720p.m3u8";
    await message({ wdm: "sniffed", kind: "manifest", url: manifest, mime, body }, frame);
    assert.deepEqual(await urls(), [manifest, progressive, audio]);
    assert.deepEqual(manifestBodies, [undefined, undefined, body]);
    clickMenu({ menuItemId: "wdm-video", pageUrl: page, frameId: 0, documentId: frame.documentId }, frame.tab);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual([adds[1].url, adds[1].variant, adds[1].audio],
        [manifest, "https://manifest.googlevideo.com/720p.m3u8", undefined]);
});

test("two player frames keep their own media while the toolbar lists each URL once", async () => {
    const { context, chrome, message } = worker();
    context.getRules = async () => ({});
    const tab = { id: 9, url: "https://school.invalid/page" };
    chrome.tabs.get = (_id, cb) => cb(tab);
    const urls = ["a", "b", "shared"].map((name) => "https://cdn.invalid/" + name + ".mp4");
    for (const [frameId, names] of [[1, [0, 2]], [2, [1, 2]]]) {
        const frame = { tab, frameId, documentId: "document" + frameId, url: tab.url + frameId };
        for (const index of names) {
            await message({ wdm: "sniffed", url: urls[index], mime: "video/mp4" }, frame);
        }
    }
    const rows = await message({ wdm: "media_list_for" }, { tab, frameId: 2, url: tab.url + "2" });
    assert.deepEqual(Array.from(rows.list, (m) => m.url).sort(), [urls[1], urls[2]]);
    const all = await message({ wdm: "media_list", tabId: tab.id }, {});
    assert.deepEqual(Array.from(all.list, (m) => m.url).sort(), urls);
    chrome.scripting = { executeScript: async () => [
        { frameId: 0, result: tab.url },
        { frameId: 1, documentId: "replacement", result: tab.url + "new" },
        { frameId: 2, documentId: "document2", result: tab.url + "2" },
    ] };
    const current = (await message({ wdm: "media_list", tabId: tab.id }, {})).list;
    assert.deepEqual(Array.from(current, (m) => m.url).sort(), [urls[1], urls[2]]);
    assert.ok(current.every((m) => m.referer === tab.url + "2"));
});

test("HLS panel downloads a lone rendition and uses the master's named quality when also seen", async () => {
    const { context, chrome, message, responseHeaders } = worker();
    context.getRules = async () => ({});
    context.pageCtx = (_url, cb) => cb({});
    context.updateBadge = () => {};
    const tab = { id: 12, title: "Lesson", url: "https://school.invalid/lesson" };
    chrome.tabs.get = (_id, cb) => cb(tab);
    const frame = { tab, url: tab.url, frameId: 0 };
    const single = "https://cdn.invalid/video/play.php?quality=720";
    const master = "https://cdn.invalid/video/master.m3u8";
    const adds = [];
    context.sendToApp = (request, cb) => {
        if (request.cmd === "add") { adds.push(request); return cb({ ok: true }); }
        assert.equal(request.cmd, "media_ladder");
        const label = request.url === master ? "MP4 720p HD" : "HLS stream";
        const rows = [{ id: single, label, height: request.url === master ? 720 : 0 }];
        if (request.url !== master) rows.push({ id: "wdm:hls-original-ts", label: "MPEG-TS (original)" });
        cb({ ok: true, kind: "hls", self_contained_renditions: request.url === master, rows });
    };
    const sniff = (url) => message({ wdm: "sniffed", url, mime: "application/vnd.apple.mpegurl" }, frame);
    for (const handler of responseHeaders) handler({
        url: single, tabId: tab.id, frameId: frame.frameId, statusCode: 200, type: "xmlhttprequest",
        responseHeaders: [{ name: "Content-Type", value: "application/vnd.apple.mpegurl" }],
    });
    const menu = () => message({ wdm: "media_list_for" }, frame);
    const standalone = (await menu()).list;
    assert.equal(standalone.length, 2);
    const { url, variant, filename } = standalone.find((m) => m.variant === single);
    await message({ wdm: "video_dl", src: url, variant, filename }, frame);
    assert.deepEqual([adds[0].url, adds[0].variant, adds[0].filename], [single, single, "Lesson.mp4"]);
    await sniff(master);
    const combined = (await menu()).list;
    assert.deepEqual(Array.from(combined, (m) => [m.url, m.variant, m.label]).sort(),
        [[master, single, "MP4 720p HD"], [single, "wdm:hls-original-ts", "MPEG-TS (original) 720p"]].sort());
    const rendition = combined.find((m) => m.url === master);
    await message({ wdm: "video_dl", src: rendition.url, variant: rendition.variant,
        filename: rendition.filename, selfContained: rendition.selfContained,
        audioRendition: rendition.audioRendition, subtitle: rendition.subtitle }, frame);
    assert.deepEqual([adds[1].url, adds[1].variant, adds[1].filename], [single, undefined, "Lesson.mp4"]);
});

test("HLS Matroska and MPEG-TS with AAC retain the master playlist", async () => {
    const { context, chrome, message } = worker();
    context.getRules = async () => ({});
    context.pageCtx = (_url, cb) => cb({});
    context.updateBadge = () => {};
    const tab = { id: 17, title: "Music", url: "https://school.invalid/music" };
    chrome.tabs.get = (_id, cb) => cb(tab);
    const frame = { tab, url: tab.url, frameId: 0 };
    const master = "https://cdn.invalid/master.m3u8";
    const child = "https://cdn.invalid/video.m3u8";
    const audio = "https://cdn.invalid/audio.m3u8";
    const adds = [];
    context.sendToApp = (request, cb) => {
        if (request.cmd === "add") { adds.push(request); return cb({ ok: true }); }
        assert.equal(request.cmd, "media_ladder");
        const rows = request.url === master
            ? [{ id: child, label: "MP4 720p HD", height: 720, audio_rendition: audio }]
            : [{ id: child, label: "HLS stream" }, { id: "wdm:hls-original-ts", label: "MPEG-TS (original)" },
                { id: "wdm:hls-mkv", label: "Matroska (MKV)" }];
        if (request.url === audio) return cb({ ok: true, kind: "hls", packed_aac: true, rows: [{ id: audio, label: "HLS audio" }] });
        cb({ ok: true, kind: "hls", self_contained_renditions: false, rows });
    };
    for (const url of [master, child]) {
        await message({ wdm: "sniffed", url, mime: "application/vnd.apple.mpegurl" }, frame);
    }
    const { list } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(list.length, 2);
    const row = list.find((item) => item.variant === "wdm:hls-mkv:" + child);
    assert.equal(row.url, master);
    assert.equal(row.label, "Matroska (MKV) 720p");
    assert.equal((await message({ wdm: "video_dl", src: row.url, variant: row.variant, filename: row.filename }, frame)).ok, true);
    assert.deepEqual([adds[0].url, adds[0].variant, adds[0].filename], [master, row.variant, "Music.mkv"]);
    await message({ wdm: "sniffed", url: audio, mime: "application/vnd.apple.mpegurl" }, frame);
    const { list: withAac } = await message({ wdm: "media_list_for" }, frame);
    const transport = withAac.find((item) => item.variant === "wdm:hls-ts-aac:" + child);
    assert.equal(transport.url, master);
    assert.equal(transport.label, "MPEG-TS + AAC 720p");
    assert.equal((await message({ wdm: "video_dl", src: transport.url, variant: transport.variant, filename: transport.filename }, frame)).ok, true);
    assert.deepEqual([adds[1].url, adds[1].variant, adds[1].filename], [master, transport.variant, "Music.ts"]);
});

test("an HLS master with protection metadata offers only its clear child renditions", async () => {
    const { chrome, context, message } = worker();
    const tab = { id: 19, title: "Mixed tracks", url: "https://player.vimeo.com/video/123" };
    const frame = { tab, url: tab.url, frameId: 0, documentId: "player" };
    const master = "https://cdn.invalid/playlist.m3u8?pssh=metadata";
    const locked = "https://cdn.invalid/high.m3u8", clear = "https://cdn.invalid/low.m3u8";
    const caption = "https://cdn.invalid/subs.m3u8", captionsOnly = master + "&captions=1";
    const init = "https://cdn.invalid/segment.mp4?sid=1&st=initial";
    const checks = [], adds = [];
    chrome.tabs.get = (_, cb) => cb(tab);
    context.getRules = async () => ({});
    context.pageCtx = (_, cb) => cb({});
    context.updateBadge = () => {};
    context.sendToApp = (req, cb) => {
        if (req.cmd === "site_media") return cb({ ok: true, rows: [] });
        if (req.cmd === "add") { adds.push(req); return cb({ ok: true }); }
        assert.equal(req.cmd, "media_ladder");
        checks.push(req.url);
        if (req.url === locked) return cb({ protected: true, kind: "hls", rows: [] });
        if (req.url === captionsOnly) return cb({ ok: true, kind: "hls", rows: [
            { id: locked, label: "Video" }, { id: caption, label: "VTT EN", subtitle: true, lang: "en" },
        ] });
        const urls = req.url === master ? [locked, clear] : [clear];
        cb({ ok: true, kind: "hls", rows: urls.map((id) => ({ id, label: "HLS stream" })) });
    };
    await message({ wdm: "sniffed", url: master, mime: "application/vnd.apple.mpegurl" }, frame);
    await message({ wdm: "sniffed", url: init, mime: "video/mp4" }, frame);
    const { list, protected: blocked } = await message({ wdm: "media_list_for" }, frame);
    assert.equal(blocked, true);
    assert.deepEqual(Array.from(list, (row) => row.variant), [clear]);
    assert.deepEqual(checks.sort(), [master, clear, locked].sort());
    const pick = (variant) => message({ wdm: "video_dl", src: master, page: tab.url, variant }, frame);
    assert.equal((await pick(locked)).ok, false);
    assert.equal((await pick(clear)).ok, true);
    assert.deepEqual(adds.map((req) => req.variant), [clear]);
    const second = { ...frame, frameId: 2, documentId: "captions" };
    await message({ wdm: "sniffed", url: captionsOnly, mime: "application/vnd.apple.mpegurl" }, second);
    const state = await message({ wdm: "panel_state" }, second);
    assert.equal(state.subtitlesOnly, true);
    assert.equal(state.count, 1);
    assert.equal((await message({ wdm: "media_list_for" }, second)).list[0].variant, caption);
});

for (const firefox of [false, true]) {
    test(`${firefox ? "Firefox" : "Chromium"} leaves blob downloads to the browser without a notice`, async () => {
        const { listener, chrome, context, events } = worker(firefox);
        chrome.storage.local.get = (defaults, cb) => cb(defaults);
        chrome.downloads.pause = (id) => events.push(["pause", id]);
        context.getRules = async () => ({ capture: true, types: new Set(["pdf"]), excludes: [] });
        context.isExcluded = () => false;
        context.sendToApp = (msg) => events.push([msg.cmd]);
        context.handOff = async () => { events.push(["handoff"]); return true; };
        listener({ ...item, url: "blob:https://example.invalid/sample", filename: "sample.pdf", mime: "application/pdf" },
            (...args) => events.push(["suggest", ...args]));
        await new Promise(setImmediate);
        assert.deepEqual(events, firefox ? [] : [["suggest"]]);
    });
}

for (const scenario of ["excluded", "offline", "rejected", "accepted", "already complete"]) {
    test("Chromium filename callback when " + scenario, async () => {
        const { listener, context, chrome, events } = worker();
        context.shouldTake = async () => ({ take: scenario !== "excluded" });
        context.handOff = async () => {
            events.push(["handoff"]);
            if (scenario === "offline") throw Error("native endpoint disconnected");
            return scenario !== "rejected";
        };
        if (scenario === "already complete") {
            chrome.downloads.cancel = (id, cb) => {
                events.push(["cancel", id]);
                chrome.runtime.lastError = { message: "already complete" };
                cb();
                delete chrome.runtime.lastError;
            };
        }
        assert.equal(listener(item, (...args) => events.push(["suggest", ...args])), true);
        await new Promise(setImmediate);
        const expected = scenario === "excluded" ? [] : [["handoff"]];
        if (scenario === "accepted" || scenario === "already complete") expected.push(["cancel", item.id]);
        if (scenario === "accepted") expected.push(["erase", item.id]);
        expected.push(["suggest"]);
        assert.deepEqual(events, expected);
    });
}

test("Firefox resumes a declined POST without issuing a replacement GET", async () => {
    const { listener, context, chrome, events } = worker(true);
    context.shouldTake = async () => ({ take: true, post: { body: "part=one" } });
    context.handOff = async () => { throw Error("native endpoint disconnected"); };
    chrome.downloads.pause = (id, cb) => { events.push(["pause", id]); cb(); };
    chrome.downloads.resume = (id, cb) => {
        events.push(["resume", id]);
        chrome.runtime.lastError = { message: "transfer cannot resume" };
        cb();
        delete chrome.runtime.lastError;
    };
    chrome.downloads.download = () => events.push(["unexpected GET"]);
    listener(item);
    await new Promise(setImmediate);
    assert.deepEqual(events, [["pause", item.id], ["resume", item.id]]);
});

function videoFixture(hostname = "example.invalid", pathname = "/page", makePlayers = () => [], usePopover = false) {
    const base = {
        tagName: "VIDEO", paused: false, ended: false, src: "", currentSrc: "",
        srcObject: null, baseURI: "https://example.invalid/",
        querySelectorAll: () => [],
        getBoundingClientRect: () => ({ left: 0, top: 0, right: 400, bottom: 250, width: 400, height: 250 }),
    };
    const handlers = {};
    const sent = [];
    const timers = [];
    let appends = 0;
    const players = makePlayers(base);
    const node = () => ({
        style: { setProperty() {} }, classList: { toggle() {} },
        addEventListener() {}, setAttribute() {},
        offsetWidth: 180, offsetHeight: 25,
        getBoundingClientRect: () => ({ left: 0, top: 0, right: 180, bottom: 25 }),
    });
    const widgets = Object.fromEntries(["p", "dl", "more", "x", "panel", "opts"].map((id) => [id, node()]));
    widgets.p.querySelector = () => widgets.dl;
    widgets.dl.querySelector = () => ({});
    const host = { ...node(), dataset: {}, attachShadow: () => ({ getElementById: (id) => widgets[id], addEventListener() {} }) };
    const attrs = new Map();
    let popoverOpen = false;
    let opens = 0;
    let hit = null;
    host.setAttribute = (k, v) => attrs.set(k, v);
    host.hasAttribute = (k) => attrs.has(k);
    host.removeAttribute = (k) => attrs.delete(k);
    host.matches = (selector) => selector === ":popover-open" && popoverOpen;
    if (usePopover) {
        host.showPopover = () => { popoverOpen = true; opens++; };
        host.hidePopover = () => { popoverOpen = false; };
    }
    const document = {
        addEventListener(type, fn) { (handlers[type] ||= []).push(fn); },
        querySelectorAll() { return players; },
        elementFromPoint() { return hit ? host : null; },
        elementsFromPoint() { return [host, hit]; },
        createElement() { return host; },
        hidden: false,
        fullscreenElement: null,
        documentElement: { clientWidth: 1280, clientHeight: 800, appendChild() { appends++; } },
    };
    const chrome = {
        runtime: {
            id: "test-runtime",
            sendMessage(msg, cb) { sent.push({ msg, cb }); },
            onMessage: { addListener() {} },
        },
        storage: {
            local: { get() {}, set() {} },
            onChanged: { addListener() {} },
        },
    };
    const location = { hostname, href: `https://${hostname}${pathname}` };
    const context = vm.createContext({
        chrome, document, URL,
        window: {},
        location,
        innerWidth: 1280, innerHeight: 800,
        addEventListener() {},
        setTimeout(fn) { timers.push(fn); },
        clearTimeout() {},
    });
    vm.runInContext(videoSource, context);
    const fire = (type, target) => (handlers[type] || []).forEach((fn) => fn({ target }));
    return { sent, timers, players, host, fire, location, document,
        setCoveredPlayer(player) { hit = player; },
        get appends() { return appends; }, get opens() { return opens; } };
}

test("the video panel ignores MediaStream players and keeps ordinary blob/MediaSource playback", () => {
    const live = { getTracks() { return []; } };
    const fixture = videoFixture(undefined, undefined, (base) => [{ ...base, srcObject: live }]);
    const { sent, timers, players, host, fire } = fixture;
    const [call] = players;

    // The live call tile is present from the start: the initial scan, then
    // play and hover of it must not trigger a panel request at all.
    assert.equal(sent.length, 0, "initial scan must skip a MediaStream player");
    fire("play", call);
    fire("mouseover", call);
    assert.equal(sent.length, 0, "a MediaStream player must never trigger a panel request");

    // An ordinary MediaSource/blob player still surfaces the panel: the
    // deferred scan picks it even though the live tile comes first.
    const blob = { ...call, currentSrc: "blob:https://example.invalid/clip", srcObject: {} };
    players.push(blob);
    timers[0]();
    assert.equal(sent.length, 1, "scan must select the blob player despite the live tile first");
    assert.equal(sent[0].msg.wdm, "panel_state");

    // The tile turns into a live stream before the worker answers: the late
    // response is dropped, nothing is painted, and it stays inert afterwards.
    blob.srcObject = live;
    sent[0].cb({ show: true, mini: false, count: 1, protected: false });
    assert.equal(fixture.appends, 0, "a late panel_state reply must not paint over a live stream");
    fire("play", blob);
    fire("mouseover", blob);
    assert.equal(sent.length, 1, "a player that went live must not trigger new panel requests");

    // Back to ordinary blob playback the panel paints, and a player reused
    // for a live stream removes it again on metadata load.
    blob.srcObject = {};
    fire("play", blob);
    assert.equal(sent.length, 2);
    sent[1].cb({ show: true, mini: false, count: 1, protected: false });
    assert.equal(fixture.appends, 1, "ordinary blob playback paints the panel");
    assert.equal(host.style.display, "block");
    assert.equal(host.hasAttribute("popover"), false, "older browsers use fixed positioning");
    blob.srcObject = live;
    fire("loadedmetadata", blob);
    assert.equal(host.style.display, "none", "reusing a visible player for a call removes the panel");
});

test("the video widget uses a manual top layer without hiding behind itself", () => {
    const f = videoFixture("example.invalid", "/page", (base) => [{ ...base }], true);
    const { sent, players, host, document, fire } = f;
    const allow = { show: true, mini: false, count: 1, protected: false };
    sent[0].cb(allow);
    assert.equal(host.hasAttribute("popover"), true);
    assert.equal(host.matches(":popover-open"), true);
    f.setCoveredPlayer(players[0]);
    fire("play", players[0]);
    sent[1].cb(allow);
    assert.equal(host.matches(":popover-open"), true);
    assert.equal(f.opens, 1, "repositioning must not reorder an open widget");
    document.fullscreenElement = players[0];
    fire("fullscreenchange");
    assert.equal(host.matches(":popover-open"), false);
    assert.equal(host.style.display, "none");
});

test("the video panel rescans a reused YouTube player after same-tab navigation", () => {
    const { sent, timers, players, host, fire, location } = videoFixture(
        "www.youtube.com", "/watch?v=first", (base) => [{ ...base }]
    );
    const allow = { show: true, mini: false, count: 1, protected: false };
    assert.equal(sent.length, 1);
    sent[0].cb(allow);
    assert.equal(host.style.display, "block");
    fire("play", players[0]);
    assert.equal(sent.length, 2);
    location.href = "https://www.youtube.com/watch?v=second";
    fire("yt-navigate-finish");
    assert.equal(host.style.display, "none");
    assert.equal(sent.length, 3);
    sent[1].cb(allow);
    assert.equal(host.style.display, "none", "old response must not reopen the panel");
    sent[2].cb(allow);
    assert.equal(host.style.display, "block", "no play or hover needed for the new page");
    fire("yt-navigate-finish");
    assert.equal(sent.length, 3, "duplicate navigation event must not flicker the panel");

    location.href = "https://www.youtube.com/watch?v=third";
    const [player] = players.splice(0);
    fire("yt-navigate-finish");
    assert.equal(sent.length, 3);
    assert.equal(host.style.display, "none");
    players.push({ ...player });
    timers.at(-1)();
    assert.equal(sent.length, 4, "rescan can find the replacement player once attached");
    sent[3].cb(allow);
    assert.equal(host.style.display, "block");
});

test("the floating video panel stays off on Google Meet, including embedded frames", async () => {
    const { chrome, context, message } = worker();
    context.getRules = async () => ({});
    context.updateBadge = () => {};
    context.sendToApp = () => { throw Error("the app must not be asked for a Meet panel download"); };
    const sources = [{ url: "https://cdn.invalid/example.mp4", mime: "video/mp4" }];
    const meetTab = { id: 21, title: "Meet", url: "https://meet.google.com/abc-defg-hij" };
    const cases = [
        ["top-level Meet", { tab: meetTab, frameId: 0, url: meetTab.url }],
        ["other-origin frame inside a Meet tab", { tab: meetTab, frameId: 2, url: "https://embed.invalid/player" }],
        ["a Meet frame embedded in another tab", { tab: { id: 22, url: "https://other.invalid/page" }, frameId: 3, url: meetTab.url }],
    ];
    for (const [name, sender] of cases) {
        chrome.tabs.get = (_, cb) => cb(sender.tab);
        assert.equal((await message({ wdm: "panel_state", sources }, sender)).show, false, name);
        assert.equal((await message({ wdm: "media_list_for", sources }, sender)).list.length, 0, name);
        assert.equal((await message({ wdm: "video_dl", src: sources[0].url }, sender)).ok, false, name);
    }
    // A lookalike host is not Meet: the exact-host match must not overreach.
    const tab = { id: 23, title: "Player", url: "https://meet.google.com.example.invalid/player" };
    const frame = { tab, frameId: 0, url: tab.url };
    chrome.tabs.get = (_, cb) => cb(tab);
    assert.equal((await message({ wdm: "panel_state", sources }, frame)).show, true);
    assert.ok((await message({ wdm: "media_list_for", sources }, frame)).list
        .some((m) => m.url === sources[0].url));
});

function injectHarness(page = "https://www.rules.invalid/watch/abc?x=1") {
    const listeners = {};
    const posts = [];
    const requests = [];
    const url = new URL(page);
    const makeResponse = (finalUrl, text, type = "application/json") => {
        const response = {
            ok: true, status: 200, url: finalUrl, body: null,
            headers: { get: (name) => /content-type/i.test(name) ? type : null },
            clone: () => makeResponse(finalUrl, text, type),
            text: async () => text,
            json: async () => JSON.parse(text),
        };
        return response;
    };
    const baseFetch = async (input, init) => {
        const finalUrl = new URL(typeof input === "string" ? input : input.url, page).href;
        requests.push([finalUrl, init || {}]);
        return makeResponse(finalUrl, JSON.stringify({
            playback: {
                low: { hls: "https://cdn.rules.invalid/low/master.m3u8" },
                high: { hls: "https://cdn.rules.invalid/high/master.m3u8" },
            },
            mp4: "https://cdn.rules.invalid/video.mp4?sig=abc",
        }));
    };
    const win = {
        fetch: baseFetch,
        addEventListener(name, cb) { listeners[name] = cb; },
        postMessage(msg) { posts.push(msg); },
    };
    const document = {
        addEventListener() {},
        documentElement: { outerHTML: "<html></html>" },
        cookie: "",
    };
    const context = vm.createContext({
        window: win,
        document,
        location: {
            href: page, origin: url.origin, hostname: url.hostname,
            pathname: url.pathname, search: url.search,
        },
        fetch: baseFetch,
        URL, URLSearchParams, TextDecoder, TextEncoder, AbortController,
        crypto: require("node:crypto").webcrypto,
        setTimeout, clearTimeout,
    });
    vm.runInContext(injectSource, context);
    return { win, listeners, posts, requests };
}

test("declarative response rules extract JSON media URLs in the page realm", async () => {
    const h = injectHarness();
    const request = h.posts.find((msg) => msg.rule_config_request);
    assert.ok(request, "injector asked for rule configuration");
    h.listeners.message({
        source: h.win,
        data: {
            __wdm: true, tok: request.tok, rule_config: true,
            rules: {
                responses: [{
                    url: "^https://api\\.rules\\.invalid/player/",
                    content_type: "application/json",
                    max_body: 1024 * 1024,
                    extract: [
                        { type: "json", path: "playback.*.hls", mime: "application/vnd.apple.mpegurl", label: "HLS" },
                        { type: "regex", pattern: "https://[^\\\"]+\\.mp4\\?sig=abc", mime: "video/mp4", label: "MP4" },
                    ],
                }],
            },
        },
    });
    await h.win.fetch("https://api.rules.invalid/player/config");
    await new Promise((resolve) => setImmediate(resolve));
    await new Promise((resolve) => setImmediate(resolve));
    const rows = h.posts.filter((msg) => msg.kind === "media");
    assert.deepEqual(rows.map((row) => row.url), [
        "https://cdn.rules.invalid/low/master.m3u8",
        "https://cdn.rules.invalid/high/master.m3u8",
        "https://cdn.rules.invalid/video.mp4?sig=abc",
    ]);
    assert.deepEqual(rows.map((row) => row.label), ["HLS", "HLS", "MP4"]);
    assert.equal(rows[0].mime, "application/vnd.apple.mpegurl");
});

test("declarative active probes use bounded browser-authenticated requests", async () => {
    const h = injectHarness();
    h.listeners.message({
        source: h.win,
        data: {
            __wdm: true, tok: "probe-1", probe: "site", site: "rules",
            rules: {
                probes: [{
                    name: "player", method: "GET",
                    url: "https://api.rules.invalid/player{path}?page={page}",
                    hosts: ["rules.invalid"],
                    headers: { Accept: "application/json", Cookie: "must-not-survive" },
                    extract: [{ type: "json", path: "playback.high.hls", mime: "application/vnd.apple.mpegurl", label: "HD" }],
                }],
            },
        },
    });
    await new Promise((resolve) => setImmediate(resolve));
    await new Promise((resolve) => setImmediate(resolve));
    const reply = h.posts.find((msg) => msg.probed === "site" && msg.site === "rules");
    assert.ok(reply, "probe reply posted");
    assert.equal(reply.data.kind, "media_rule_probe");
    assert.equal(reply.data.rows.length, 1);
    assert.equal(reply.data.rows[0].url, "https://cdn.rules.invalid/high/master.m3u8");
    assert.equal(reply.data.rows[0].mime, "application/vnd.apple.mpegurl");
    assert.equal(reply.data.rows[0].label, "HD");
    assert.equal(h.requests.length, 1);
    assert.equal(h.requests[0][0], "https://api.rules.invalid/player/watch/abc?page=https%3A%2F%2Fwww.rules.invalid%2Fwatch%2Fabc%3Fx%3D1");
    assert.equal(h.requests[0][1].credentials, "include");
    assert.equal(h.requests[0][1].headers.Accept, "application/json");
    assert.equal(h.requests[0][1].headers.Cookie, undefined);
});

test("metadata-only rule rows keep labels and wait for real playback before auto-capture", async () => {
    const { chrome, context, message } = worker();
    context.navigator = { userAgent: "WDM metadata fixture" };
    context.updateBadge = () => {};
    context.getRules = async () => ({
        capture: true,
        types: new Set(["mp4"]),
        panel: { no_auto_player: false, types: [{ ext: "mp4", on: false, min_kb: 0 }] },
    });
    const sent = [];
    context.sendToApp = (msg, cb) => { sent.push(msg); cb({ ok: true }); };
    chrome.cookies = { getAll(_q, cb) { cb([]); } };
    chrome.storage.local.get = (_defaults, cb) => cb({ capture: true });
    const page = "https://www.rules.invalid/watch/abc";
    const frame = { tab: { id: 75, url: page }, frameId: 0, documentId: "meta-doc", url: page };
    const url = "https://cdn.rules.invalid/metadata.mp4";
    const flush = async () => {
        for (let i = 0; i < 5; i++) await new Promise((resolve) => setImmediate(resolve));
    };

    await message({ wdm: "sniffed", url, mime: "video/mp4", label: "Metadata MP4", metadata: true }, frame);
    await flush();
    assert.equal(sent.filter((msg) => msg.cmd === "add").length, 0,
        "a URL extracted only from metadata must not download itself");
    let rows = context.mediaSorted(75, { frameId: 0, documentId: "meta-doc" });
    assert.equal(rows.length, 1);
    assert.equal(rows[0].label, "Metadata MP4");
    assert.equal(rows[0].metadataOnly, true);

    await message({ wdm: "sniffed", url, mime: "video/mp4" }, frame);
    await flush();
    rows = context.mediaSorted(75, { frameId: 0, documentId: "meta-doc" });
    assert.equal(rows[0].metadataOnly, false);
    assert.equal(sent.filter((msg) => msg.cmd === "add").length, 1,
        "the later real media request is still eligible for automatic capture");
});

test("catalog host matching preserves exact-host rules", () => {
    const { context } = worker();
    const exact = { exact: true, probes: [] };
    const nested = { exact: true, probes: [] };
    const subdomain = { probes: [] };
    const catalog = { sites: {
        "rules.invalid": exact,
        "player.rules.invalid": nested,
        "media.invalid": subdomain,
    } };
    assert.equal(context.mediaProgramForHost(catalog, "rules.invalid"), exact);
    assert.equal(context.mediaProgramForHost(catalog, "www.rules.invalid"), null);
    assert.equal(context.mediaProgramForHost(catalog, "www.player.rules.invalid"), null);
    assert.equal(context.mediaProgramForHost(catalog, "www.media.invalid"), subdomain);
});

test("catalog active probes contribute rows on sites without a native extractor", async () => {
    const { chrome, context, message } = worker();
    const page = "https://www.rules.invalid/watch/abc";
    const frame = { tab: { id: 74, url: page }, frameId: 0, documentId: "rules-doc", url: page };
    const program = {
        probes: [{
            method: "GET", url: "https://api.rules.invalid/player{path}", hosts: ["rules.invalid"],
            extract: [{ type: "json", path: "playback.high.hls", mime: "application/vnd.apple.mpegurl" }],
        }],
    };
    context.getRules = async () => ({
        mediaRuleCatalog: { sites: { "rules.invalid": program } },
    });
    context.updateBadge = () => {};
    let probes = 0;
    chrome.tabs.sendMessage = (id, msg, options, cb) => {
        assert.equal(msg.wdm, "site_probe");
        assert.equal(msg.site, "rules");
        assert.deepEqual(msg.rules, program);
        probes++;
        cb({ data: { kind: "media_rule_probe", rows: [
            { url: "https://cdn.rules.invalid/high/video.mp4", mime: "video/mp4", label: "Rule MP4" },
            { url: "not-a-url", mime: "video/mp4" },
        ] } });
    };
    const reply = await message({ wdm: "media_list_for", sources: [] }, frame);
    assert.equal(probes, 1);
    assert.equal(reply.list.length, 1);
    assert.equal(reply.list[0].url, "https://cdn.rules.invalid/high/video.mp4");
    assert.equal(reply.list[0].label, "Rule MP4");
    assert.equal(reply.list[0].rule, true);
    const again = await message({ wdm: "media_list_for", sources: [] }, frame);
    assert.equal(probes, 1, "fresh rule rows are cached briefly");
    assert.equal(again.list.length, 1);
});

test("catalog selectors extract bounded URLs from embedded text", () => {
    const messages = [];
    const listeners = {};
    const scriptNode = {
        textContent: '{"stream":"https://cdn.school.invalid/lesson.mp4?token=abc"}',
    };
    const player = { tagName: "VIDEO", baseURI: "https://www.school.invalid/path/lesson",
        mediaKeys: null, querySelectorAll: () => [], matches: () => false,
        getAttribute: () => null };
    const program = {
        selectors: [{
            query: "script[data-player]", text: true, document: true,
            pattern: String.raw`(https://[^"\s]+\.mp4\?token=abc)`, group: 1,
            mime: "video/mp4", label: "Embedded MP4",
        }],
    };
    const settings = { mediaRuleCatalog: { sites: { "school.invalid": program } } };
    const chrome = {
        runtime: { id: "wdm", sendMessage(msg) { messages.push(msg); }, onMessage: { addListener() {} } },
        storage: { local: { get(defaults, cb) { cb({ ...defaults, rules: settings }); } },
            onChanged: { addListener() {} } },
    };
    const documentObject = { addEventListener(name, cb) { listeners[name] = cb; },
        querySelector: () => null,
        querySelectorAll: (query) => query === "script[data-player]" ? [scriptNode] : [] };
    vm.runInNewContext(videoSource, { chrome, document: documentObject, window: {},
        location: { hostname: "www.school.invalid" }, URL, addEventListener() {}, setTimeout() {} });
    listeners.mouseover({ target: player });
    const request = messages.find((m) => m.wdm === "panel_state");
    assert.equal(request.sources.length, 1);
    assert.equal(request.sources[0].url, "https://cdn.school.invalid/lesson.mp4?token=abc");
    assert.equal(request.sources[0].mime, "video/mp4");
    assert.equal(request.sources[0].label, "Embedded MP4");
});

test("catalog selectors resolve player-local and document-scoped media attributes", () => {
    for (const documentScope of [false, true]) {
        const messages = [];
        const listeners = {};
        const node = { getAttribute: (key) => key === "data-hls" ? "/media/master.m3u8" : null };
        const player = { tagName: "VIDEO", baseURI: "https://www.school.invalid/path/lesson",
            mediaKeys: null, querySelectorAll: () => [],
            matches: (query) => query === "video[data-hls]" && !documentScope,
            getAttribute: (key) => !documentScope && key === "data-hls" ? "/media/master.m3u8" : null };
        const program = {
            selectors: [{
                query: "video[data-hls]", attribute: "data-hls",
                mime: "application/vnd.apple.mpegurl", label: "Lecture HLS",
                document: documentScope,
            }],
        };
        const settings = { mediaRuleCatalog: { sites: { "school.invalid": program } } };
        const chrome = {
            runtime: { id: "wdm", sendMessage(msg) { messages.push(msg); }, onMessage: { addListener() {} } },
            storage: { local: { get(defaults, cb) { cb({ ...defaults, rules: settings }); } },
                onChanged: { addListener() {} } },
        };
        const documentObject = { addEventListener(name, cb) { listeners[name] = cb; },
            querySelector: () => null,
            querySelectorAll: (query) => query === "video[data-hls]" && documentScope ? [node] : [] };
        vm.runInNewContext(videoSource, { chrome, document: documentObject, window: {},
            location: { hostname: "www.school.invalid" }, URL, addEventListener() {}, setTimeout() {} });
        listeners.mouseover({ target: player });
        const request = messages.find((m) => m.wdm === "panel_state");
        assert.equal(request.sources.length, 1);
        assert.equal(request.sources[0].url, "https://www.school.invalid/media/master.m3u8");
        assert.equal(request.sources[0].mime, "application/vnd.apple.mpegurl");
        assert.equal(request.sources[0].label, "Lecture HLS");
    }
});
