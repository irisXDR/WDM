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

//! "Choose Font...", mirroring Win32's ChooseFontW (which has no egui
//! equivalent): Font/Font style/Size columns (type-to-find field plus
//! listbox each), a Sample box rendering the picked face (its TTF registers
//! into egui on selection), and the Script combo. Families come from
//! `fontdb` (the OS font dirs), sizes mirror ChooseFont's 8-72 pt set. OK
//! writes `settings.font_name`/`font_size_pt` and applies through
//! `theme::apply_ui_font`; FontReset clears both.

use wdm::appcore::AppCore;

use crate::shell::{ShellState, StubBody, StubWin};

/// Picker state — one per open window.
pub struct FontPick {
    /// fontdb for style lookups and preview bytes.
    db: fontdb::Database,
    /// Sorted, deduped installed family names.
    pub families: Vec<String>,
    /// Text in the family field (free-typed or the picked row).
    pub family: String,
    /// Styles the family actually has, recomputed when it changes.
    pub styles: Vec<String>,
    /// Text in the style field / picked row.
    pub style: String,
    /// Point size — `settings.font_size_pt`.
    pub size: i32,
    /// Size field text (ChooseFont's editable size combo).
    pub size_txt: String,
    /// Script dropdown — ChooseFont's charset picker.
    pub script: String,
    /// "family\x00style" last registered for the sample; the egui font
    /// table is rebuilt only on an actual change.
    preview_key: String,
}

/// What the draw pass wants the shell to do after this frame.
pub enum Act {
    Keep,
    /// OK: apply `name`/`pt` and close.
    Commit {
        name: String,
        pt: i32,
        style: String,
        script: String,
    },
    /// Cancel/X: close without touching settings.
    Close,
}

const SIZES: [i32; 16] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72];

/// Script list and sample glyphs (ChooseFont's charset set).
const SCRIPTS: &[(&str, &str)] = &[
    ("Western", "AaBbYyZz"),
    ("Central European", "AaBbCc\u{10c}\u{10d}"),
    ("Cyrillic", "\u{410}\u{430}\u{411}\u{431}\u{412}\u{432}"),
    ("Greek", "\u{391}\u{3b1}\u{392}\u{3b2}\u{393}\u{3b3}"),
    ("Turkish", "AaBbCc\u{e7}\u{c7}"),
    ("Baltic", "AaBbCc\u{10c}\u{10d}"),
    ("Vietnamese", "Aa\u{102}\u{103}\u{c2}\u{e2}"),
    ("Hebrew", "\u{5d0}\u{5d1}\u{5d2}"),
    ("Arabic", "\u{623}\u{628}\u{62c}"),
    ("Thai", "\u{e01}\u{e02}\u{e04}"),
    ("Japanese", "\u{3042}\u{3044}\u{3046}\u{3048}\u{304a}"),
    ("Korean", "\u{ac00}\u{b098}\u{b2e4}\u{b77c}"),
    ("Johab", "\u{ac00}\u{b098}\u{b2e4}\u{b77c}"),
    ("Chinese GB2312", "\u{7b80}\u{4f53}\u{4e2d}\u{6587}"),
    ("Chinese Big5", "\u{7e41}\u{9ad4}\u{4e2d}\u{6587}"),
];

