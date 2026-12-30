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

// Welcome page: opened on install and update (and once a session when WDM
// can't be reached). Texts come from _locales.
const msg = (k, fb) => {
    try { return chrome.i18n.getMessage(k) || fb; } catch (e) { return fb; }
};
// Right-to-left locales (ar, fa, he) and the page language.
document.documentElement.dir = msg("@@bidi_dir", "ltr");
document.documentElement.lang = msg("@@ui_locale", "en").replace("_", "-");
for (const el of document.querySelectorAll("[data-i18n]")) {
    el.textContent = msg(el.dataset.i18n, el.textContent);
}
const reason = new URLSearchParams(location.search).get("reason") || "install";
const show = (id, on) => document.getElementById(id).classList.toggle("hidden", !on);
show("install", reason === "install");
show("update", reason === "update");
show("missing", reason === "missing");
// Private windows need the user's permission on the extensions page.
try {
    chrome.extension.isAllowedIncognitoAccess((allowed) => show("incognito", !allowed));
} catch (e) { /* API missing (Firefox asks differently) */ }
document.getElementById("close").addEventListener("click", () => window.close());
