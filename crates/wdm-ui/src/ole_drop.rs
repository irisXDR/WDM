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

//! OLE URL drops, the Win32 `IDropTarget` behind a channel. egui/winit
//! only surfaces CF_HDROP as `dropped_files`; browser link drags
//! (UniformResourceLocatorW, CF_UNICODETEXT, CF_TEXT) never reach it. We
//! register our own OLE drop target on the floating drop-target window:
//! RevokeDragDrop clears winit's registration first, and ours carries
//! HDROP too, so file drops keep working through the same payload enum.
//! Off Windows this module is a no-op state holder (the `dropped_files`
//! path still works for file drops).

use wdm::appcore::AppCore;

/// What the registered IDropTarget delivers, drained on the frame loop
/// like the Win32 drop handler ran on the message pump.
#[cfg(windows)]
pub enum Msg {
    /// URL/text drag — feeds `core.add_urls_from_text`.
    Text(String),
    /// OLE HDROP — feeds `core.add_urls_from_files`.
    Files(Vec<std::path::PathBuf>),
    /// DragEnter(usable)/DragLeave — paints "Drop!" on the target.
    Hover(bool),
}

/// Channel and registration bookkeeping (`ShellState::ole`).
pub struct State {
    #[cfg(windows)]
    tx: Option<std::sync::mpsc::Sender<Msg>>,
    #[cfg(windows)]
    rx: Option<std::sync::mpsc::Receiver<Msg>>,
    /// HWND the target registered on (0 until the viewport's native window
    /// is found).
    #[cfg(windows)]
    pub hwnd: isize,
    /// OLE drag hover; the floating target paints its highlight from it.
    pub hover: bool,
}