/// Installed family names via fontdb: OS font dirs on every platform.
fn family_names(db: &fontdb::Database) -> Vec<String> {
    let mut names: Vec<String> = db
        .faces()
        .flat_map(|f| f.families.iter().map(|(n, _)| n.clone()))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

/// The faces a family actually has, as ChooseFont's style labels.
fn styles_for(db: &fontdb::Database, family: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for f in db.faces() {
        if !f.families.iter().any(|(n, _)| n == family) {
            continue;
        }
        let s = match (f.weight.0 >= 600, f.style != fontdb::Style::Normal) {
            (false, false) => "Regular",
            (true, false) => "Bold",
            (false, true) => "Italic",
            (true, true) => "Bold Italic",
        };
        if !v.iter().any(|x| x == s) {
            v.push(s.to_string());
        }
    }
    if v.is_empty() {
        v.push("Regular".into());
    }
    v
}

/// TTF bytes and face index for a (family, style).
pub(crate) fn face_bytes(
    db: &fontdb::Database,
    family: &str,
    style: &str,
) -> Option<(Vec<u8>, u32)> {
    let want_bold = style.contains("Bold");
    let want_italic = style.contains("Italic");
    let face = db
        .faces()
        .find(|f| {
            f.families.iter().any(|(n, _)| n == family)
                && (f.weight.0 >= 600) == want_bold
                && (f.style != fontdb::Style::Normal) == want_italic
        })
        .or_else(|| {
            db.faces()
                .find(|f| f.families.iter().any(|(n, _)| n == family))
        })?;
    match &face.source {
        fontdb::Source::File(p) | fontdb::Source::SharedFile(p, _) => {
            std::fs::read(p).ok().map(|b| (b, face.index))
        }
        fontdb::Source::Binary(b) => Some((b.as_ref().as_ref().to_vec(), face.index)),
    }
}

/// Register the picked face as the `wfontpick` family so the sample
/// renders in the real font; no-op once registered.
fn ensure_preview(ui: &egui::Ui, p: &mut FontPick) {
    let key = format!("{}\u{0}{}", p.family, p.style);
    if p.preview_key == key {
        return;
    }
    let Some((bytes, index)) = face_bytes(&p.db, &p.family, &p.style) else {
        return;
    };
    let mut defs = ui.ctx().fonts(|f| f.definitions().clone());
    // Keep only the latest preview face: browsing must not pile full font
    // files into the global table.
    defs.font_data
        .retain(|k, _| !k.starts_with("wfontpick-data:"));
    let name = format!("wfontpick-data:{key}");
    let mut data = egui::FontData::from_owned(bytes);
    data.index = index;
    defs.font_data
        .insert(name.clone(), std::sync::Arc::new(data));
    defs.families
        .insert(egui::FontFamily::Name("wfontpick".into()), vec![name]);
    ui.ctx().set_fonts(defs);
    p.preview_key = key;
}

/// Tasks ▸ Choose Font — opens the picker preselected to the current
/// `font_name`/`font_size_pt` (Win32 seeds ChooseFont with lfFont).
pub fn open_font(sh: &mut ShellState, core: &AppCore) {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let family = core.settings.font_name.clone();
    let styles = styles_for(&db, &family);
    let size = if core.settings.font_size_pt > 0 {
        core.settings.font_size_pt
    } else {
        9
    };
    sh.stubs.push(StubWin {
        title: "Font".to_string(),
        body: StubBody::Font(FontPick {
            families: family_names(&db),
            // ChooseFont seeds "Regular" — the upright face is what
            // apply_ui_font will load, so preview it.
            style: styles
                .iter()
                .find(|s| **s == core.settings.font_style)
                .or_else(|| styles.iter().find(|s| *s == "Regular"))
                .or_else(|| styles.first())
                .cloned()
                .unwrap_or_default(),
            styles,
            size_txt: size.to_string(),
            size,
            family,
            script: SCRIPTS
                .iter()
                .find(|(s, _)| *s == core.settings.font_script)
                .map_or("Western", |(s, _)| *s)
                .into(),
            preview_key: String::new(),
            db,
        }),
        open: true,
    });
}

/// One frame of the picker body — ChooseFont's shape: three
/// field+listbox columns, Sample group, Script combo, OK/Cancel.
pub fn draw(ui: &mut egui::Ui, p: &mut FontPick) -> Act {
    let mut act = Act::Keep;
    ui.horizontal(|ui| {
        // Font column — typing a prefix selects + scrolls to the
        // first matching family, like ChooseFont's listbox.
        ui.vertical(|ui| {
            ui.label("Font:");
            let mut jump: Option<usize> = None;
            if ui
                .add(egui::TextEdit::singleline(&mut p.family).desired_width(150.0))
                .changed()
            {
                let needle = p.family.to_lowercase();
                match p
                    .families
                    .iter()
                    .position(|n| n.to_lowercase().starts_with(&needle))
                {
                    Some(i) => {
                        p.styles = styles_for(&p.db, &p.families[i]);
                        jump = Some(i);
                    }
                    None => p.styles = styles_for(&p.db, &p.family),
                }
            }
            egui::ScrollArea::vertical()
                .id_salt("fontpick-fam")
                .max_height(110.0)
                .show(ui, |ui| {
                    ui.set_min_width(150.0);
                    for (i, name) in p.families.iter().enumerate() {
                        let sel = p.family == *name || jump == Some(i);
                        let resp = ui.selectable_label(sel, name);
                        if jump == Some(i) {
                            resp.scroll_to_me(Some(egui::Align::Center));
                        }
                        if resp.clicked() {
                            p.family = name.clone();
                            p.styles = styles_for(&p.db, name);
                            p.style = p
                                .styles
                                .iter()
                                .find(|s| *s == "Regular")
                                .or_else(|| p.styles.first())
                                .cloned()
                                .unwrap_or_default();
                        }
                    }
                });
        });
        // Font style column
        ui.vertical(|ui| {
            ui.label("Font style:");
            ui.add(egui::TextEdit::singleline(&mut p.style).desired_width(90.0));
            egui::ScrollArea::vertical()
                .id_salt("fontpick-style")
                .max_height(110.0)
                .show(ui, |ui| {
                    ui.set_min_width(90.0);
                    for s in p.styles.clone() {
                        if ui.selectable_label(p.style == s, &s).clicked() {
                            p.style = s;
                        }
                    }
                });
        });
        // Size column
        ui.vertical(|ui| {
            ui.label("Size:");
            if ui
                .add(egui::TextEdit::singleline(&mut p.size_txt).desired_width(48.0))
                .changed()
            {
                if let Ok(v) = p.size_txt.trim().parse::<i32>() {
                    if v > 0 {
                        p.size = v;
                    }
                }
            }
            egui::ScrollArea::vertical()
                .id_salt("fontpick-size")
                .max_height(110.0)
                .show(ui, |ui| {
                    ui.set_min_width(48.0);
                    for pt in SIZES {
                        if ui.selectable_label(p.size == pt, format!("{pt}")).clicked() {
                            p.size = pt;
                            p.size_txt = pt.to_string();
                        }
                    }
                });
        });
    });
    // Sample — the real picked face when fontdb can read it.
    ensure_preview(ui, p);
    let (has_preview, sample) = (
        !p.preview_key.is_empty(),
        SCRIPTS
            .iter()
            .find(|(n, _)| *n == p.script)
            .map(|(_, s)| *s)
            .unwrap_or("AaBbYyZz"),
    );
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(310.0);
        ui.set_min_height(52.0);
        ui.label("Sample");
        let mut rt = egui::RichText::new(sample).size((p.size.max(6)) as f32);
        if has_preview {
            rt = rt.family(egui::FontFamily::Name("wfontpick".into()));
        }
        ui.label(rt);
    });
    // Script combo — ChooseFont's charset list.
    ui.horizontal(|ui| {
        ui.label("Script:");
        egui::ComboBox::from_id_salt("fontpick-script")
            .selected_text(&p.script)
            .width(140.0)
            .show_ui(ui, |ui| {
                for (name, _) in SCRIPTS {
                    ui.selectable_value(&mut p.script, (*name).to_string(), *name);
                }
            });
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button("OK").clicked() && !p.family.is_empty() {
            // ChooseFont commits the highlighted family: resolve the typed
            // text to an exact match first, then the prefix the list jumped
            // to, never the raw prefix.
            let needle = p.family.to_lowercase();
            let name = p
                .families
                .iter()
                .find(|n| n.eq_ignore_ascii_case(&p.family))
                .or_else(|| {
                    p.families
                        .iter()
                        .find(|n| n.to_lowercase().starts_with(&needle))
                })
                .cloned();
            if let Some(name) = name {
                act = Act::Commit {
                    name,
                    pt: p.size.max(1),
                    style: p
                        .styles
                        .iter()
                        .find(|s| s.eq_ignore_ascii_case(&p.style))
                        .cloned()
                        .unwrap_or_else(|| "Regular".into()),
                    script: p.script.clone(),
                };
            }
        }
        if ui.button("Cancel").clicked() {
            act = Act::Close;
        }
    });
    act
}

/// Windows LOGFONT character set for the script shown in the font chooser.
pub(crate) fn charset(script: &str) -> u32 {
    match script {
        "Western" => 0,
        "Central European" => 238,
        "Cyrillic" => 204,
        "Greek" => 161,
        "Turkish" => 162,
        "Baltic" => 186,
        "Vietnamese" => 163,
        "Hebrew" => 177,
        "Arabic" => 178,
        "Thai" => 222,
        "Japanese" => 128,
        "Korean" => 129,
        "Johab" => 130,
        "Chinese GB2312" => 134,
        "Chinese Big5" => 136,
        _ => 1,
    }
}
