<p align="center">
  <img src="docs/images/wdm-wordmark.svg" width="460" alt="WDM - Web Download Manager"><br>
  <b>A native, open-source download manager written in Rust</b><br>
  Windows &middot; Linux &middot; macOS &middot; FreeBSD<br>
  <a href="#download">Download</a> &bull;
  <a href="#browser-capture-and-media">Browser integration</a> &bull;
  <a href="#build-from-source">Build from source</a> &bull;
  <a href="LICENSE">License</a>
</p>

## Highlights

WDM manages browser and direct downloads in one desktop app. It runs without
an account, telemetry, or a bundled browser engine.

- **Parallel transfers and resume.** WDM splits supported downloads across connections, adjusts to server limits, and resumes interrupted transfers across app restarts.
- **Browser and media capture.** Send downloads from your browser to WDM and pick from available HLS renditions or DASH tracks.
- **Queues and scheduling.** Set transfer order, bandwidth limits, and when queues run. Preview remote ZIP files or save a site for offline browsing.
- **Local control.** Script downloads with the CLI or use `wdm-mcp` to manage downloads and queues from an MCP client.

<p align="center">
  <img src="docs/images/wdm-main.png" width="800" alt="WDM main window with a category sidebar and a list of completed downloads and one stopped download"><br>
  <sub>WDM's main window showing download categories and transfer history.</sub>
</p>

## The engine

The engine is the portable core every platform shares &mdash; segmented HTTP/FTP transfers are just the beginning:

- **Live media done properly.** HLS (including AES-128 with a publisher key), DASH with live template events, Adobe HDS. Video and separate audio tracks assemble in-process into MPEG-TS, Matroska or MP4 &mdash; Dolby Atmos signalling included.
- **Streaming protocols nobody else ships.** RTMP, RTMPT, RTMPE and RTMPTE (handshakes 6, 8 and 9) with the full crypto handshake, Windows Media over HTTP and TCP, static clear HDS &mdash; saved as FLV or ASF, or converted to MP4 where the codecs allow.
- **ZIP preview over plain HTTP.** Peek inside a remote archive and pull a single file out of it using bounded range requests &mdash; without downloading the whole thing first.
- **Polite on the wire.** Per-server connection ceilings are learned and respected: no connection storms, no wasted zero-byte sockets. Interrupted transfers resume from checkpointed segment state, compacted so a week-long live broadcast doesn't bloat the history.

SAMPLE-AES and license-based DRM streams are unsupported by design.

## Browser capture and media

