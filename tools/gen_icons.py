#!/usr/bin/env python3
#  WDM - Web Download Manager, an open sourced
#  multi platform Download Manager written in RUST
#
#  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
#
#  This file is part of WDM.
#
#  WDM is free software: you can redistribute it and/or modify
#  it under the terms of the GNU Affero General Public License v3.0 as published
#  by the Free Software Foundation, either version 3 of the License, or
#  (at your option) any later version.
#
#  WDM is distributed in the hope that it will be useful,
#  but WITHOUT ANY WARRANTY; without even the implied warranty of
#  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
#  GNU Affero General Public License v3.0 for more details.
#
#  WDM is inspired from IDM
#
#  You should have received a copy of the GNU Affero General Public License v3.0
#  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

"""Generate WDM dialog or brand icons offline from the SVGs in res/.

Every PNG/ICO is rasterized from the standalone SVG symbols with
resvg (no hand-drawn raster art, no CDN). The toolbar, category and
file artwork are separate and are not overwritten by this generator.
`--brand` renders only the app and extension logos from res/app.svg;
`--caption` renders only the caption and extension welcome title artwork from the README SVG.
The default command renders the dialog icons as before.

Run (scratch venv stays under target/, nothing global):
    python -m venv target/icon-venv
    target/icon-venv/Scripts/pip install -r tools/icon-requirements.txt
    target/icon-venv/Scripts/python tools/gen_icons.py           # dialog icons
    target/icon-venv/Scripts/python tools/gen_icons.py --brand   # app/extension logos
    target/icon-venv/Scripts/python tools/gen_icons.py --caption # main window caption
"""
import argparse
import struct
import xml.etree.ElementTree as ET
from pathlib import Path

import resvg_py

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "res"
DLG = OUT / "icons" / "dlg"

URI = "http://www.w3.org/2000/svg"
NS = "{%s}" % URI
ET.register_namespace("", URI)

# Dialog output:symbol:color.
DIALOGS = (
    "i272:key:#db416a i273:network:#237def "
    "i274:sound:#237def i276:folder-download:#a87508 i277:integration:#716fd8 "
    "i278:file-text:#dc527e i293:downloading:#cf681e i295:proxy:#666cd1 "
    "i331:scheduling:#d85d46"
)

COMPLETION_ICONS = ('generic', 'document', 'archive', 'program', 'audio', 'video', 'image')
COMPLETION_SIZE = 48

ICO_SIZES = [16, 20, 24, 28, 32, 40, 48, 64]
BRAND_SIZES = (16, 32, 48, 256)
EXTENSION_SIZES = (16, 20, 24, 32, 40, 48)
TRAY_SIZES = (16, 20, 24, 28, 32, 40, 48, 64)


def load_symbols():
    tree = ET.parse(OUT / "desktop-icons.svg")
    return {s.attrib['id']: s for s in tree.getroot().findall(f'{NS}symbol')}


SYMBOLS = load_symbols()


def svg_markup(symbol_id, color):
    glyph = SYMBOLS[symbol_id]
    svg = ET.Element(
        f"{NS}svg", {k: v for k, v in glyph.attrib.items() if k != "id"}
    )
    svg.set("width", "24")
    svg.set("height", "24")
    svg.set("color", color)
    svg.extend(glyph)
    return ET.tostring(svg, encoding="unicode")


def render_png_bytes(symbol_id, color, size):
    png = resvg_py.svg_to_bytes(
        svg_string=svg_markup(symbol_id, color), width=size, height=size
    )
    return bytes(png)


def write_ico(frames, path):
    """frames: list of (size, png_bytes). PNG-embedded .ico."""
    blobs = [png for _, png in frames]
    off = 6 + 16 * len(frames)
    out = struct.pack("<HHH", 0, 1, len(frames))
    for size, png in frames:
        dim = 0 if size == 256 else size
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), off)
        off += len(png)
    path.write_bytes(out + b"".join(blobs))


def parse_matrix(matrix):
    return [tuple(entry.split(":")) for entry in matrix.split()]


def generate_completion_icons():
    for name in COMPLETION_ICONS:
        png = render_png_bytes(f'complete-{name}', '#000000', COMPLETION_SIZE)
        (DLG / f'complete-{name}.png').write_bytes(png)
        print(f'wrote icons/dlg/complete-{name}.png')


def compact_brand_markup(markup):
    svg = ET.fromstring(markup)
    # Keep the original shapes; remove highlights and shadow layers that
    # compete with the download arrow at small sizes.
    for node in list(svg):
        if (node.tag == f'{NS}metadata' or node.get('fill') == 'url(#light)'
                or node.get('stroke') == 'url(#rim)'):
            svg.remove(node)
    glyph = svg.find(f'{NS}g')
    for node in list(glyph):
        if 'opacity' in node.attrib:
            glyph.remove(node)
        elif node.get('fill') == '#EAF3FF':
            node.set('fill', '#A4C7FF')
        elif node.get('fill') == 'url(#ice)':
            node.attrib.update({
                'stroke': '#153B9F', 'stroke-width': '72',
                'stroke-linejoin': 'round', 'paint-order': 'stroke fill',
            })
    return ET.tostring(svg, encoding='unicode')


