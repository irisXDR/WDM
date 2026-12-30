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

//! "Advanced proxy settings" (D369): four endpoint groups (HTTP/HTTPS/FTP/
//! SOCKS) editing a working copy of `settings.proxy`. "Get system" fills
//! each group from the resolved system proxy; OK writes them back.
//! - `new_wc`: the Options Proxy page, shared copy plus dirty flag.
//! - `new_direct`: commits to settings and the engine's live proxy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::model::{Endpoint, ProxyCfg, SocksCfg};

pub const TEMPLATE: u32 = 369;
pub const WIRED: &[i32] = &[
    1102, 1103, 1104, 1105, 1106, 1118, 1119, 1121, 1130, 1131, 1108, 1109, 1110, 1111, 1112, 1779,
    1803, 1804, 1805, 1806, 1780, 1781, 1833, 1863, 1, 2,
];

/// Port as text: empty for 0.
fn port_txt(port: u16) -> String {
    if port == 0 {
        String::new()
    } else {
        port.to_string()
    }
}

/// Checkbox plus host/port/user/pass ids for one endpoint group.
struct EpIds {
    ck: i32,
    h: i32,
    pt: i32,
    u: i32,
    p: i32,
}

const G_HTTP: EpIds = EpIds {
    ck: 1102,
    h: 1103,
    pt: 1104,
    u: 1105,
    p: 1106,
};
const G_HTTPS: EpIds = EpIds {
    ck: 1118,
    h: 1119,
    pt: 1121,
    u: 1130,
    p: 1131,
};
const G_FTP: EpIds = EpIds {
    ck: 1108,
    h: 1109,
    pt: 1110,
    u: 1111,
    p: 1112,
};
const G_SOCKS: EpIds = EpIds {
    ck: 1779,
    h: 1803,
    pt: 1804,
    u: 1805,
    p: 1806,
};

impl EpIds {
    /// Endpoint when the group checkbox is on AND host parses; else None.
    fn read(&self, d: &mut DlgCtx) -> Option<Endpoint> {
        if !d.chk(self.ck) {
            return None;
        }
        let ep = Endpoint {
            host: d.txt(self.h).trim().to_string(),
            port: d.txt(self.pt).trim().parse().unwrap_or(0),
            user: d.txt(self.u),
            pass: d.txt(self.p),
        };
        ep.is_set().then_some(ep)
    }

    fn write(&self, d: &mut DlgCtx, ep: &Endpoint) {
        d.set_chk(self.ck, true);
        d.set_txt(self.h, &ep.host);
        d.set_txt(self.pt, &ep.port.to_string());
    }
}

pub struct AdvProxy {
    /// Shared working copy (the Options arm keeps `wc.proxy`).
    wc: Rc<RefCell<ProxyCfg>>,
    /// Set on OK so the Options page refetches the proxy copy.
    dirty: Option<Rc<Cell<bool>>>,
    socks4_proxy_dns: bool,
    /// Standalone arm: commit settings + engine live proxy on OK.
    direct: bool,
}

impl AdvProxy {
    /// Options proxy-page arm.
    pub fn new_wc(wc: Rc<RefCell<ProxyCfg>>, dirty: Rc<Cell<bool>>) -> Self {
        AdvProxy {
            wc,
            dirty: Some(dirty),
            socks4_proxy_dns: true,
            direct: false,
        }
    }

    /// Immediate-commit arm.
    pub fn new_direct() -> Self {
        AdvProxy {
            wc: Rc::new(RefCell::new(ProxyCfg::default())),
            dirty: None,
            socks4_proxy_dns: true,
            direct: true,
        }
    }
}

fn fill_ep(d: &mut DlgCtx, g: &EpIds, ep: &Option<Endpoint>) {
    d.set_chk(g.ck, ep.is_some());
    if let Some(e) = ep {
        d.set_txt(g.h, &e.host);
        d.set_txt(g.pt, &port_txt(e.port));
        d.set_txt(g.u, &e.user);
        d.set_txt(g.p, &e.pass);
    }
}

impl DialogLogic for AdvProxy {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.wc.borrow_mut() = core.settings.proxy.clone();
        }
        let c = self.wc.borrow();
        fill_ep(d, &G_HTTP, &c.adv_http);
        fill_ep(d, &G_HTTPS, &c.adv_https);
        fill_ep(d, &G_FTP, &c.adv_ftp);
        self.socks4_proxy_dns = c.socks4_proxy_dns;
        let v4 = c.socks.as_ref().is_some_and(|s| s.version == 4);
        d.set_chk(1833, !v4 || self.socks4_proxy_dns);
        d.enable(1833, v4);
        d.set_chk(G_SOCKS.ck, c.socks.is_some());
        if let Some(s) = &c.socks {
            d.set_txt(G_SOCKS.h, &s.ep.host);
            d.set_txt(G_SOCKS.pt, &port_txt(s.ep.port));
            d.set_txt(G_SOCKS.u, &s.ep.user);
            d.set_txt(G_SOCKS.p, &s.ep.pass);
        }
        d.set_chk(
            1781,
            c.socks.as_ref().map(|s| s.version != 4).unwrap_or(true),
        );
        d.set_chk(
            1780,
            c.socks.as_ref().map(|s| s.version == 4).unwrap_or(false),
        );
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1779..=1781 => {
                    let v4 = d.chk(1780);
                    d.enable(1833, d.chk(1779) && v4);
                    d.set_chk(1833, !v4 || self.socks4_proxy_dns);
                }
                1833 => self.socks4_proxy_dns = d.chk(1833),
                1863 => {
                    // "Get system": fill from the resolved system proxy.
                    let sys = wdm::net::SystemProxy::get();
                    if let Some(ep) = sys.http.as_ref().or(sys.https.as_ref()) {
                        G_HTTP.write(d, ep);
                        G_HTTPS.write(d, sys.https.as_ref().unwrap_or(ep));
                    }
                    if let Some(s) = &sys.socks {
                        G_SOCKS.write(d, &s.ep);
                        d.set_chk(1780, s.version == 4);
                        d.set_chk(1781, s.version != 4);
                        d.enable(1833, s.version == 4);
                        d.set_chk(1833, s.version != 4 || self.socks4_proxy_dns);
                    }
                }
                1 => {
                    {
                        let mut c = self.wc.borrow_mut();
                        c.socks4_proxy_dns = if d.chk(1780) {
                            d.chk(1833)
                        } else {
                            self.socks4_proxy_dns
                        };
                        c.adv_http = G_HTTP.read(d);
                        c.adv_https = G_HTTPS.read(d);
                        c.adv_ftp = G_FTP.read(d);
                        c.socks = G_SOCKS.read(d).map(|ep| SocksCfg {
                            ep,
                            version: if d.chk(1780) { 4 } else { 5 },
                        });
                    }
                    if self.direct {
                        core.settings.proxy = self.wc.borrow().clone();
                        core.engine.set_proxy(&core.settings.proxy);
                        core.save_state();
                    }
                    if let Some(f) = &self.dirty {
                        f.set(true);
                    }
                    return Act::Close;
                }
                2 => return Act::Close,
                _ => {}
            }
        }
        Act::None
    }
}