impl State {
    pub fn new() -> State {
        State {
            #[cfg(windows)]
            tx: None,
            #[cfg(windows)]
            rx: None,
            #[cfg(windows)]
            hwnd: 0,
            hover: false,
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Drain queued OLE drops into the core. No-op off Windows.
pub fn drain(state: &mut State, core: &mut AppCore) {
    #[cfg(windows)]
    while let Some(msg) = state.rx.as_ref().and_then(|r| r.try_recv().ok()) {
        match msg {
            Msg::Text(t) => {
                core.batch_saves(|c| c.add_urls_from_text(&t));
            }
            Msg::Files(paths) => {
                core.add_urls_from_files(&paths);
            }
            Msg::Hover(on) => state.hover = on,
        }
    }
    #[cfg(not(windows))]
    let _ = (state, core);
}

#[cfg(windows)]
mod imp {
    use super::{Msg, State};
    use std::path::PathBuf;
    use winapi::shared::guiddef::IsEqualGUID;
    use winapi::shared::minwindef::ULONG;
    use winapi::shared::winerror::{E_NOINTERFACE, E_POINTER, S_OK};
    use winapi::shared::wtypes::DVASPECT_CONTENT;
    use winapi::um::objidl::{self, IDataObject, FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
    use winapi::um::oleidl::{self, IDropTarget};
    use winapi::um::unknwnbase::IUnknown;
    use winapi::um::winuser::{
        FindWindowW, RegisterClipboardFormatA, RegisterClipboardFormatW, CF_HDROP, CF_TEXT,
        CF_UNICODETEXT,
    };
    use winapi::um::{ole2, winbase};
    use winapi::Interface;

    /// Minimal COM drop target, layout-compatible with `IDropTarget`
    /// (lpVtbl first). The sender clone outlives the object; OLE releases
    /// the box on teardown. `feedback` marks the floating instance, which
    /// sends Hover messages.
    #[repr(C)]
    struct OleDrop {
        vtbl: *const oleidl::IDropTargetVtbl,
        refs: std::cell::Cell<u32>,
        tx: std::sync::mpsc::Sender<Msg>,
        feedback: bool,
    }

    extern "system" {
        // winapi doesn't surface ole32!ReleaseStgMedium
        fn ReleaseStgMedium(pmedium: *mut objidl::STGMEDIUM);
    }

    impl OleDrop {
        fn boxed(tx: std::sync::mpsc::Sender<Msg>, feedback: bool) -> *mut OleDrop {
            static VT: oleidl::IDropTargetVtbl = oleidl::IDropTargetVtbl {
                parent: winapi::um::unknwnbase::IUnknownVtbl {
                    QueryInterface: dt_query_interface,
                    AddRef: dt_add_ref,
                    Release: dt_release,
                },
                DragEnter: dt_drag_enter,
                DragOver: dt_drag_over,
                DragLeave: dt_drag_leave,
                Drop: dt_drop,
            };
            Box::into_raw(Box::new(OleDrop {
                vtbl: &VT,
                refs: std::cell::Cell::new(1),
                tx,
                feedback,
            }))
        }

        unsafe fn hover(&self, on: bool) {
            if self.feedback {
                let _ = self.tx.send(Msg::Hover(on));
            }
        }
    }

    const IID_IUNKNOWN: winapi::shared::guiddef::GUID = winapi::shared::guiddef::GUID {
        Data1: 0,
        Data2: 0,
        Data3: 0,
        Data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    unsafe extern "system" fn dt_query_interface(
        this: *mut IUnknown,
        riid: winapi::shared::guiddef::REFIID,
        ppv: *mut *mut winapi::ctypes::c_void,
    ) -> winapi::shared::ntdef::HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        if IsEqualGUID(&*riid, &IID_IUNKNOWN) || IsEqualGUID(&*riid, &IDropTarget::uuidof()) {
            *ppv = this as *mut _;
            ((*(*this).lpVtbl).AddRef)(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn dt_add_ref(this: *mut IUnknown) -> ULONG {
        let d = this as *mut OleDrop;
        let r = (*d).refs.get() + 1;
        (*d).refs.set(r);
        r
    }

    unsafe extern "system" fn dt_release(this: *mut IUnknown) -> ULONG {
        let d = this as *mut OleDrop;
        let r = (*d).refs.get().saturating_sub(1);
        (*d).refs.set(r);
        if r == 0 {
            drop(Box::from_raw(d));
        }
        r
    }

    /// Probe: does this data object carry anything we can turn into a
    /// URL? QueryGetData asks without transferring the storage medium.
    unsafe fn dt_usable(data: *mut IDataObject) -> bool {
        for cf in [
            cf_inet_url_w(),
            cf_inet_url_a(),
            CF_UNICODETEXT as u16,
            CF_TEXT as u16,
            CF_HDROP as u16,
        ] {
            let fmt = FORMATETC {
                cfFormat: cf,
                ptd: std::ptr::null(),
                dwAspect: DVASPECT_CONTENT,
                lindex: -1,
                tymed: TYMED_HGLOBAL,
            };
            if (*data).QueryGetData(&fmt) == S_OK {
                return true;
            }
        }
        false
    }

    unsafe extern "system" fn dt_drag_enter(
        this: *mut IDropTarget,
        data: *const IDataObject,
        _keys: u32,
        _pt: *const winapi::shared::windef::POINTL,
        effect: *mut u32,
    ) -> winapi::shared::ntdef::HRESULT {
        *effect = if !data.is_null() && dt_usable(data as *mut _) {
            (*(this as *mut OleDrop)).hover(true);
            oleidl::DROPEFFECT_COPY
        } else {
            oleidl::DROPEFFECT_NONE
        };
        S_OK
    }

    unsafe extern "system" fn dt_drag_over(
        _this: *mut IDropTarget,
        _keys: u32,
        _pt: *const winapi::shared::windef::POINTL,
        effect: *mut u32,
    ) -> winapi::shared::ntdef::HRESULT {
        *effect = oleidl::DROPEFFECT_COPY;
        S_OK
    }

    unsafe extern "system" fn dt_drag_leave(
        this: *mut IDropTarget,
    ) -> winapi::shared::ntdef::HRESULT {
        (*(this as *mut OleDrop)).hover(false);
        S_OK
    }

    unsafe extern "system" fn dt_drop(
        this: *mut IDropTarget,
        data: *const IDataObject,
        _keys: u32,
        _pt: *const winapi::shared::windef::POINTL,
        effect: *mut u32,
    ) -> winapi::shared::ntdef::HRESULT {
        *effect = oleidl::DROPEFFECT_COPY;
        let d = this as *mut OleDrop;
        (*d).hover(false);
        let tx = &(*d).tx;
        if data.is_null() {
            return S_OK;
        }
        let data = data as *mut IDataObject;
        // Browser link formats first, then raw text, then files.
        if let Some(t) = ole_get_hglobal_text(data, cf_inet_url_w(), false)
            .or_else(|| ole_get_hglobal_text(data, CF_UNICODETEXT as u16, false))
            .or_else(|| ole_get_hglobal_text(data, cf_inet_url_a(), true))
            .or_else(|| ole_get_hglobal_text(data, CF_TEXT as u16, true))
        {
            let _ = tx.send(Msg::Text(t));
            return S_OK;
        }
        if let Some(paths) = ole_get_hdrop(data) {
            let _ = tx.send(Msg::Files(paths));
        }
        S_OK
    }

    /// Registered clipboard format for browser URL drags — W and A
    /// variants (Chrome/Edge/Firefox all offer UniformResourceLocatorW).
    fn cf_inet_url_w() -> u16 {
        let n: Vec<u16> = "UniformResourceLocatorW"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe { RegisterClipboardFormatW(n.as_ptr()) as u16 }
    }

    fn cf_inet_url_a() -> u16 {
        let n = std::ffi::CString::new("UniformResourceLocator").unwrap();
        unsafe { RegisterClipboardFormatA(n.as_ptr()) as u16 }
    }

    /// GetData(HGLOBAL) → String. `ansi` decodes bytes as ANSI
    /// (codepage), otherwise UTF-16. The medium is always released.
    unsafe fn ole_get_hglobal_text(data: *mut IDataObject, cf: u16, ansi: bool) -> Option<String> {
        let fmt = FORMATETC {
            cfFormat: cf,
            ptd: std::ptr::null(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL,
        };
        let mut med: STGMEDIUM = std::mem::zeroed();
        if (*data).GetData(&fmt, &mut med) != S_OK {
            return None;
        }
        // A hostile IDataObject may answer a different medium than
        // asked — TYMED_ISTREAM would put a COM pointer in `med.u`,
        // and GlobalLock on it is a crash. Only proceed on a real
        // HGLOBAL payload.
        if med.tymed != TYMED_HGLOBAL {
            ReleaseStgMedium(&mut med);
            return None;
        }
        // winapi's STGMEDIUM.u is *mut STGMEDIUM_u — the field's bits
        // are the union payload: for HGLOBAL mediums that IS the
        // handle.
        let hg = med.u as winapi::shared::minwindef::HGLOBAL;
        let out = if hg.is_null() {
            None
        } else {
            let p = winbase::GlobalLock(hg);
            if p.is_null() {
                None
            } else {
                // Bound the scan by the allocation, not just the
                // terminator: a non-terminated buffer must not be read past
                // its end.
                let sz = winbase::GlobalSize(hg) as usize;
                let s = if ansi {
                    let mut v = Vec::new();
                    let mut q = p as *const u8;
                    while v.len() < sz.min(1 << 20) && *q != 0 {
                        v.push(*q);
                        q = q.add(1);
                    }
                    String::from_utf8_lossy(&v).to_string()
                } else {
                    let mut v = Vec::new();
                    let mut q = p as *const u16;
                    while v.len() < (sz / 2).min(1 << 20) && *q != 0 {
                        v.push(*q);
                        q = q.add(1);
                    }
                    String::from_utf16_lossy(&v)
                };
                winbase::GlobalUnlock(hg);
                Some(s)
            }
        };
        ReleaseStgMedium(&mut med);
        out
    }

    /// CF_HDROP through OLE: the HGLOBAL is really an HDROP.
    unsafe fn ole_get_hdrop(data: *mut IDataObject) -> Option<Vec<PathBuf>> {
        use winapi::um::shellapi::DragQueryFileW;
        let fmt = FORMATETC {
            cfFormat: CF_HDROP as u16,
            ptd: std::ptr::null(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL,
        };
        let mut med: STGMEDIUM = std::mem::zeroed();
        if (*data).GetData(&fmt, &mut med) != S_OK {
            return None;
        }
        let hdrop = med.u as winapi::um::shellapi::HDROP;
        let mut paths = vec![];
        if !hdrop.is_null() {
            let n = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for i in 0..n.min(256) {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0) + 1;
                let mut buf = vec![0u16; len as usize];
                DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len);
                buf.truncate((len - 1) as usize);
                paths.push(PathBuf::from(String::from_utf16_lossy(&buf)));
            }
            // NOT DragFinish: OLE owns the medium, ReleaseStgMedium frees it.
        }
        ReleaseStgMedium(&mut med);
        if paths.is_empty() {
            None
        } else {
            Some(paths)
        }
    }

    /// Register our IDropTarget on `hwnd`. winit registered its own target
    /// at window creation (the source of `dropped_files`), so RevokeDragDrop
    /// clears it first; ours covers HDROP too, so nothing is lost. Returns
    /// the RegisterDragDrop HRESULT.
    pub unsafe fn register(hwnd: isize, tx: std::sync::mpsc::Sender<Msg>) -> i32 {
        ole2::OleInitialize(std::ptr::null_mut());
        ole2::RevokeDragDrop(hwnd as _);
        ole2::RegisterDragDrop(
            hwnd as _,
            OleDrop::boxed(tx, true) as *mut oleidl::IDropTarget,
        )
    }

    /// FindWindowW for the floating target's native window; the viewport
    /// title is the lookup key (invisible under `decorations(false)`).
    pub fn find_hwnd(title: &str) -> isize {
        let w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { FindWindowW(std::ptr::null(), w.as_ptr()) as isize }
    }

    /// Locate and register once per open target, called every frame while
    /// `drop_open`; `hwnd` resets when the viewport dies so a reopened
    /// target re-registers.
    pub fn ensure(state: &mut State) {
        use winapi::um::winuser::IsWindow;
        if state.hwnd != 0 && unsafe { IsWindow(state.hwnd as _) } != 0 {
            return;
        }
        state.hwnd = 0;
        if state.tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            state.tx = Some(tx);
            state.rx = Some(rx);
        }
        let hwnd = find_hwnd(crate::drop_target::TITLE);
        if hwnd == 0 {
            return; // native window not created yet: retry
        }
        // One attempt per HWND: a failed registration still records the
        // hwnd, so RegisterDragDrop isn't hammered every frame.
        let tx = state.tx.as_ref().unwrap().clone();
        let _hr = unsafe { register(hwnd, tx) };
        state.hwnd = hwnd;
    }

    /// Drop the registration while the window is still alive (cleaner than
    /// letting the HWND death carry it).
    ///
    /// # Safety
    /// `hwnd` must be a live window that registered this drop target;
    /// call it before the window is destroyed.
    pub unsafe fn revoke(hwnd: isize) {
        ole2::RevokeDragDrop(hwnd as _);
    }
}

#[cfg(windows)]
pub use imp::{ensure, revoke};
