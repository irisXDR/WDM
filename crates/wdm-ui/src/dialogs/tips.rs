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

//! Tip (D147), Tip of the Day (D105) and Help (D105). Help reuses
//! D105's text area.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, Extra};
use wdm::appcore::AppCore;
use wdm::layouts::{Ctl, Dlg, K};

pub(crate) static SUPPORT_REPORT: Dlg = Dlg {
    id: 0x9524,
    cap: "Report a problem",
    w: 292,
    h: 169,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::Text,
            id: 100,
            x: 8,
            y: 8,
            w: 276,
            h: 20,
            t: "Fill in the details and copy the report into a new issue.",
            st: 0x50020000,
        },
        Ctl {
            k: K::EditMulti,
            id: 101,
            x: 8,
            y: 30,
            w: 276,
            h: 109,
            t: "",
            st: 0x50a10004,
        },
        Ctl {
            k: K::Push,
            id: 102,
            x: 127,
            y: 147,
            w: 102,
            h: 14,
            t: "Open issue tracker",
            st: 0x50010000,
        },
        Ctl {
            k: K::DefPush,
            id: 1,
            x: 234,
            y: 147,
            w: 50,
            h: 14,
            t: "Close",
            st: 0x50010001,
        },
    ],
};

pub(crate) struct ReportProblem;

impl DialogLogic for ReportProblem {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(
            101,
            &format!(
                "WDM {}\nPlatform {} ({})\n\nWhat happened\n\nSteps to reproduce\n\nExpected behavior\n",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH,
            ),
        );
    }

    fn event(&mut self, _d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 102, .. } => core
                .platform()
                .open_url("https://github.com/irisXDR/WDM/issues"),
            DEvent::Cmd { id: 1 | 2, .. } => return Act::Close,
            _ => {}
        }
        Act::None
    }
}

/// The rotating tips, in order.
const TIPS: &[&str] = &[
    "You can drag the Download panel that WDM shows on video pages to any position.",
    "Use Download Later to place files into the main queue and process them with the Scheduler.",
    "Batch downloads let you grab numbered files like img001.jpg .. img100.jpg with a single asterisk pattern.",
    "Speed Limiter caps per-file bandwidth — open it from the Downloads menu.",
    "WDM integrates with browsers through a native-messaging extension. See the extension/ folder.",
];

/// One-message notice on the D147 template, backing `ShellState::tip`
/// (find misses, scheduler quota warnings, IO errors).
pub const TIP_WIRED: &[i32] = &[1203, 1088, 1051, 1163, 1202];

pub struct Tip {
    msg: String,
}

impl Tip {
    pub fn new(msg: impl Into<String>) -> Self {
        Tip { msg: msg.into() }
    }
}

impl DialogLogic for Tip {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1203, &self.msg);
        d.show(1088, false);
        d.show(1051, false);
        d.set_txt(1163, "OK");
        d.show(1202, false);
    }

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        // Any command closes (OK, synthesized Esc, ...).
        if let DEvent::Cmd { .. } = ev {
            return Act::Close;
        }
        Act::None
    }
}

pub const TOD_WIRED: &[i32] = &[1005, 1079, 1003];

pub struct TipOfDay {
    i: usize,
}

impl TipOfDay {
    pub fn new() -> Self {
        TipOfDay { i: 0 }
    }
}

impl Default for TipOfDay {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogLogic for TipOfDay {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1005, TIPS[0]);
    }

    fn event(&mut self, d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1079 => return Act::Close,
                1003 => {
                    self.i = (self.i + 1) % TIPS.len();
                    d.set_txt(1005, TIPS[self.i]);
                }
                _ => {}
            }
        }
        Act::None
    }
}

pub(crate) const HELP_TOPIC_ID: u32 = 0x9525;

pub static HELP_TOPIC: Dlg = Dlg {
    id: HELP_TOPIC_ID,
    cap: "WDM Help",
    w: 306,
    h: 186,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::EditMulti,
            id: 1005,
            x: 8,
            y: 8,
            w: 290,
            h: 148,
            t: "",
            st: 0x50a10804,
        },
        Ctl {
            k: K::DefPush,
            id: 1079,
            x: 240,
            y: 164,
            w: 58,
            h: 14,
            t: "&Close",
            st: 0x50030001,
        },
    ],
};

#[derive(Clone, Copy)]
pub enum HelpTopic {
    Contents,
    Downloads,
    Scheduler,
    Grabber,
}

impl HelpTopic {
    pub fn title(self) -> &'static str {
        match self {
            Self::Contents => "WDM Help",
            Self::Downloads => "Download tutorial",
            Self::Scheduler => "Scheduler help",
            Self::Grabber => "Site Grabber help",
        }
    }

    fn paragraphs(self) -> &'static [&'static str] {
        match self {
            Self::Contents => &[
                "Use the Help menu to open the download tutorial or read about the Scheduler and Site Grabber. These guides are available offline.",
                "To connect a browser, open Options, select General, then choose Browser setup. Follow the instructions for your browser and reopen it after installing the extension.",
            ],
            Self::Downloads => &[
                "Choose Add URL and paste a direct download link. Confirm the file name and destination, then start the download or add it to a queue for later.",
                "To collect several links from a page, use the browser extension’s Download all links command. Review the list and select the files to send to WDM.",
                "If an address expires, select the download and choose Refresh download address. Resume after WDM receives a new link for the same file.",
            ],
            Self::Scheduler => &[
                "Open Scheduler and select a queue. On the Schedule tab, set when the queue should start and whether it should stop at a specific time.",
                "The Files in the queue tab lets you change the order and set how many downloads can run at once. Add downloads with Download Later or move existing items into the queue.",
                "A synchronization queue keeps completed items and checks them again each time it runs. WDM replaces a file after a new version finishes downloading.",
            ],
            Self::Grabber => &[
                "Open Grabber and enter a start page. Choose a project template or keep Custom settings to select the options yourself.",
                "Choose a destination, then set which pages to explore and which file types to keep. Limit the search depth and choose whether to follow links to other sites.",
                "Review the results and check the files you want. Download the checked files in Grabber or add them to the main WDM list.",
                "Use the Project menu to save the project so you can open it again or schedule another run.",
            ],
        }
    }
}

impl DialogLogic for HelpTopic {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let language = core.settings.desktop_language;
        let text = self
            .paragraphs()
            .iter()
            .map(|p| crate::language::text(language, p))
            .collect::<Vec<_>>()
            .join("\n\n");
        d.set_txt(1005, &text);
        if let Some(body) = d.ctl_mut(0, 1005) {
            body.extra = Extra::ReadOnlyText;
        }
    }

    fn event(&mut self, _: &mut DlgCtx, _: &mut AppCore, ev: DEvent) -> Act {
        if matches!(ev, DEvent::Cmd { id: 1079 | 2, .. }) {
            Act::Close
        } else {
            Act::None
        }
    }
}
