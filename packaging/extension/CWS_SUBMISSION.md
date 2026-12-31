# Chrome Web Store submission deck — WDM Integration Module

## Extension identities

The Chrome Web Store upload ZIP deliberately omits the manifest `key` field.
Upload it to the existing store item (`iebehahadffajpchhejjmpcbbolemjph`),
which WDM already allows for native messaging. Do not load that ZIP unpacked:
without the key, Chrome can assign an ID based on the extraction path.

The release Chromium unpacked ZIP uses the same ID as the Store item. In the
Developer Dashboard for that item, open **Package > View public key**. Copy the
base64 body (without the `BEGIN` and `END` lines) into the repository's GitHub
Actions variable `WDM_CWS_PUBLIC_KEY`. This is a public key, not a signing secret.
The release workflow stops if it is missing or belongs to another listing.

The signed Windows CRX and local `--chromium-unpacked` mode keep the separate
identity `gbkjljobngjhhhnbkaefkogkjclifkha`, also allowed by WDM.

## Build and verify the package

The release workflow builds the Chrome upload ZIP. To prepare the same package locally, run `python tools/pack_crx.py --chrome-upload dist/wdm-extension-chrome-webstore-upload.zip`. The store dashboard shows the item's published ID. Confirm it matches the ID accepted by WDM's native messaging host before publishing or enabling automatic installation. [Chrome upload preparation](https://developer.chrome.com/docs/webstore/prepare) · [Chrome extension IDs](https://developer.chrome.com/docs/extensions/reference/manifest/key)

The release workflow also builds the Firefox Add-ons upload ZIP. Run `python tools/pack_crx.py --firefox-upload dist/wdm-extension-firefox-addons-upload.zip` locally and submit that archive for Mozilla signing. It keeps the `wdm@wdm.app` native messaging ID and targets Firefox 140 or later for the built-in consent prompt. The prompt declares browsing activity, website activity, and website content because download URLs, actions, and request context are sent to the desktop app. The published listing should link to the project's privacy policy. [Firefox packaging](https://extensionworkshop.com/documentation/publish/package-your-extension/) · [Firefox data consent](https://extensionworkshop.com/documentation/develop/firefox-builtin-data-consent/) · [WDM privacy policy](../../PRIVACY.md)

For temporary installation, open `about:debugging`, select **This Firefox** and **Load Temporary Add-on**, then choose the upload ZIP. For local compatibility testing on Firefox 128 through 139, build the temporary archive with `python tools/pack_crx.py --firefox-test dist/wdm-extension-firefox-test.zip`. Test the store package separately to see the install-time permissions and data prompt. [Firefox permission testing](https://extensionworkshop.com/documentation/develop/test-permission-requests/)

### Upload files

- Package: `dist/wdm-extension-chrome-webstore-upload.zip` or the equivalent versioned release artifact
- Store icon: `extension/icons/i128.png`
- Screenshot: `dist/cws_screenshot.png` (1280×800)

## Store listing

**Name** (45 char max):
```
WDM Integration Module
```

**Summary** (132 char max):
```
Sends browser downloads to WDM — a fast, native download manager. Grab links and page media, manage queues.
```
(129 chars)

**Description**:
```
WDM Integration Module connects your browser to WDM — Web Download Manager, a fast, native desktop download manager.

What it does:
• Intercepts browser downloads and sends them to WDM, where they download segmented, resumable, and queued — the browser waits while WDM decides, so nothing is ever lost
• Respects WDM's own file-type, site-exclusion and minimum-size settings automatically
• Captures files the browser would open inline (PDFs, media) when you've told WDM to take them
• "Download with WDM" context menus for links, images, and media, plus a floating download button on web videos
• Replays form POST downloads and authenticated requests (cookies, browser proxy) so session-gated files work
• Hold Alt while clicking a link to leave that download to the browser
• Popup actions: download all links on a page, grab page videos/media, open the WDM app
• Optional automatic capture — toggle it on or off from the popup; the toolbar badge shows WDM's status

Requires the WDM desktop app (free, open source). The extension sends download details to the local app through Chrome's native messaging channel. WDM uses the supplied request context to fetch the files from their sources. No WDM account, tracking, or ads.
```

**Category**: Productivity
**Language**: English

## Privacy practices

**Single purpose**:
```
This extension has one purpose: sending download jobs (URLs, filenames, cookies for the downloading site) from the browser to the locally-installed WDM download manager via native messaging.
```

**Permission justifications**:

- `downloads`: Intercept browser downloads and cancel them once handed to WDM.
- `cookies` sends the downloading site's cookies to the local WDM app so it can request authenticated files from the captured host or its associated media hosts.
- `webRequest`: Detect media files and read response headers (filename, size) for the downloads WDM will handle; read form POST bodies so WDM can replay form downloads.
- `declarativeNetRequestWithHostAccess`: Mark file types the user configured WDM to capture (e.g. PDF, MP3) as downloadable attachments so the browser hands them to WDM instead of opening them inline.
- `proxy`: Read the browser's configured proxy so WDM can route intercepted downloads through the same proxy the request used.
- `tabs`: Locate the tab a download came from; enumerate tabs for link-grabbing and context menus.
- `contextMenus`: "Download with WDM" entries for links, images, video, audio, and selection.
- `storage`: Persist the "Intercept browser downloads" toggle, the app's interception rules cache, and per-site video-button preferences.
- `nativeMessaging`: Communicate with the WDM desktop app — the core function of the extension.
- `scripting`: Inspect page links and player metadata for the link and media capture features.
- `host_permissions <all_urls>`: Downloads can originate from any site; the extension only reads request metadata for downloads it hands to WDM.

**Data usage disclosures** (the checkboxes on the privacy tab):
- Select the data types the extension *accesses*: web history / downloads / cookies — but for the "purpose" question choose **only** "App functionality". It does not sell or transfer data to third parties, does not use data for purposes unrelated to the single purpose, and does not determine creditworthiness or lend. Certify all three Limited Use boxes honestly — they're all true here.

**Remote code**: No — all code ships in the package.

**Privacy policy URL**: https://github.com/irisXDR/WDM/blob/master/PRIVACY.md

## Distribution

Public, all regions (or restrict if you prefer).
```
