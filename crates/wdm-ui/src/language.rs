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

//! UI labels are translated at display time; downloads, filenames and
//! queue names stay in their original language.
use std::{collections::HashMap, sync::LazyLock};
use wdm::model::DesktopLanguage;

// Native names in the menu, so users can always find their way back.
pub(crate) const CHOICES: &[(DesktopLanguage, &str)] = &[
    (DesktopLanguage::German, "Deutsch"),
    (DesktopLanguage::English, "English"),
    (DesktopLanguage::Spanish, "Español"),
    (DesktopLanguage::French, "Français"),
    (DesktopLanguage::Italian, "Italiano"),
    (DesktopLanguage::Dutch, "Nederlands"),
    (DesktopLanguage::BrazilianPortuguese, "Português (Brasil)"),
    (DesktopLanguage::Russian, "Русский"),
    (DesktopLanguage::ChineseSimplified, "简体中文"),
    (DesktopLanguage::ChineseTraditional, "繁體中文"),
    (DesktopLanguage::Japanese, "日本語"),
    (DesktopLanguage::Korean, "한국어"),
    (DesktopLanguage::Polish, "Polski"),
    (DesktopLanguage::Turkish, "Türkçe"),
    (DesktopLanguage::Vietnamese, "Tiếng Việt"),
    (DesktopLanguage::Thai, "ไทย"),
    (DesktopLanguage::Ukrainian, "Українська"),
    (DesktopLanguage::Czech, "Čeština"),
    (DesktopLanguage::Romanian, "Română"),
    (DesktopLanguage::Hungarian, "Magyar"),
    (DesktopLanguage::Greek, "Ελληνικά"),
    (DesktopLanguage::Danish, "Dansk"),
    (DesktopLanguage::Norwegian, "Norsk"),
    (DesktopLanguage::Swedish, "Svenska"),
    (DesktopLanguage::Finnish, "Suomi"),
    (DesktopLanguage::Indonesian, "Bahasa Indonesia"),
    (DesktopLanguage::Hindi, "हिन्दी"),
    (DesktopLanguage::Malay, "Bahasa Melayu"),
    (DesktopLanguage::Bulgarian, "Български"),
    (DesktopLanguage::Serbian, "Srpski"),
    (DesktopLanguage::Slovak, "Slovenčina"),
    (DesktopLanguage::PortuguesePT, "Português (Portugal)"),
    (DesktopLanguage::Bosnian, "Bosanski"),
    (DesktopLanguage::Estonian, "Eesti"),
    (DesktopLanguage::Mongolian, "Монгол"),
    (DesktopLanguage::Georgian, "ქართული"),
];

type Catalog = HashMap<String, String>;

fn parse(json: &'static str) -> Catalog {
    serde_json::from_str(json).expect("valid built-in desktop translations")
}

static GERMAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_de.json")));
static SPANISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_es.json")));
static FRENCH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_fr.json")));
static ITALIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_it.json")));
static DUTCH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_nl.json")));
static PORTUGUESE_BR: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../lang/language_pt_br.json")));
static RUSSIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ru.json")));
static CHINESE_SIMPLIFIED: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../lang/language_zh_cn.json")));
static CHINESE_TRADITIONAL: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../lang/language_zh_tw.json")));
static JAPANESE: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ja.json")));
static KOREAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ko.json")));
static POLISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_pl.json")));
static TURKISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_tr.json")));
static VIETNAMESE: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_vi.json")));
static THAI: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_th.json")));
static UKRAINIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_uk.json")));
static CZECH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_cs.json")));
static ROMANIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ro.json")));
static HUNGARIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_hu.json")));
static GREEK: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_el.json")));
static DANISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_da.json")));
static NORWEGIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_nb.json")));
static SWEDISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_sv.json")));
static FINNISH: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_fi.json")));
static INDONESIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_id.json")));
static HINDI: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_hi.json")));
static MALAY: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ms.json")));
static BULGARIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_bg.json")));
static SERBIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_sr.json")));
static SLOVAK: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_sk.json")));
static PORTUGUESE_PT: LazyLock<Catalog> =
    LazyLock::new(|| parse(include_str!("../lang/language_pt_pt.json")));
static BOSNIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_bs.json")));
static ESTONIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_et.json")));
static MONGOLIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_mn.json")));
static GEORGIAN: LazyLock<Catalog> = LazyLock::new(|| parse(include_str!("../lang/language_ka.json")));

fn catalog(language: DesktopLanguage) -> Option<&'static Catalog> {
    match language {
        DesktopLanguage::English => None,
        DesktopLanguage::German => Some(&GERMAN),
        DesktopLanguage::Spanish => Some(&SPANISH),
        DesktopLanguage::French => Some(&FRENCH),
        DesktopLanguage::Italian => Some(&ITALIAN),
        DesktopLanguage::Dutch => Some(&DUTCH),
        DesktopLanguage::BrazilianPortuguese => Some(&PORTUGUESE_BR),
        DesktopLanguage::Russian => Some(&RUSSIAN),
        DesktopLanguage::ChineseSimplified => Some(&CHINESE_SIMPLIFIED),
        DesktopLanguage::ChineseTraditional => Some(&CHINESE_TRADITIONAL),
        DesktopLanguage::Japanese => Some(&JAPANESE),
        DesktopLanguage::Korean => Some(&KOREAN),
        DesktopLanguage::Polish => Some(&POLISH),
        DesktopLanguage::Turkish => Some(&TURKISH),
        DesktopLanguage::Vietnamese => Some(&VIETNAMESE),
        DesktopLanguage::Thai => Some(&THAI),
        DesktopLanguage::Ukrainian => Some(&UKRAINIAN),
        DesktopLanguage::Czech => Some(&CZECH),
        DesktopLanguage::Romanian => Some(&ROMANIAN),
        DesktopLanguage::Hungarian => Some(&HUNGARIAN),
        DesktopLanguage::Greek => Some(&GREEK),
        DesktopLanguage::Danish => Some(&DANISH),
        DesktopLanguage::Norwegian => Some(&NORWEGIAN),
        DesktopLanguage::Swedish => Some(&SWEDISH),
        DesktopLanguage::Finnish => Some(&FINNISH),
        DesktopLanguage::Indonesian => Some(&INDONESIAN),
        DesktopLanguage::Hindi => Some(&HINDI),
        DesktopLanguage::Malay => Some(&MALAY),
        DesktopLanguage::Bulgarian => Some(&BULGARIAN),
        DesktopLanguage::Serbian => Some(&SERBIAN),
        DesktopLanguage::Slovak => Some(&SLOVAK),
        DesktopLanguage::PortuguesePT => Some(&PORTUGUESE_PT),
        DesktopLanguage::Bosnian => Some(&BOSNIAN),
        DesktopLanguage::Estonian => Some(&ESTONIAN),
        DesktopLanguage::Mongolian => Some(&MONGOLIAN),
        DesktopLanguage::Georgian => Some(&GEORGIAN),
    }
}

pub fn text(language: DesktopLanguage, english: &str) -> &str {
    catalog(language)
        .and_then(|entries| entries.get(english))
        .map(String::as_str)
        .unwrap_or(english)
}

pub(crate) fn queue_action(language: DesktopLanguage, start: bool, name: &str) -> String {
    let message = if start {
        "Start {queue}"
    } else {
        "Stop {queue}"
    };
    text(language, message).replace("{queue}", name)
}

pub fn apply(ctx: &egui::Context, language: DesktopLanguage) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("wdm-desktop-language"), language));
}

pub fn current(ctx: &egui::Context) -> DesktopLanguage {
    ctx.data(|d| {
        d.get_temp(egui::Id::unique("wdm-desktop-language"))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_cover_the_same_labels_and_keep_substitutions() {
        for &(language, name) in CHOICES {
            let Some(entries) = catalog(language) else {
                continue;
            };
            assert_eq!(entries.len(), SPANISH.len(), "{name}");
            for key in SPANISH.keys() {
                let translated = entries.get(key).unwrap_or_else(|| panic!("{name}: {key}"));
                assert!(!translated.trim().is_empty(), "{name}: {key}");
                for token in ["%1", "{category}", "{queue}", "{version}", "&"] {
                    assert_eq!(
                        key.matches(token).count(),
                        translated.matches(token).count(),
                        "{name}: {key}"
                    );
                }
            }
        }
    }
}
