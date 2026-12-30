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

//! Win32 plumbing for the branded main caption: frame extension, hit-test
//! subclassing and press tracking. Painting stays in wdm-ui; the OS keeps
//! the frame, the window title and the system-menu actions.
use std::{
    mem::{size_of, zeroed},
    ptr::{null_mut, NonNull},
};

use winapi::shared::{
    minwindef::{LPARAM, LRESULT, UINT, WPARAM},
    windef::{HWND, POINT, RECT},
};
use winapi::um::{
    commctrl::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    dwmapi::{DwmDefWindowProc, DwmExtendFrameIntoClientArea},
    uxtheme::MARGINS,
    winuser::*,
};

const SUBCLASS_ID: usize = 1;
const BUTTON_WIDTH: i32 = 46;
const PRESS_PROP: [u16; 13] = [87, 68, 77, 95, 67, 97, 112, 80, 114, 101, 115, 115, 0]; // WDM_CapPress

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Minimize = 1,
    Maximize = 2,
    Close = 3,
}

impl Button {
    pub const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    fn from_hit(hit: isize) -> Option<Self> {
        match hit {
            HTMINBUTTON => Some(Self::Minimize),
            HTMAXBUTTON => Some(Self::Maximize),
            HTCLOSE => Some(Self::Close),
            _ => None,
        }
    }

    fn hit(self) -> isize {
        match self {
            Self::Minimize => HTMINBUTTON,
            Self::Maximize => HTMAXBUTTON,
            Self::Close => HTCLOSE,
        }
    }
}

pub struct CaptionFrame(NonNull<winapi::shared::windef::HWND__>);

impl CaptionFrame {
    /// Extend only the top of the native frame into the application's client area.
    ///
    /// # Safety
    /// `hwnd` must be the live main-window handle and called on its owning thread.
    /// Use the returned frame only on that thread and while the window is live.
    pub unsafe fn install(hwnd: isize) -> Option<Self> {
        let hwnd = NonNull::new(hwnd as HWND)?;
        let mut hc: HIGHCONTRASTW = zeroed();
        hc.cbSize = size_of::<HIGHCONTRASTW>() as u32;
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            (&mut hc as *mut HIGHCONTRASTW).cast(),
            0,
        ) == 0
            || hc.dwFlags & HCF_HIGHCONTRASTON != 0
            || SetWindowSubclass(hwnd.as_ptr(), Some(caption_proc), SUBCLASS_ID, 0) == 0
        {
            return None;
        }
        let applied = extend(hwnd.as_ptr())
            && SetWindowPos(
                hwnd.as_ptr(),
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            ) != 0;
        if !applied {
            RemoveWindowSubclass(hwnd.as_ptr(), Some(caption_proc), SUBCLASS_ID);
            DwmExtendFrameIntoClientArea(hwnd.as_ptr(), &zeroed());
            return None;
        }
        Some(Self(hwnd))
    }

    pub fn dpi(&self) -> u32 {
        unsafe { dpi(self.0.as_ptr()) }
    }

    pub fn height_px(&self) -> i32 {
        unsafe { caption_px(self.0.as_ptr()) }
    }

    pub fn top_inset_px(&self) -> i32 {
        unsafe { top_inset(self.0.as_ptr()) }
    }

    pub fn button_width_px(&self) -> i32 {
        unsafe { button_width(self.0.as_ptr()) }
    }

    pub fn button_state(&self) -> (Option<Button>, Option<Button>, bool) {
        let hwnd = self.0.as_ptr();
        unsafe {
            let mut p: POINT = zeroed();
            let hover = if GetCursorPos(&mut p) != 0
                && WindowFromPoint(p) == hwnd
                && ScreenToClient(hwnd, &mut p) != 0
            {
                button_at(hwnd, p)
            } else {
                None
            };
            (hover, pressed(hwnd), IsZoomed(hwnd) != 0)
        }
    }
}

unsafe fn dpi(hwnd: HWND) -> u32 {
    let dpi = GetDpiForWindow(hwnd);
    if dpi == 0 {
        96
    } else {
        dpi
    }
}

unsafe fn caption_px(hwnd: HWND) -> i32 {
    GetSystemMetricsForDpi(SM_CYCAPTION, dpi(hwnd)).max(1)
}