For Chrome, Chromium, or Brave, download `wdm-extension-<version>-chromium-unpacked.zip` from the [release assets](https://github.com/irisXDR/WDM/releases), extract it to a folder you can keep, then enable **Developer mode** on the browser's extensions page and select **Load unpacked**. New release ZIPs use the Chrome Web Store ID that WDM allows for native messaging. Start WDM and make sure your browser is enabled under **Options > General**.

To build a local unpacked ZIP with the legacy CRX ID from a current source checkout, run `python tools/pack_crx.py --chromium-unpacked dist/wdm-extension-chromium-unpacked.zip`. The `v0.9.0` release predates this option and does not include the unpacked ZIP. To recreate it from the `v0.9.0` source, run this from the repository root:

```sh
python -B -c "from pathlib import Path; from tools.pack_crx import make_zip; Path('wdm-extension-chromium-unpacked.zip').write_bytes(make_zip())"
```

Do not load the Chrome Web Store upload ZIP (named `-chrome.zip` in `v0.9.0`) unpacked: it has no fixed extension ID. The Firefox Add-ons ZIP is a submission package, not a permanent install for Firefox. `wdm_ext.crx` is the signed package bundled with the Windows installer, not the Linux unpacked ZIP.

During playback, open the WDM video panel to see captured files, HLS renditions and DASH tracks. For HLS media playlists containing MPEG-TS, the panel offers original TS and Matroska output; when the player exposes separate transport-stream video and packed AAC tracks, WDM combines them into one TS file. For compatible FLV and Adobe HDS streams, the panel offers conversion of AVC video and AAC-LC audio to MP4.

For a player that stores a media URL in a custom HTML attribute, create `media-site-rules.json` beside WDM's `settings.json` and restart WDM. This rule reads `data-lecture` on a video, audio or source element inside a frame served by `media.example.org`:

```json
{
  "media.example.org": {
    "data-lecture": "application/vnd.apple.mpegurl"
  }
}
```

Use the frame's exact hostname and a `data-*` attribute. Relative URLs resolve against the document's base URL. Supported media types include HLS, DASH, Adobe HDS, and `video/*` or `audio/*` types such as `video/mp4`.

Version-2 catalogs can describe the same player discovery declaratively instead of hardcoding a site extractor. Catalogs are limited to 256 KiB and 256 host entries. A host key also covers its subdomains (the most specific matching host wins) unless `"exact": true` is set on that host. `selectors` read bounded DOM attributes, `responses` inspect only response bodies the page's own player already fetched, and `probes` make explicit browser-session GET/POST metadata requests when WDM's media list is opened. Extraction is limited to HTTP(S) URLs from JSON paths (`*` wildcard segments are supported) or bounded regular expressions. Rules cannot contain executable code or arbitrary JavaScript; probe headers are confined to `Accept`, `Accept-Language`, `Content-Type` and `X-*`, so browser-managed `Cookie` and `Authorization` headers cannot be declared by a rule.

```json
{
  "version": 2,
  "sites": {
    "media.example.org": {
      "selectors": [
        {"query": "video[data-hls]", "attribute": "data-hls", "mime": "application/vnd.apple.mpegurl"},
        {"query": "script[data-player]", "text": true, "document": true,
         "pattern": "(https://[^\"\\s]+\\.mp4)", "group": 1, "mime": "video/mp4"}
      ],
      "responses": [{
        "url": "^https://api\\.media\\.example\\.org/player/",
        "content_type": "application/json",
        "extract": [
          {"type": "json", "path": "playback.*.hls", "mime": "application/vnd.apple.mpegurl", "label": "HLS"}
        ]
      }],
      "probes": [{
        "method": "GET",
        "url": "https://api.media.example.org/player{path}",
        "hosts": ["media.example.org"],
        "headers": {"Accept": "application/json"},
        "extract": [{"type": "json", "path": "streams.*.url", "mime": "video/mp4"}]
      }]
    }
  }
}
```

A selector reads either `attribute` or node text (`"text": true`). Optional `pattern`/`group` apply one bounded JavaScript regular expression to that value, so embedded JSON can expose just its media URL. Probe URL and POST body templates may use `{page}`, `{host}`, `{path}`, `{query}`, `{path0}`&hellip;`{path9}` and `{query:name}`. Probe hosts are confined to the frame host or the explicit `hosts` roots. Local version-2 files are trusted because the user explicitly installed them. A remote catalog containing selectors, response extraction or probes is accepted only with a valid Ed25519 signature in the companion file formed by appending `.sig` to the catalog path (for example `catalog.json.sig`); the signature covers the exact catalog bytes. Attribute-only version-1 catalogs remain accepted unsigned for compatibility and keep their original exact-host semantics.

To sign a catalog for release builds, keep the private key outside the repository and run:

```sh
WDM_RULES_SIGNING_KEY="$(cat media-rules-ed25519.pem)" WDM_RULES_PUBLIC_KEY="<64 hex chars>" python packaging/sign_media_rules.py catalog.json
```

Release binaries carry the project key configured at build time. Forks and private deployments can use their own trust root by compiling with `WDM_RULES_PUBLIC_KEY`; when it is absent WDM accepts the update key as a fallback. To share rules across installations, publish the catalog and signature over HTTPS and enter the catalog URL under **Help &rarr; Media rule catalog**. WDM refreshes it daily and keeps the last valid catalog if a refresh fails. Local rules take precedence. Clear the URL to turn off catalog updates.

## Queues, scheduler and everything else

- **Queues** keep downloads ordered through stops, retries and restarts; completed files joining a running queue synchronize instead of clobbering.
- **The scheduler** runs queues on a timetable. On Windows, a queue can opt in to **waking the computer** or connecting through a saved dial-up/VPN profile &mdash; it waits while Windows connects and honors the retry limit.
- **Site grabber** downloads whole sites, converting links for offline browsing.
- **One CLI** for scripting: `wdm /d URL /f name /n` adds silently; `/select` focuses an existing download by name, path or ID. Direct TS+AAC pairs merge from the command line:

```sh
wdm /d "https://media.example.org/picture.ts" --audio-url "https://media.example.org/sound.aac" /f "concert.ts" /n
```

Choose **View &rarr; Language** to switch between 36 interface languages; WDM remembers the desktop language between sessions.

## Built for agents too

`wdm-mcp` is a Model Context Protocol server that lets AI agents &mdash; Devin, Claude, Cursor and anything else that speaks MCP &mdash; drive the running app over its local control channel: list, add, start, pause, resume and remove downloads, manage queues, open files. If WDM isn't running, the server can launch a desktop executable installed alongside it.

```sh
cargo build --release -p wdm-mcp
```

Register it in your agent's MCP config &mdash; it ships next to `wdm.exe` in the installer:

```json
{
  "mcpServers": {
    "wdm": {
      "command": "C:/Program Files/WDM/wdm-mcp.exe"
    }
  }
}
```

From the repo (always builds the current code):

```json
{ "mcpServers": { "wdm": { "command": "cargo", "args": ["run", "--release", "-p", "wdm-mcp"] } } }
```

Tools: `wdm_ping`, `wdm_list_downloads`, `wdm_get_download`,
`wdm_add_download`, `wdm_start_download`, `wdm_pause_download`,
`wdm_stop_download`, `wdm_remove_download`, `wdm_open_download`,
`wdm_open_folder`, `wdm_list_queues`, `wdm_start_queue`,
`wdm_stop_queue`, `wdm_assign_queue`, `wdm_get_stats`,
`wdm_show_window`. `wdm_add_download` accepts an optional `audio_url` for a separate audio track.

## Download

Get installers and packages from [Releases](../../releases):

| Platform | Format | File |
|---|---|---|
| Windows x86_64 | Installer (MSI) | `wdm-*-windows-x86_64.msi` |
| Windows x86_64 | Portable | `wdm-*-windows-x86_64-portable.zip` |
| Linux x86_64 / aarch64 | AppImage | `wdm-*-linux-*.AppImage` |
| Debian / Ubuntu | `.deb` | `wdm-*-linux-*.deb` |
| Fedora / RHEL / SUSE | `.rpm` | `wdm-*-linux-*.rpm` |
| Any Linux / FreeBSD | tarball | `wdm-*-linux-*.tar.gz`, `wdm-*-freebsd-*.tar.gz` |
| macOS arm64 / Intel | `.dmg` | `wdm-*-macos-*.dmg` |

**Launch Web Download Manager on startup** is on for new profiles. The Windows
MSI and Linux DEB/RPM register WDM to start minimized at the next desktop sign-in.
After a macOS drag-and-drop install or when using a ZIP, tarball or AppImage,
open WDM once to register it for your user. You can turn startup off in
**Options → General**; updates keep your choice.

> Desktop integration on Linux, macOS and FreeBSD depends on the operating system and installed services.

### Verify release downloads

Releases include `SHA256SUMS.txt` and `SHA256SUMS.txt.sig`. The shell installer
requires `ssh-keygen` with `-Y` support and verifies the signature with a pinned
WDM key before checking any package hash. It refuses unsigned older releases.
For a manual download, use a trusted copy of `install.sh` to get the pinned key:

```sh
sed -n "s/^RELEASE_SIGNER='\(.*\)'$/\1/p" install.sh > wdm.allowed-signers
ssh-keygen -Y verify -f wdm.allowed-signers -I wdm-release -n wdm-release \
  -s SHA256SUMS.txt.sig < SHA256SUMS.txt
```

Only after verification succeeds, compare the SHA-256 of your downloaded file
with its entry in `SHA256SUMS.txt`. This signature is separate from Windows
Authenticode and Apple Developer ID signing/notarization.

### Linux quick install

```sh
# Debian/Ubuntu
sudo dpkg -i wdm-*-linux-*.deb

# Fedora/RHEL
sudo rpm -i wdm-*-linux-*.rpm

# tarball anywhere
mkdir -p "$HOME/.local"
tar -xzf wdm-*-linux-*.tar.gz -C "$HOME/.local" --strip-components=1
```

### Signed Windows updates

Windows x86_64 release builds with update signing configured can download and
verify an MSI from **Check for Update**. WDM asks before running Windows Installer.
Other builds link to the release downloads.

## Build from source

```sh
# the app — same binary on every platform
cargo build --release -p wdm-ui
```

Linux build deps: `libxcb1-dev libxcb-render0-dev libxcb-shape0-dev
libxcb-xfixes0-dev libxcb-xkb-dev libxkbcommon-dev libxkbcommon-x11-dev
libegl1-mesa-dev libgl1-mesa-dev libwayland-dev libssl-dev pkg-config`.

## How it's built

One Rust workspace, one application logic core, one UI &mdash; no per-platform forks:

```
src/            shared core — model, engine, store
                appcore: every behavioural decision, UI-agnostic, fully tested
                platform: IPC, autostart, proxy, sounds behind one per-OS API
                + Dialog templates (layouts.rs)
crates/wdm-ui/  THE app — egui UI shipped as `wdm` on every platform
crates/wdm-mcp/ MCP server bridging AI agents to the running app
extension/      browser extension (MV3)
packaging/      linux (.desktop/metainfo/spec), macos (Info.plist), windows (WiX MSI)
tools/          build, packaging and verification scripts
```

The Windows and Linux CI jobs build and test the workspace. See
[contributing](CONTRIBUTING.md) and the [release checklist](docs/release-checklist.md).

---

## License

WDM is licensed under the [GNU Affero General Public License, version 3 or later (AGPL-3.0-or-later)](LICENSE).

If WDM is useful to you:
[ko-fi.com/irisxdr](https://ko-fi.com/irisxdr) &middot;
[github.com/sponsors/irisXDR](https://github.com/sponsors/irisXDR)

---

<p align="center">
  Made with ❤️ by <a href="https://github.com/irisXDR">@irisXDR</a>
</p>