def disabled_brand_markup(markup):
    svg = ET.fromstring(markup)
    defs = svg.find(f'{NS}defs')
    filt = ET.SubElement(defs, f'{NS}filter', {
        'id': 'disabled', 'color-interpolation-filters': 'sRGB',
    })
    ET.SubElement(filt, f'{NS}feColorMatrix', {'type': 'saturate', 'values': '0'})
    artwork = ET.Element(f'{NS}g', {'filter': 'url(#disabled)'})
    for child in list(svg):
        if child.tag not in (f'{NS}defs', f'{NS}metadata'):
            svg.remove(child)
            artwork.append(child)
    svg.insert(1, artwork)
    return ET.tostring(svg, encoding='unicode')


def generate_brand_icons():
    markup = (OUT / 'app.svg').read_text(encoding='utf-8')
    compact = compact_brand_markup(markup)
    disabled_markup = disabled_brand_markup(compact)
    extension = ROOT / 'extension' / 'icons'

    def render(svg, size):
        return bytes(resvg_py.svg_to_bytes(svg_string=svg, width=size, height=size))

    pngs = {size: render(markup, size) for size in BRAND_SIZES}
    (OUT / 'app.png').write_bytes(pngs[256])
    write_ico([(size, pngs[size]) for size in BRAND_SIZES], OUT / 'app.ico')
    small = {size: render(compact, size) for size in sorted(set(TRAY_SIZES + EXTENSION_SIZES))}
    write_ico([(size, small[size]) for size in TRAY_SIZES], OUT / 'tray-brand.ico')
    (extension / 'i128.png').write_bytes(render(markup, 128))
    for size in EXTENSION_SIZES:
        (extension / f'i{size}.png').write_bytes(small[size])
        (extension / f'i{size}x.png').write_bytes(render(disabled_markup, size))


def generate_welcome_title(mark, subtitle):
    # Match the caption layout at four times its logical size.
    svg = ET.Element(f'{NS}svg', {'viewBox': '0 0 766 58'})
    for art, x, y, width, height in (
        (mark, '0', '3', '122.67', '52'),
        (subtitle, '136.67', '0', '629', '58'),
    ):
        part = ET.SubElement(svg, f'{NS}svg', {
            'viewBox': art.attrib['viewBox'], 'x': x, 'y': y, 'width': width, 'height': height,
        })
        part.extend(art)
    (ROOT / 'extension' / 'icons' / 'welcome-title.svg').write_bytes(ET.tostring(svg) + b'\n')


def generate_caption_wordmark():
    source = ET.parse(ROOT / 'docs' / 'images' / 'wdm-wordmark.svg').getroot()
    mark = ET.Element(f'{NS}svg', {'viewBox': '1146 160 1288 548', 'width': '184', 'height': '78'})
    gradient = source.find(f"{NS}linearGradient[@id='pg']")
    wordmark = source.find(f"{NS}path[@fill='url(#pg)']")
    mark.extend((gradient, wordmark))
    (OUT / 'caption-wordmark.png').write_bytes(bytes(resvg_py.svg_to_bytes(
        svg_string=ET.tostring(mark, encoding='unicode'), width=184, height=78,
    )))
    subtitle = source.find(f"{NS}g/{NS}g[@class='d']/..")
    # Use the subtitle's own coordinates and theme colors from the source SVG.
    subtitle.attrib.pop('transform')
    dash = ET.Element(f'{NS}path', {'d': 'M-122 50H-82'})
    subtitle.insert(0, dash)
    svg = ET.Element(f'{NS}svg', {'viewBox': '-138 -66 2516 232', 'width': '629', 'height': '58'})
    svg.append(subtitle)
    for theme, title_color, accent_color in (
        ('light', '#102A9E', '#F08A0C'),
        ('dark', '#FFFFFF', '#FFB547'),
    ):
        dash.set('stroke', title_color)
        for group in subtitle.findall(f'{NS}g'):
            group.set('stroke', accent_color if group.get('class') == 'd' else title_color)
        (OUT / f'caption-subtitle-{theme}.png').write_bytes(bytes(resvg_py.svg_to_bytes(
            svg_string=ET.tostring(svg, encoding='unicode'), width=629, height=58,
        )))
        if theme == 'light':
            generate_welcome_title(mark, svg)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--brand', action='store_true', help='generate app and extension logos only')
    group.add_argument('--caption', action='store_true', help='generate the main window and welcome title artwork only')
    args = parser.parse_args()
    if args.caption:
        generate_caption_wordmark()
        return
    if args.brand:
        generate_brand_icons()
        return
    DLG.mkdir(parents=True, exist_ok=True)

    for out, symbol, color in parse_matrix(DIALOGS):
        frames = [(s, render_png_bytes(symbol, color, s)) for s in ICO_SIZES]
        write_ico(frames, DLG / f"{out}.ico")
        print(f"wrote icons/dlg/{out}.ico")

    generate_completion_icons()


if __name__ == "__main__":
    main()