unsafe fn top_inset(hwnd: HWND) -> i32 {
    if IsZoomed(hwnd) != 0 {
        0
    } else {
        let dpi = dpi(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

unsafe fn extend(hwnd: HWND) -> bool {
    DwmExtendFrameIntoClientArea(
        hwnd,
        &MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: caption_px(hwnd) + top_inset(hwnd),
            cyBottomHeight: 0,
        },
    ) >= 0
}

unsafe fn button_width(hwnd: HWND) -> i32 {
    (BUTTON_WIDTH * dpi(hwnd) as i32 + 48) / 96
}

unsafe fn button_at(hwnd: HWND, p: POINT) -> Option<Button> {
    let mut client: RECT = zeroed();
    let top = top_inset(hwnd);
    if GetClientRect(hwnd, &mut client) == 0
        || !(top..top + caption_px(hwnd)).contains(&p.y)
        || !(0..client.right).contains(&p.x)
    {
        return None;
    }
    match (client.right - 1 - p.x) / button_width(hwnd) {
        0 => Some(Button::Close),
        1 => Some(Button::Maximize),
        2 => Some(Button::Minimize),
        _ => None,
    }
}

fn message_point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

unsafe fn pressed(hwnd: HWND) -> Option<Button> {
    match GetPropW(hwnd, PRESS_PROP.as_ptr()) as usize {
        1 => Some(Button::Minimize),
        2 => Some(Button::Maximize),
        3 => Some(Button::Close),
        _ => None,
    }
}

unsafe fn finish_press(hwnd: HWND, p: POINT) {
    let down = pressed(hwnd);
    RemovePropW(hwnd, PRESS_PROP.as_ptr());
    if GetCapture() == hwnd {
        ReleaseCapture();
    }
    InvalidateRect(hwnd, null_mut(), 0);
    if let Some(button) = down.filter(|b| Some(*b) == button_at(hwnd, p)) {
        let command = match button {
            Button::Minimize => SC_MINIMIZE,
            Button::Maximize if IsZoomed(hwnd) != 0 => SC_RESTORE,
            Button::Maximize => SC_MAXIMIZE,
            Button::Close => SC_CLOSE,
        };
        PostMessageW(hwnd, WM_SYSCOMMAND, command as WPARAM, 0);
    }
}

unsafe extern "system" fn caption_proc(
    hwnd: HWND,
    msg: UINT,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE if lp != 0 => {
            // RECT is also the first member of NCCALCSIZE_PARAMS when wp is TRUE.
            let rect = lp as *mut RECT;
            let outer_top = (*rect).top;
            DefSubclassProc(hwnd, msg, wp, lp);
            // Reclaim the whole visible top band. Subtracting only the caption
            // height leaves the native buttons clipped into the restored top edge.
            if IsZoomed(hwnd) != 0 {
                (*rect).top -= caption_px(hwnd);
            } else {
                (*rect).top = outer_top;
            }
            return 0;
        }
        WM_NCHITTEST => {
            let mut p = message_point(lp);
            let in_client = ScreenToClient(hwnd, &mut p) != 0;
            // Keep the platform's resize edges; replace only hit targets in the caption row.
            let sys = DefSubclassProc(hwnd, msg, wp, lp);
            let top = top_inset(hwnd);
            if in_client
                && matches!(
                    sys,
                    HTCLIENT | HTCAPTION | HTSYSMENU | HTMINBUTTON | HTMAXBUTTON | HTCLOSE
                )
            {
                if (0..top).contains(&p.y) {
                    return HTTOP as LRESULT;
                }
                if (top..top + caption_px(hwnd)).contains(&p.y) {
                    if let Some(button) = button_at(hwnd, p) {
                        return button.hit() as LRESULT;
                    }
                    let icon_end = GetSystemMetricsForDpi(SM_CXSMICON, dpi(hwnd))
                        + 16 * dpi(hwnd) as i32 / 96;
                    return (if (0..icon_end).contains(&p.x) {
                        HTSYSMENU
                    } else {
                        HTCAPTION
                    }) as LRESULT;
                }
                if Button::from_hit(sys).is_some() {
                    return HTCLIENT as LRESULT;
                }
            }
            return sys;
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => {
            if msg == WM_NCMOUSEMOVE && Button::from_hit(wp as isize).is_some() {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
            InvalidateRect(hwnd, null_mut(), 0);
            let mut result = 0;
            if DwmDefWindowProc(hwnd, msg, wp, lp, &mut result) != 0 {
                return result;
            }
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
            if let Some(button) = Button::from_hit(wp as isize) {
                if SetPropW(hwnd, PRESS_PROP.as_ptr(), button as usize as _) != 0 {
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, null_mut(), 0);
                    return 0;
                }
            }
        }
        WM_MOUSEMOVE if pressed(hwnd).is_some() => {
            InvalidateRect(hwnd, null_mut(), 0);
        }
        WM_LBUTTONUP | WM_NCLBUTTONUP if pressed(hwnd).is_some() => {
            let mut p = message_point(lp);
            if msg == WM_NCLBUTTONUP {
                ScreenToClient(hwnd, &mut p);
            }
            finish_press(hwnd, p);
            return 0;
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if RemovePropW(hwnd, PRESS_PROP.as_ptr()) as usize != 0 {
                if msg == WM_CANCELMODE && GetCapture() == hwnd {
                    ReleaseCapture();
                }
                InvalidateRect(hwnd, null_mut(), 0);
            }
        }
        WM_DPICHANGED | WM_DWMCOMPOSITIONCHANGED => {
            let result = DefSubclassProc(hwnd, msg, wp, lp);
            extend(hwnd);
            return result;
        }
        WM_NCDESTROY => {
            RemovePropW(hwnd, PRESS_PROP.as_ptr());
            RemoveWindowSubclass(hwnd, Some(caption_proc), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}
