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

//! Site/proxy authorization (D279): 401 site / 407 proxy credentials.
//! Non-modal, one per item (enforced core-side by `auth_open`). OK installs
//! the credentials and resumes; Cancel/X leaves the item parked on
//! AUTH_STATUS. `auth_closed` releases the slot on any close path.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::engine::AuthReq;
use wdm::model::SiteLogin;
use wdm::util;

pub const TEMPLATE: u32 = 279;
pub const WIRED: &[i32] = &[1536, 1535, 1532, 1533, 1534, 1, 2];

pub struct AuthDlg {
    id: u64,
    req: AuthReq,
    retry: bool,
}

impl AuthDlg {
    pub fn new(id: u64, req: AuthReq, retry: bool) -> Self {
        AuthDlg { id, req, retry }
    }

    /// Window title: "Connecting to the site" or "...proxy".
    pub fn title(req: &AuthReq) -> &'static str {
        if req.proxy {
            "Connecting to the proxy"
        } else {
            "Connecting to the site"
        }
    }
}

impl DialogLogic for AuthDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.retry {
            d.set_txt(
                1536,
                "The server rejected the user name and password. Type your user name and password.",
            );
        }
        // The realm is remote text from WWW-Authenticate: strip control
        // chars (\r\n, tabs) that could restyle the prompt, and cap it.
        let realm = if self.req.realm.is_empty() {
            self.req.host.clone()
        } else {
            self.req
                .realm
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect()
        };
        d.set_txt(1535, &format!("Realm: {}", realm));
        // Known logins for this host feed the combo; the item's own
        // login (or the first known) pre-fills the fields.
        let host = self.req.host.clone();
        let known: Vec<SiteLogin> = core
            .settings
            .site_logins
            .iter()
            .filter(|l| util::host_matches(&l.host, &host) || util::host_of(&l.host) == host)
            .cloned()
            .collect();
        for l in &known {
            d.combo_add(1532, &l.user);
        }
        let pre = core
            .items
            .iter()
            .find(|i| i.id == self.id)
            .and_then(|i| i.login.clone());
        if let Some((u, p)) = &pre {
            d.set_txt(1532, u);
            d.set_txt(1533, p);
        } else if let Some(l) = known.first() {
            d.set_txt(1532, &l.user);
            d.set_txt(1533, &l.pass);
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id: cid, .. } = ev {
            match cid {
                1 => {
                    let (u, p) = (d.txt(1532), d.txt(1533));
                    let save = d.chk(1534);
                    if !u.is_empty() {
                        if self.req.proxy {
                            core.auth_proxy_ok(u, p, save);
                        } else {
                            core.auth_login_ok(self.id, u, p, save);
                        }
                    }
                    // X/Esc also releases the auth_open slot with Cancel
                    // semantics (the item stays parked on AUTH_STATUS).
                    core.auth_closed(self.id);
                    return Act::Close;
                }
                2 => {
                    core.auth_closed(self.id);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
