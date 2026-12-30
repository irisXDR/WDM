# WDM icon assets

## Source of truth

`app.svg` is the unmodified WDM logo source (byte-for-byte as supplied,
metadata included); `app.png`, `app.ico` and the extension icons are
rendered from it.

`desktop-icons.svg` contains the dialog artwork:

- The 24x24 symbols get their primary colors from `tools/gen_icons.py`.
  Individual paths can carry a secondary fill, as in the speaker.
- The seven 48x48 `complete-*` symbols use colors embedded in the SVG.
  They depict video, audio, documents, archives, images, programs, and
  generic files, each with a download arrow.

## Regeneration (offline, no browser/CDN)

```
python -m venv target/icon-venv
target/icon-venv/Scripts/pip install -r tools/icon-requirements.txt   # Windows
target/icon-venv/bin/pip install -r tools/icon-requirements.txt       # Unix
target/icon-venv/Scripts/python tools/gen_icons.py       # Windows
target/icon-venv/bin/python tools/gen_icons.py           # Unix
```

The brand logo is rendered separately, from `app.svg` only:

```
target/icon-venv/Scripts/python tools/gen_icons.py --brand   # Windows
target/icon-venv/bin/python tools/gen_icons.py --brand       # Unix
```

Brand output is `app.png` (256px) and `app.ico` (16, 32, 48, 256) rendered
from the unmodified master logo, plus small-size variants derived from it
with highlights and shadows removed for legibility: `tray-brand.ico`
(16-64px) feeding the native tray backend, and the browser action icons
`extension/icons/i16/20/24/32/40/48.png` with their grayscale
`i16x/20x/24x/32x/40x/48x.png` per-tab disabled variants. `i128.png` keeps
the full-detail master. The classic tray icon and the toolbar, list,
category tree and Site Grabber artwork are functional artwork, not brand
assets, and stay unchanged.

`tools/icon-requirements.txt` pins resvg-py. The virtual environment stays
under `target/`; the committed ICOs need no runtime SVG or Python dependency.

Output is limited to `icons/dlg/i*.ico`, with PNG frames at
16, 20, 24, 28, 32, 40, 48 and 64 pixels, plus seven 48px
`icons/dlg/complete-*.png` used only by the Download Complete dialog.

Dialog `#285` (grabber scheduling) shares `#331`'s clock — mapped in
`dlg_icon_bytes`, not a separate file.

## Intentionally preserved (identity/packaging — never regenerated here)

- All toolbar, list, category tree and Site Grabber toolbar artwork.
- `tray-classic.png` — classic tray icon.
- The browser extension's inline SVG artwork.
- Installer artwork.
