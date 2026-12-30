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

//! `platform::divert` (Windows): WinDivert userland-NAT interception.
//!
//! WinDivert has no NAT original-destination query: the pump is the NAT.
//! H1 rewrites outbound plaintext-HTTP clients to a local address owned by
//! this machine and port 8734; H2 rewrites proxy replies back to the
//! original server tuple. The flow table installed before reinjection is
//! the lookup seam consumed by `intercept::serve`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::model::Settings;
use crate::platform::ipc;
use crate::intercept;

pub const INTERCEPT_PORT: u16 = 8734;
pub const TOS_MAGIC: u8 = 0x5a;
/// Reserved bind range for proxy upstream sockets. Windows accepts but
/// does not reliably emit IP_TOS on TCP (verified on the test VM: the
/// capture still showed TOS 0), so the pump uses this explicit software
/// range as the loop-prevention witness while still attempting the TOS
/// mark required by the design.
pub const UPSTREAM_PORT_START: u16 = 24576;
pub const UPSTREAM_PORT_END: u16 = 28671;
const FLOW_TIMEOUT: Duration = Duration::from_secs(120);
const CLOSE_GRACE: Duration = Duration::from_secs(3);

const H1_FILTER: &str = "outbound and !loopback and !impostor and tcp and tcp.DstPort == 80";
const H2_FILTER: &str = "outbound and loopback and !impostor and tcp and tcp.SrcPort == 8734";

static STARTED: AtomicBool = AtomicBool::new(false);
static ENGINE_PROXY: AtomicBool = AtomicBool::new(false);
static SETTINGS: OnceLock<intercept::SharedSettings> = OnceLock::new();
static HANDLES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn settings_cell() -> &'static intercept::SharedSettings {
    SETTINGS.get_or_init(|| std::sync::Arc::new(std::sync::RwLock::new(Settings::default())))
}

pub fn engine_proxy_active() -> bool {
    if !ENGINE_PROXY.load(Ordering::Acquire) {
        return false;
    }
    // Before the helper has written anything, assume the intended backend
    // is active: falling back to direct in that startup race would make
    // engine traffic look exactly like browser traffic once H1 opens.
    // Once a status exists, trust only a live helper pid; a helper that
    // could not open WinDivert leaves an error status and direct traffic is
    // then safe because no divert handles exist.
    !status_file_exists() || helper_running()
}

fn status_file() -> std::path::PathBuf {
    crate::store::data_dir().join("windivert-status.json")
}

fn status_file_exists() -> bool {
    status_file().is_file()
}

fn write_status(state: &str, error: Option<&str>) {
    let msg = json!({
        "backend": "windivert",
        "state": state,
        "error": error,
        "pid": std::process::id(),
    });
    let _ = std::fs::write(status_file(), serde_json::to_vec_pretty(&msg).unwrap_or_default());
}

pub fn status_note() -> Option<String> {
    let raw = std::fs::read_to_string(status_file()).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("error")
        .and_then(|e| e.as_str())
        .filter(|e| !e.is_empty())
        .map(str::to_string)
}

fn pid_alive(pid: u32) -> bool {
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::processthreadsapi::OpenProcess;
    use winapi::um::winnt::PROCESS_QUERY_LIMITED_INFORMATION;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
        true
    }
}

fn helper_running() -> bool {
    let v = std::fs::read_to_string(status_file())
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let Some(v) = v else {
        return false;
    };
    v.get("state").and_then(|s| s.as_str()) == Some("running")
        && v.get("pid")
            .and_then(|p| p.as_u64())
            .map(|p| pid_alive(p as u32))
            .unwrap_or(false)
}

// ------------------------------------------------------------ flow table ----

#[derive(Clone, Copy, Debug)]
struct FlowEntry {
    orig_ip: Ipv4Addr,
    orig_port: u16,
    seen: Instant,
    closing: Option<Instant>,
}

pub struct FlowTable {
    map: HashMap<(Ipv4Addr, u16), FlowEntry>,
    timeout: Duration,
    close_grace: Duration,
}

impl FlowTable {
    pub fn new() -> FlowTable {
        FlowTable {
            map: HashMap::new(),
            timeout: FLOW_TIMEOUT,
            close_grace: CLOSE_GRACE,
        }
    }

    #[cfg(test)]
    fn with_timeouts(timeout: Duration, close_grace: Duration) -> FlowTable {
        FlowTable { map: HashMap::new(), timeout, close_grace }
    }

    fn live(entry: &FlowEntry, now: Instant, timeout: Duration, close_grace: Duration) -> bool {
        if now.duration_since(entry.seen) > timeout {
            return false;
        }
        if let Some(t) = entry.closing {
            if now.duration_since(t) > close_grace {
                return false;
            }
        }
        true
    }

    pub fn upsert(
        &mut self,
        client_ip: Ipv4Addr,
        client_port: u16,
        orig_ip: Ipv4Addr,
        orig_port: u16,
        now: Instant,
    ) {
        self.map.insert(
            (client_ip, client_port),
            FlowEntry { orig_ip, orig_port, seen: now, closing: None },
        );
    }

    pub fn lookup(&mut self, client_ip: Ipv4Addr, client_port: u16, now: Instant) -> Option<SocketAddr> {
        let key = (client_ip, client_port);
        let entry = *self.map.get(&key)?;
        if !Self::live(&entry, now, self.timeout, self.close_grace) {
            self.map.remove(&key);
            return None;
        }
        if let Some(e) = self.map.get_mut(&key) {
            e.seen = now;
        }
        Some(SocketAddr::new(entry.orig_ip.into(), entry.orig_port))
    }

    pub fn note_close(&mut self, client_ip: Ipv4Addr, client_port: u16, now: Instant) {
        if let Some(e) = self.map.get_mut(&(client_ip, client_port)) {
            e.closing.get_or_insert(now);
        }
    }

    pub fn sweep(&mut self, now: Instant) {
        let timeout = self.timeout;
        let close_grace = self.close_grace;
        self.map.retain(|_, e| Self::live(e, now, timeout, close_grace));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

// ------------------------------------------------------------ windivert ffi ----

type Handle = *mut c_void;
type Bool = i32;

type OpenFn = unsafe extern "system" fn(*const i8, i32, i16, u64) -> Handle;
type RecvFn = unsafe extern "system" fn(Handle, *mut c_void, u32, *mut u32, *mut WindivertAddress) -> Bool;
type SendFn = unsafe extern "system" fn(Handle, *const c_void, u32, *mut u32, *const WindivertAddress) -> Bool;
type ShutdownFn = unsafe extern "system" fn(Handle, i32) -> Bool;
type CloseFn = unsafe extern "system" fn(Handle) -> Bool;
type ParseFn = unsafe extern "system" fn(
    *const c_void,
    u32,
    *mut *mut WindivertIpHdr,
    *mut *mut WindivertIpv6Hdr,
    *mut u8,
    *mut *mut WindivertIcmpHdr,
    *mut *mut WindivertIcmpv6Hdr,
    *mut *mut WindivertTcpHdr,
    *mut *mut WindivertUdpHdr,
    *mut *mut c_void,
    *mut u32,
    *mut *mut c_void,
    *mut u32,
) -> Bool;
type ChecksumFn = unsafe extern "system" fn(*mut c_void, u32, *mut WindivertAddress, u64) -> Bool;

#[repr(C)]
struct WindivertAddress {
    timestamp: i64,
    flags: u32,
    reserved2: u32,
    data: [u8; 64],
}

#[repr(C)]
struct WindivertIpHdr {
    hdr_len_version: u8,
    tos: u8,
    length: u16,
    id: u16,
    frag_off0: u16,
    ttl: u8,
    protocol: u8,
    checksum: u16,
    src_addr: u32,
    dst_addr: u32,
}

#[repr(C)]
struct WindivertIpv6Hdr {
    traffic_class0_version: u8,
    traffic_class1_flow_label0: u8,
    flow_label1: u16,
    length: u16,
    next_hdr: u8,
    hop_limit: u8,
    src_addr: [u32; 4],
    dst_addr: [u32; 4],
}

#[repr(C)]
struct WindivertIcmpHdr { typ: u8, code: u8, checksum: u16, body: u32 }
#[repr(C)]
struct WindivertIcmpv6Hdr { typ: u8, code: u8, checksum: u16, body: u32 }

#[repr(C)]
struct WindivertTcpHdr {
    src_port: u16,
    dst_port: u16,
    seq_num: u32,
    ack_num: u32,
    offset_flags: u16,
    window: u16,
    checksum: u16,
    urg_ptr: u16,
}

#[repr(C)]
struct WindivertUdpHdr { src_port: u16, dst_port: u16, length: u16, checksum: u16 }

struct DivertApi {
    open: OpenFn,
    recv: RecvFn,
    send: SendFn,
    shutdown: ShutdownFn,
    close: CloseFn,
    parse: ParseFn,
    checksums: ChecksumFn,
    _module: usize,
}

unsafe impl Send for DivertApi {}
unsafe impl Sync for DivertApi {}

fn load_api() -> Result<DivertApi, String> {
    use winapi::um::errhandlingapi::GetLastError;
    use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryW};
    unsafe {
        // Resolve beside the current exe explicitly: the helper runs
        // elevated, and a bare-name search could pick up a foreign
        // WinDivert.dll planted earlier in the search order.
        let mut path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default();
        path.push("WinDivert.dll");
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(Some(0)).collect();
        let module = LoadLibraryW(wide.as_ptr());
        if module.is_null() {
            return Err(format!("LoadLibrary {} failed ({})", path.display(), GetLastError()));
        }
        unsafe fn sym<T>(module: winapi::shared::minwindef::HMODULE, name: &'static [u8]) -> Result<T, String> {
            let p = GetProcAddress(module, name.as_ptr().cast());
            if p.is_null() {
                return Err(format!("WinDivert.dll is missing {}", String::from_utf8_lossy(name)));
            }
            Ok(std::mem::transmute_copy(&p))
        }
        Ok(DivertApi {
            open: sym(module, b"WinDivertOpen\0")?,
            recv: sym(module, b"WinDivertRecv\0")?,
            send: sym(module, b"WinDivertSend\0")?,
            shutdown: sym(module, b"WinDivertShutdown\0")?,
            close: sym(module, b"WinDivertClose\0")?,
            parse: sym(module, b"WinDivertHelperParsePacket\0")?,
            checksums: sym(module, b"WinDivertHelperCalcChecksums\0")?,
            _module: module as usize,
        })
    }
}

fn api() -> Result<&'static DivertApi, String> {
    static API: OnceLock<Result<DivertApi, String>> = OnceLock::new();
    API.get_or_init(load_api).as_ref().map_err(Clone::clone)
}

struct Tcp4 {
    tcp_off: usize,
    src_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    src_port: u16,
    dst_port: u16,
    tos: u8,
    flags: u8,
}

fn parse_tcp4(api: &DivertApi, packet: &mut [u8]) -> Option<Tcp4> {
    unsafe {
        let mut ip: *mut WindivertIpHdr = std::ptr::null_mut();
        let mut ip6: *mut WindivertIpv6Hdr = std::ptr::null_mut();
        let mut proto = 0u8;
        let mut icmp: *mut WindivertIcmpHdr = std::ptr::null_mut();
        let mut icmp6: *mut WindivertIcmpv6Hdr = std::ptr::null_mut();
        let mut tcp: *mut WindivertTcpHdr = std::ptr::null_mut();
        let mut udp: *mut WindivertUdpHdr = std::ptr::null_mut();
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut data_len = 0u32;
        let mut next: *mut c_void = std::ptr::null_mut();
        let mut next_len = 0u32;
        if (api.parse)(
            packet.as_mut_ptr().cast(),
            packet.len() as u32,
            &mut ip,
            &mut ip6,
            &mut proto,
            &mut icmp,
            &mut icmp6,
            &mut tcp,
            &mut udp,
            &mut data,
            &mut data_len,
            &mut next,
            &mut next_len,
        ) == 0 || ip.is_null() || tcp.is_null() || proto != 6
        {
            return None;
        }
        let ihl = ((*ip).hdr_len_version & 0x0f) as usize * 4;
        let tcp_off = tcp as usize - packet.as_ptr() as usize;
        if ihl < 20 || tcp_off + 20 > packet.len() {
            return None;
        }
        Some(Tcp4 {
            tcp_off,
            src_ip: Ipv4Addr::from((*ip).src_addr.to_ne_bytes()),
            dst_ip: Ipv4Addr::from((*ip).dst_addr.to_ne_bytes()),
            src_port: u16::from_be_bytes((*tcp).src_port.to_ne_bytes()),
            dst_port: u16::from_be_bytes((*tcp).dst_port.to_ne_bytes()),
            tos: (*ip).tos,
            flags: packet[tcp_off + 13],
        })
    }
}

fn write_ip(packet: &mut [u8], off: usize, ip: Ipv4Addr) {
    packet[off..off + 4].copy_from_slice(&ip.octets());
}

fn write_port(packet: &mut [u8], off: usize, port: u16) {
    packet[off..off + 2].copy_from_slice(&port.to_be_bytes());
}

const TCP_FIN: u8 = 0x01;
const TCP_RST: u8 = 0x04;

enum Rewrite {
    Pass,
    Changed,
}

pub fn is_upstream_port(port: u16) -> bool {
    (UPSTREAM_PORT_START..=UPSTREAM_PORT_END).contains(&port)
}

fn rewrite_h1(packet: &mut [u8], info: &Tcp4, table: &mut FlowTable, now: Instant) -> Rewrite {
    if info.tos == TOS_MAGIC || is_upstream_port(info.src_port) {
        return Rewrite::Pass;
    }
    // A captured outbound packet's source is by definition a local address.
    // Rewriting the destination to that same address makes Windows classify
    // the reinjected packet as machine-local loopback. Rewriting to
    // 127.0.0.1 was tested first and never reached a loopback listener.
    table.upsert(info.src_ip, info.src_port, info.dst_ip, info.dst_port, now);
    write_ip(packet, 16, info.src_ip);
    write_port(packet, info.tcp_off + 2, INTERCEPT_PORT);
    let close = info.flags & (TCP_FIN | TCP_RST) != 0;
    if close {
        table.note_close(info.src_ip, info.src_port, now);
    }
    Rewrite::Changed
}

fn rewrite_h2(packet: &mut [u8], info: &Tcp4, table: &mut FlowTable, now: Instant) -> Rewrite {
    let Some(orig) = table.lookup(info.dst_ip, info.dst_port, now) else {
        return Rewrite::Pass;
    };
    let SocketAddr::V4(orig) = orig else {
        return Rewrite::Pass;
    };
    write_ip(packet, 12, *orig.ip());
    write_port(packet, info.tcp_off, orig.port());
    let close = info.flags & (TCP_FIN | TCP_RST) != 0;
    if close {
        table.note_close(info.dst_ip, info.dst_port, now);
    }
    Rewrite::Changed
}

// ------------------------------------------------------------ pump ----

fn open_handle(api: &DivertApi, filter: &str) -> Result<usize, String> {
    let c = std::ffi::CString::new(filter).map_err(|_| "bad filter".to_string())?;
    let h = unsafe { (api.open)(c.as_ptr(), 0, 0, 0) };
    if h.is_null() || h as isize == -1 {
        return Err(format!("WinDivertOpen failed ({})", std::io::Error::last_os_error()));
    }
    Ok(h as usize)
}

fn pump(api: &'static DivertApi, handle: usize, outbound_h1: bool, table: std::sync::Arc<Mutex<FlowTable>>) {
    let mut packet = vec![0u8; 65536];
    loop {
        let mut addr = WindivertAddress { timestamp: 0, flags: 0, reserved2: 0, data: [0; 64] };
        let mut len = 0u32;
        let ok = unsafe {
            (api.recv)(
                handle as Handle,
                packet.as_mut_ptr().cast(),
                packet.len() as u32,
                &mut len,
                &mut addr,
            )
        };
        if ok == 0 {
            // A dead pump with a live handle is the one non-fail-open
            // state available here: queued traffic would stop moving while
            // the status file still claims success. Process death closes
            // both handles and returns the machine to unfiltered traffic.
            eprintln!("windivert pump recv failed on {}", if outbound_h1 { "H1" } else { "H2" });
            std::process::exit(2);
        }
        let len = len as usize;
        if len > packet.len() {
            continue;
        }
        let Some(info) = parse_tcp4(api, &mut packet[..len]) else {
            unsafe {
                let _ = (api.send)(handle as Handle, packet.as_ptr().cast(), len as u32, std::ptr::null_mut(), &addr);
            }
            continue;
        };
        let now = Instant::now();
        let rewrite = {
            let mut t = match table.lock() {
                Ok(t) => t,
                Err(_) => {
                    unsafe {
                        let _ = (api.send)(handle as Handle, packet.as_ptr().cast(), len as u32, std::ptr::null_mut(), &addr);
                    }
                    continue;
                }
            };
            t.sweep(now);
            if outbound_h1 {
                rewrite_h1(&mut packet[..len], &info, &mut t, now)
            } else {
                rewrite_h2(&mut packet[..len], &info, &mut t, now)
            }
        };
        if matches!(rewrite, Rewrite::Changed) {
            unsafe {
                let _ = (api.checksums)(packet.as_mut_ptr().cast(), len as u32, &mut addr, 0);
            }
        }
        unsafe {
            let _ = (api.send)(handle as Handle, packet.as_ptr().cast(), len as u32, std::ptr::null_mut(), &addr);
        }
    }
}

fn start_backend(st: &Settings) -> Result<(), String> {
    // Bind first: a duplicate helper must fail here, before opening divert
    // handles that would steal packets without a proxy behind them.
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, INTERCEPT_PORT))
        .map_err(|e| format!("bind 0.0.0.0:{INTERCEPT_PORT}: {e}"))?;
    let api = api()?;
    let h1 = open_handle(api, H1_FILTER)?;
    let h2 = match open_handle(api, H2_FILTER) {
        Ok(h) => h,
        Err(e) => {
            unsafe { let _ = (api.close)(h1 as Handle); }
            return Err(e);
        }
    };
    HANDLES.lock().unwrap().extend([h1, h2]);
    settings_cell().write().unwrap().clone_from(st);

    let table = std::sync::Arc::new(Mutex::new(FlowTable::new()));
    for (handle, h1p) in [(h1, true), (h2, false)] {
        let table = table.clone();
        std::thread::spawn(move || pump(api, handle, h1p, table));
    }

    let table_lookup = table.clone();
    let stcell = settings_cell().clone();
    std::thread::spawn(move || {
        intercept::serve(
            listener,
            stcell,
            move |conn| original_dst_lookup(conn, &table_lookup),
            |msg| {
                // A dead/absent GUI must never hold the proxy connection
                // thread open behind a synchronous IPC connect.
                intercept::diag_log(&json!({"event":"emit_add","msg":msg}));
                let msg = msg.clone();
                std::thread::spawn(move || {
                    let _ = ipc::send_to_app(&msg);
                });
            },
        );
    });

    spawn_settings_watcher();
    write_status("running", None);
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(5));
        write_status("running", None);
    });
    Ok(())
}

fn original_dst_lookup(conn: &TcpStream, table: &std::sync::Arc<Mutex<FlowTable>>) -> Option<SocketAddr> {
    let peer = conn.peer_addr().ok()?;
    if peer.ip().is_loopback() {
        return Some(intercept::direct_proxy_dst());
    }
    let std::net::IpAddr::V4(ip) = peer.ip() else {
        return None;
    };
    table.lock().ok()?.lookup(ip, peer.port(), Instant::now())
}

fn spawn_settings_watcher() {
    std::thread::spawn(|| {
        let mut last = None;
        // An upgrade replaces wdm.exe on disk while this elevated
        // process keeps running the OLD logic — and nothing unprivileged
        // can kill it. The only reliable retirement is self-inflicted:
        // when the image we started from no longer matches the file on
        // disk, exit; the task or the next demand-spawn starts the new
        // binary. Compare against the stamp captured at start, not
        // iteratively, so a slow multi-step replace still trips once.
        let exe = std::env::current_exe().ok();
        let image_stamp = exe.as_ref().and_then(|p| {
            std::fs::metadata(p).and_then(|m| m.modified()).ok()
        });
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if let (Some(p), Some(started)) = (exe.as_ref(), image_stamp) {
                let now = std::fs::metadata(p).and_then(|m| m.modified()).ok();
                if let Some(now) = now {
                    if now != started {
                        write_status("upgraded", None);
                        std::process::exit(0);
                    }
                }
            }
            let path = crate::store::data_dir().join("settings.json");
            let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            if stamp != last {
                last = stamp;
                let st = crate::store::load_settings();
                if let Ok(mut g) = settings_cell().write() {
                    g.clone_from(&st);
                }
                if !st.kernel_intercept {
                    write_status("disabled", None);
                    std::process::exit(0);
                }
            }
        }
    });
}

/// GUI-facing start: mark engine plaintext egress for the local proxy,
/// bring the privileged helper up, and arm the watchdog that keeps it
/// up. Once the
/// logon task exists (written by the installer, or by the first elevated
/// helper itself) every later start goes through `schtasks /run` — a
/// pre-authorized elevation path no UAC prompt ever interrupts.
pub fn start(st: &Settings) {
    // Dev instances must never touch machine interception state at all:
    // the helper is machine-global and belongs to the production install
    // — same rule as browser registration.
    if std::env::var_os("WDM_IPC_SUFFIX").is_some_and(|v| !v.is_empty()) {
        return;
    }
    ENGINE_PROXY.store(st.kernel_intercept, Ordering::Release);
    // The watchdog reads the live cell before the first options-apply:
    // seed it from the loaded settings or a user-disabled feature would
    // respawn behind the default-true cell.
    if let Ok(mut g) = settings_cell().write() {
        g.clone_from(st);
    }
    if !st.kernel_intercept {
        return;
    }
    spawn_watchdog();
    if helper_running() {
        return;
    }
    let _ = std::fs::remove_file(status_file());
    std::thread::spawn(|| {
        if spawn_helper_silent() {
            return;
        }
        // No task yet — the one place a UAC prompt can still appear:
        // portable/zip installs whose helper was never registered. The
        // shell verb blocks its thread until the prompt is answered, so
        // it runs detached; a decline surfaces in the options status.
        if let Err(e) = spawn_helper_elevated() {
            write_status("error", Some(&e));
        }
    });
}

/// The watchdog keeps interception immortal for the whole GUI session:
/// the helper can die to an upgrade self-termination, a stray taskkill,
/// a pump failure — the next tick starts it again, silently, unless the
/// user turned the feature off. Only the silent path is used here: a
/// background loop must never produce a UAC prompt, and a missing task
/// is exactly the state the explicit enable flow handles interactively.
fn spawn_watchdog() {
    use std::sync::OnceLock;
    static ARMED: OnceLock<()> = OnceLock::new();
    if ARMED.set(()).is_err() {
        return;
    }
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(20));
        let on = settings_cell()
            .read()
            .map(|g| g.kernel_intercept)
            .unwrap_or(false);
        if on && !helper_running() {
            let _ = std::fs::remove_file(status_file());
            spawn_helper_silent();
        }
    });
}

const HELPER_TASK: &str = "WDM Interception Helper";
const RELAUNCH_TASK: &str = "WDM Post-Install Relaunch";

/// schtasks with the fully-qualified System32 binary, no shell, no PATH
/// lookup, no console window, no inherited stdin. Errors carry the
/// scheduler's own stderr when it has any.
fn scheduler(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use winapi::um::winbase::CREATE_NO_WINDOW;
    let exe = super::sys::windows_system_program("schtasks.exe")?;
    let out = std::process::Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("schtasks: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if err.is_empty() {
        Err(format!("schtasks {:?} failed ({})", args, out.status))
    } else {
        Err(format!("schtasks: {err}"))
    }
}

/// XML text escaping for the attribute-free element content the task
/// XML carries (paths and account identifiers).
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// String-SID sanity gate: SDDL interpolation must never see arbitrary
/// text. `S-1-` followed by numeric components separated by hyphens.
fn valid_sid(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    rest.split('-')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// The task document both lifecycle tasks share. Principal and trigger
/// take the canonical string SID (never a display name — unambiguous
/// across renames and locales). The SDDL grants the owning user FRFX so
/// the same interactive principal can demand-start and end the task
/// without elevation, while write/edit rights stay with SYSTEM and
/// Administrators only. Helper: logon-triggered, highest available
/// token, restart-on-failure. GUI relaunch: no trigger (demand-only),
/// least privilege — it must not re-register. Both battery gates are
/// explicitly off and no runtime limit applies anywhere: the documented
/// defaults (disallow-on-battery, stop-on-battery, plus the separate
/// trigger-level PT72H cap) would silently kill a 24x7 interceptor on
/// a laptop.
fn task_xml(exe: &std::path::Path, user_sid: &str, helper: bool) -> String {
    let sid = xml_escape(user_sid);
    let exe = xml_escape(&exe.to_string_lossy());
    let sddl = format!(
        "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;{})",
        xml_escape(user_sid)
    );
    let triggers = if helper {
        format!(
            "  <Triggers><LogonTrigger><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><UserId>{sid}</UserId></LogonTrigger></Triggers>\n"
        )
    } else {
        String::new()
    };
    let run_level = if helper { "HighestAvailable" } else { "LeastPrivilege" };
    let restart = if helper {
        "<RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>"
    } else {
        ""
    };
    let arguments = if helper {
        "--intercept-helper --scheduled"
    } else {
        "--minimized"
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
\x20 <RegistrationInfo><SecurityDescriptor>{sddl}</SecurityDescriptor></RegistrationInfo>\n\
{triggers}\
\x20 <Principals><Principal id=\"User\"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{run_level}</RunLevel></Principal></Principals>\n\
\x20 <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>{restart}</Settings>\n\
\x20 <Actions Context=\"User\"><Exec><Command>{exe}</Command><Arguments>{arguments}</Arguments></Exec></Actions>\n\
</Task>\n"
    )
}

/// Register (or refresh, /f) one lifecycle task from its XML document.
/// schtasks accepts UTF-16LE with BOM — the encoding the declaration
/// advertises — for /xml input. No registration trigger: updating the
/// task must not fire it as a side effect.
fn register_task(name: &str, user_sid: &str, helper: bool) -> Result<(), String> {
    use std::io::Write;
    if !valid_sid(user_sid) {
        return Err(format!("refusing SID shape {user_sid:?} in task registration"));
    }
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let xml = task_xml(&exe, user_sid, helper);
    let mut bytes = vec![0xFFu8, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut f = tempfile::NamedTempFile::new().map_err(|e| format!("temp xml: {e}"))?;
    f.write_all(&bytes).map_err(|e| format!("temp xml: {e}"))?;
    // into_temp_path drops the file handle before schtasks reads while
    // keeping the cleanup guard — a half-open file can read as empty.
    let path = f.into_temp_path();
    scheduler(&["/create", "/tn", name, "/xml", &path.to_string_lossy(), "/f"])
}

fn run_task(name: &str) -> Result<(), String> {
    scheduler(&["/run", "/tn", name])
}

/// Trigger the logon task on demand: the task carries highest-privilege
/// registration, so the helper comes up elevated with no consent UI.
/// False when the task does not exist (never installed/registered) —
/// the caller then falls back to the interactive elevation path.
fn spawn_helper_silent() -> bool {
    run_task(HELPER_TASK).is_ok()
}

/// Names that must never become the interactive principal of a
/// user-session task: service accounts have no desktop to relaunch into
/// (and SYSTEM never logs on interactively at all).
fn is_service_account(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    let bare = n.rsplit('\\').next().unwrap_or(n.as_str());
    matches!(
        bare,
        "system" | "localsystem" | "local service" | "localservice" | "network service" | "networkservice"
    )
}

/// Resolve an account name to its canonical string SID, rejecting
/// anything that is not a plain user account. The scheduler principal,
/// the logon trigger and the SDDL all take SIDs: immune to account
/// renames and unambiguous across locales.
fn lookup_user_sid(user: &str) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::shared::sddl::ConvertSidToStringSidW;
    use winapi::um::winbase::{LocalFree, LookupAccountNameW};
    use winapi::um::winnt::{SidTypeUser, PSID};
    let wide: Vec<u16> = std::ffi::OsStr::new(user)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut sid_len: u32 = 0;
        let mut dom_len: u32 = 0;
        let mut use_: winapi::um::winnt::SID_NAME_USE = 0;
        LookupAccountNameW(
            std::ptr::null(),
            wide.as_ptr(),
            std::ptr::null_mut(),
            &mut sid_len,
            std::ptr::null_mut(),
            &mut dom_len,
            &mut use_,
        );
        if sid_len == 0 {
            return Err(format!("account {user} not found"));
        }
        // usize backing store keeps the SID naturally aligned.
        let words =
            (sid_len as usize + std::mem::size_of::<usize>() - 1) / std::mem::size_of::<usize>();
        let mut sid_buf = vec![0usize; words];
        let mut dom: Vec<u16> = vec![0u16; dom_len as usize];
        if LookupAccountNameW(
            std::ptr::null(),
            wide.as_ptr(),
            sid_buf.as_mut_ptr() as PSID,
            &mut sid_len,
            dom.as_mut_ptr(),
            &mut dom_len,
            &mut use_,
        ) == 0
        {
            return Err(format!(
                "LookupAccountName {user} failed ({})",
                winapi::um::errhandlingapi::GetLastError()
            ));
        }
        if use_ != SidTypeUser {
            return Err(format!("{user} is not a plain user account"));
        }
        let mut str_ptr = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid_buf.as_mut_ptr() as PSID, &mut str_ptr) == 0 {
            return Err("ConvertSidToStringSid failed".into());
        }
        let mut len = 0;
        while *str_ptr.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, len));
        LocalFree(str_ptr as winapi::shared::minwindef::HLOCAL);
        Ok(sid)
    }
}

/// The lifecycle-task principal for an installer-supplied user name.
/// `Ok(None)` means there is no interactive desktop to serve — absent
/// or empty name (no-console install), a service-account name, or the
/// canonical service SIDs (`S-1-5-18/19/20`, locale-independent) — the
/// machine-wide Run registration covers the next real sign-in, and no
/// user task should be registered at all. Name resolution happens here
/// exactly once for every caller.
fn installer_sid(user: Option<&str>) -> Result<Option<String>, String> {
    let Some(user) = user.map(str::trim).filter(|u| !u.is_empty() && !is_service_account(u)) else {
        return Ok(None);
    };
    let sid = lookup_user_sid(user)?;
    Ok((!matches!(sid.as_str(), "S-1-5-18" | "S-1-5-19" | "S-1-5-20")).then_some(sid))
}

/// Legacy install-time shim kept for the pre-lifecycle MSI: old
/// installers still call `--install-interception` at install time.
/// Registers and starts the helper best-effort with the same machinery
/// as the current lifecycle; the current MSI never invokes this verb.
pub fn install_interception(user: Option<&str>) {
    let Ok(Some(sid)) = installer_sid(user) else { return };
    if register_task(HELPER_TASK, &sid, true).is_ok() {
        let _ = run_task(HELPER_TASK);
    }
}

/// `--post-install-relaunch <user>`: end-of-install hook, running as
/// SYSTEM in session 0. Registers (or refreshes) both lifecycle tasks
/// for the installing user — the interception helper and the demand-only
/// GUI relaunch — then fires them. Registration is kept until uninstall,
/// so no delete-before-dispatch race can strand a just-fired run. Helper
/// and GUI are independent: a failure of the privileged helper must not
/// skip the user's desktop relaunch. The GUI task carries `--minimized`:
/// the upgrade replaced a background download catcher, not a window the
/// user was looking at. Nothing here loads user settings as SYSTEM or
/// pings the running instance — the `--startup`/instance logic inside
/// the launched process is the policy seam.
pub fn post_install_relaunch(user: Option<&str>) -> Result<(), String> {
    let Some(sid) = installer_sid(user)? else {
        return Ok(());
    };
    let helper = register_task(HELPER_TASK, &sid, true).and_then(|_| run_task(HELPER_TASK));
    let gui = register_task(RELAUNCH_TASK, &sid, false).and_then(|_| run_task(RELAUNCH_TASK));
    gui.and(helper)
}

/// Launch the helper elevated through the shell `runas` verb — the one
/// UAC prompt of the enable flow. The helper itself registers the logon
/// task that makes later boots prompt-free. `ERROR_CANCELLED` means the
/// user declined the prompt; everything else is a real launch failure.
fn spawn_helper_elevated() -> Result<(), String> {
    use winapi::um::shellapi::{ShellExecuteExW, SHELLEXECUTEINFOW};
    const ERROR_CANCELLED: u32 = 1223;
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let args = wide("--intercept-helper");
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = args.as_ptr();
    info.nShow = 0; // SW_HIDE: the helper is headless
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok != 0 {
        return Ok(());
    }
    let code = unsafe { winapi::um::errhandlingapi::GetLastError() };
    if code == ERROR_CANCELLED {
        return Err("elevation declined — advanced integration needs one administrator approval".into());
    }
    Err(format!("elevated helper launch failed ({code})"))
}

/// The interactive user behind this process, for self-registration of
/// the helper task from a manually elevated helper.
fn current_user_name() -> Option<String> {
    use winapi::um::winbase::GetUserNameW;
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) } == 0 || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize - 1]))
}

/// Register (or refresh, after an update moves the exe) the logon task
/// that starts the helper with highest privileges without further UAC
/// prompts. Runs inside the already-elevated helper — best effort: a
/// failure here only means the next boot asks again. The elevated
/// helper IS the user, so the resolved account is the same desktop
/// profile the task will serve.
fn ensure_logon_task() {
    let Ok(Some(sid)) = installer_sid(current_user_name().as_deref()) else { return };
    let _ = register_task(HELPER_TASK, &sid, true);
}

/// `--uninstall-interception` broker: end the helper task instance,
/// drop both lifecycle tasks and stop a running helper. The MSI runs
/// this elevated at uninstall; every half is best-effort so a partial
/// install still completes removal. The scheduler-side /end covers the
/// user's task instance regardless of caller profile; the pid fallback
/// below only ever terminates a process verified to be this very image
/// (a portable helper that never went through the task), never an
/// unrelated pid.
pub fn uninstall_interception() {
    let _ = scheduler(&["/end", "/tn", HELPER_TASK]);
    let _ = scheduler(&["/delete", "/tn", HELPER_TASK, "/f"]);
    let _ = scheduler(&["/delete", "/tn", RELAUNCH_TASK, "/f"]);
    stop_interception_helper();
}

/// Stop-only half of the uninstall broker, invoked by the MSI at install
/// and upgrade time: the decision logic lives in the helper process, so
/// a binary upgrade must not leave the old one filtering traffic. The
/// logon task is deliberately untouched — the new binary starts with the
/// next boot or on the next demand-spawn.
pub fn stop_interception_helper() {
    // Terminate the helper by the pid in its own status file, but only
    // after verifying the image really is this executable — a dead
    // helper's pid may have been reused by an unrelated process.
    let Some(pid) = std::fs::read_to_string(status_file())
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("pid").and_then(|p| p.as_u64()))
        .map(|p| p as u32)
    else {
        return;
    };
    if helper_image_is_us(pid) {
        terminate_pid(pid);
    }
}

fn helper_image_is_us(pid: u32) -> bool {
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::processthreadsapi::OpenProcess;
    use winapi::um::winbase::QueryFullProcessImageNameW;
    use winapi::um::winnt::PROCESS_QUERY_LIMITED_INFORMATION;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return false;
        }
        let img = String::from_utf16_lossy(&buf[..len as usize]);
        let ours = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        !ours.is_empty() && img.to_lowercase() == ours
    }
}

fn terminate_pid(pid: u32) {
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::processthreadsapi::{OpenProcess, TerminateProcess};
    use winapi::um::winnt::PROCESS_TERMINATE;
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 0);
            CloseHandle(h);
        }
    }
}

pub fn stop() {
    ENGINE_PROXY.store(false, Ordering::Release);
    if let Ok(api) = api() {
        let hs: Vec<usize> = HANDLES.lock().unwrap().drain(..).collect();
        for h in hs {
            unsafe {
                let _ = (api.shutdown)(h as Handle, 3);
                let _ = (api.close)(h as Handle);
            }
        }
    }
    STARTED.store(false, Ordering::Release);
}

pub fn apply(st: &Settings) {
    if st.kernel_intercept {
        start(st);
    } else {
        ENGINE_PROXY.store(false, Ordering::Release);
    }
    if let Ok(mut g) = settings_cell().write() {
        g.clone_from(st);
    }
}

/// Entry point used by `wdm.exe --intercept-helper`. `scheduled` marks
/// a launch through the task scheduler: that instance must not rewrite
/// its own registration.
pub fn helper(st: &Settings, scheduled: bool) -> Result<(), String> {
    ENGINE_PROXY.store(true, Ordering::Release);
    if STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Ok(());
    }
    match start_backend(st) {
        Ok(()) => {
            // Running at all means elevation succeeded (WinDivertOpen
            // needs admin): register the boot-persistent task now so no
            // further UAC prompt is ever needed — but only when this is
            // a manually elevated helper. A scheduler-launched instance
            // re-registering its own task could retrigger or corrupt the
            // very registration it runs under.
            if !scheduled {
                ensure_logon_task();
            }
            Ok(())
        }
        Err(e) => {
            STARTED.store(false, Ordering::Release);
            write_status("error", Some(&e));
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    fn tcp4_packet(src: Ipv4Addr, dst: Ipv4Addr, sport: u16, dport: u16, flags: u8) -> Vec<u8> {
        let mut p = vec![0u8; 40];
        p[0] = 0x45;
        p[8] = 64;
        p[9] = 6;
        p[12..16].copy_from_slice(&src.octets());
        p[16..20].copy_from_slice(&dst.octets());
        p[20..22].copy_from_slice(&sport.to_be_bytes());
        p[22..24].copy_from_slice(&dport.to_be_bytes());
        p[32] = 5 << 4;
        p[33] = flags;
        p
    }

    #[test]
    fn ffi_layouts_match_windivert_header() {
        assert_eq!(std::mem::size_of::<WindivertAddress>(), 80);
        assert_eq!(std::mem::offset_of!(WindivertAddress, timestamp), 0);
        assert_eq!(std::mem::offset_of!(WindivertAddress, flags), 8);
        assert_eq!(std::mem::offset_of!(WindivertAddress, reserved2), 12);
        assert_eq!(std::mem::offset_of!(WindivertAddress, data), 16);
        assert_eq!(std::mem::size_of::<WindivertIpHdr>(), 20);
        assert_eq!(std::mem::size_of::<WindivertTcpHdr>(), 20);
    }

    #[test]
    fn flow_table_timeout_and_rst_eviction() {
        let client = ip("192.0.2.10");
        let server = ip("198.51.100.20");
        let now = Instant::now();
        let mut t = FlowTable::with_timeouts(Duration::from_secs(10), Duration::from_secs(2));
        t.upsert(client, 40000, server, 80, now);
        assert_eq!(t.lookup(client, 40000, now).unwrap(), SocketAddr::new(server.into(), 80));
        assert!(t.lookup(client, 40000, now + Duration::from_secs(11)).is_none());

        t.upsert(client, 40001, server, 80, now);
        t.note_close(client, 40001, now);
        assert!(t.lookup(client, 40001, now + Duration::from_secs(1)).is_some());
        assert!(t.lookup(client, 40001, now + Duration::from_secs(3)).is_none());
    }

    #[test]
    fn syn_reuse_reopens_closing_entry() {
        let client = ip("192.0.2.10");
        let server = ip("198.51.100.20");
        let now = Instant::now();
        let mut t = FlowTable::with_timeouts(Duration::from_secs(10), Duration::from_secs(2));
        t.upsert(client, 40000, server, 80, now);
        t.note_close(client, 40000, now);
        t.upsert(client, 40000, server, 80, now + Duration::from_secs(1));
        assert!(t.lookup(client, 40000, now + Duration::from_secs(2) + Duration::from_millis(500)).is_some());
    }

    #[test]
    fn h1_rewrite_targets_own_source_and_records_flow() {
        let client = ip("192.168.250.10");
        let server = ip("93.184.216.34");
        let now = Instant::now();
        let mut p = tcp4_packet(client, server, 49000, 80, 0x02);
        let info = Tcp4 {
            tcp_off: 20,
            src_ip: client,
            dst_ip: server,
            src_port: 49000,
            dst_port: 80,
            tos: 0,
            flags: 0x02,
        };
        let mut t = FlowTable::new();
        assert!(matches!(rewrite_h1(&mut p, &info, &mut t, now), Rewrite::Changed));
        assert_eq!(&p[16..20], &client.octets());
        assert_eq!(&p[22..24], &INTERCEPT_PORT.to_be_bytes());
        assert_eq!(t.lookup(client, 49000, now).unwrap(), SocketAddr::new(server.into(), 80));
    }

    #[test]
    fn h1_tos_magic_passes_unmodified() {
        let client = ip("192.168.250.10");
        let server = ip("93.184.216.34");
        let now = Instant::now();
        let mut p = tcp4_packet(client, server, 49000, 80, 0x02);
        let before = p.clone();
        let info = Tcp4 {
            tcp_off: 20,
            src_ip: client,
            dst_ip: server,
            src_port: 49000,
            dst_port: 80,
            tos: TOS_MAGIC,
            flags: 0x02,
        };
        let mut t = FlowTable::new();
        assert!(matches!(rewrite_h1(&mut p, &info, &mut t, now), Rewrite::Pass));
        assert_eq!(p, before);
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn h1_reserved_upstream_port_passes_unmodified() {
        let client = ip("192.168.250.10");
        let server = ip("93.184.216.34");
        let now = Instant::now();
        let mut p = tcp4_packet(client, server, UPSTREAM_PORT_START, 80, 0x02);
        let before = p.clone();
        let info = Tcp4 {
            tcp_off: 20,
            src_ip: client,
            dst_ip: server,
            src_port: UPSTREAM_PORT_START,
            dst_port: 80,
            tos: 0,
            flags: 0x02,
        };
        let mut t = FlowTable::new();
        assert!(matches!(rewrite_h1(&mut p, &info, &mut t, now), Rewrite::Pass));
        assert_eq!(p, before);
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn task_xml_helper_roundtrips_and_carries_every_lifecycle_bit() {
        let exe = std::path::Path::new("C:\\Program Files\\WDM \u{dc}\u{ef}\u{f6}\u{e9} & Co\\wdm.exe");
        let sid = "S-1-5-21-100-200-300-1001";
        let xml = task_xml(exe, sid, true);
        let doc = roxmltree::Document::parse(&xml).expect("helper xml parses");
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "Task");

        let text_of = |name: &str| -> Vec<String> {
            doc.descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == name)
                .filter_map(|n| n.text().map(str::to_string))
                .collect()
        };
        // Exe roundtrips with spaces, unicode and ampersand intact.
        assert_eq!(
            text_of("Command"),
            vec![exe.to_string_lossy().to_string()]
        );
        assert_eq!(text_of("Arguments"), vec!["--intercept-helper --scheduled"]);
        // Principal + logon trigger carry the SID, highest token.
        assert_eq!(
            text_of("UserId"),
            vec![sid.to_string(), sid.to_string()]
        );
        assert_eq!(text_of("RunLevel"), vec!["HighestAvailable"]);
        assert_eq!(text_of("LogonType"), vec!["InteractiveToken"]);
        // Helper-only trigger with the explicit trigger-level PT0S
        // (the documented PT72H trigger default would kill a 24x7 pump).
        let triggers: Vec<_> = doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "LogonTrigger")
            .collect();
        assert_eq!(triggers.len(), 1);
        let trigger_limit: Vec<String> = triggers[0]
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "ExecutionTimeLimit")
            .filter_map(|n| n.text().map(str::to_string))
            .collect();
        assert_eq!(trigger_limit, vec!["PT0S"]);
        // Battery gates off, no runtime cap anywhere, restart on failure.
        assert_eq!(text_of("DisallowStartIfOnBatteries"), vec!["false"]);
        assert_eq!(text_of("StopIfGoingOnBatteries"), vec!["false"]);
        assert!(text_of("ExecutionTimeLimit").iter().all(|t| t == "PT0S"));
        assert_eq!(text_of("Interval"), vec!["PT1M"]);
        assert_eq!(text_of("Count"), vec!["3"]);
        assert_eq!(text_of("MultipleInstancesPolicy"), vec!["IgnoreNew"]);
        // SDDL grants SYSTEM+Administrators full and the user FRFX.
        let sddl = text_of("SecurityDescriptor");
        assert_eq!(sddl.len(), 1);
        assert!(sddl[0].contains("(A;;FA;;;SY)"));
        assert!(sddl[0].contains("(A;;FA;;;BA)"));
        assert!(sddl[0].contains(&format!("(A;;FRFX;;;{sid})")));
    }

    #[test]
    fn task_xml_gui_relaunch_is_demand_only_least_privilege() {
        let exe = std::path::Path::new(r"C:\WDM\wdm.exe");
        let sid = "S-1-5-21-1-2-3-500";
        let xml = task_xml(exe, sid, false);
        let doc = roxmltree::Document::parse(&xml).expect("gui xml parses");
        let names: Vec<&str> = doc
            .descendants()
            .filter(|n| n.is_element())
            .map(|n| n.tag_name().name())
            .collect();
        assert!(!names.contains(&"LogonTrigger"), "gui task must be triggerless");
        assert!(!names.contains(&"RestartOnFailure"));
        let text_of = |name: &str| -> Vec<String> {
            doc.descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == name)
                .filter_map(|n| n.text().map(str::to_string))
                .collect()
        };
        assert_eq!(text_of("Arguments"), vec!["--minimized"]);
        assert_eq!(text_of("RunLevel"), vec!["LeastPrivilege"]);
        assert_eq!(text_of("DisallowStartIfOnBatteries"), vec!["false"]);
        assert_eq!(text_of("StopIfGoingOnBatteries"), vec!["false"]);
        let sddl = text_of("SecurityDescriptor");
        assert_eq!(sddl.len(), 1);
        assert!(sddl[0].contains(&format!("(A;;FRFX;;;{sid})")));
    }

    #[test]
    fn service_accounts_are_never_task_principals() {
        for name in [
            "SYSTEM",
            "NT AUTHORITY\\SYSTEM",
            "nt authority\\system",
            "LocalSystem",
            "LOCAL SERVICE",
            "NT AUTHORITY\\LOCAL SERVICE",
            "NETWORK SERVICE",
            "NT AUTHORITY\\Network Service",
        ] {
            assert!(is_service_account(name), "{name} must be rejected");
        }
        for name in ["alice", "DESKTOP-1\\alice", "NT AUTHORITY\\alice2"] {
            assert!(!is_service_account(name), "{name} is a real user");
        }
    }

    #[test]
    fn installer_sid_of_no_user_is_a_valid_no_desktop_install() {
        assert_eq!(installer_sid(None).unwrap(), None);
        assert_eq!(installer_sid(Some("")).unwrap(), None);
        assert_eq!(installer_sid(Some("NT AUTHORITY\\SYSTEM")).unwrap(), None);
    }

    #[test]
    fn sid_shape_gate_accepts_only_numeric_string_sids() {
        assert!(valid_sid("S-1-5-18"));
        assert!(valid_sid("S-1-5-21-100-200-300-1001"));
        for bad in [
            "",
            "S-1-",
            "S-2-5-18",
            "S-1-5-18;",
            "S-1-5-18-x",
            "S-1-5--18",
            "priya",
            "S-1-5-18 (A;;FA;;;SY)",
        ] {
            assert!(!valid_sid(bad), "{bad:?} must not pass");
        }
    }

    #[test]
    fn h2_hit_restores_server_tuple_and_miss_passes() {
        let client = ip("192.168.250.10");
        let server = ip("93.184.216.34");
        let now = Instant::now();
        let mut p = tcp4_packet(client, client, INTERCEPT_PORT, 49000, 0x18);
        let info = Tcp4 {
            tcp_off: 20,
            src_ip: client,
            dst_ip: client,
            src_port: INTERCEPT_PORT,
            dst_port: 49000,
            tos: 0,
            flags: 0x18,
        };
        let mut t = FlowTable::new();
        assert!(matches!(rewrite_h2(&mut p, &info, &mut t, now), Rewrite::Pass));
        t.upsert(client, 49000, server, 80, now);
        assert!(matches!(rewrite_h2(&mut p, &info, &mut t, now), Rewrite::Changed));
        assert_eq!(&p[12..16], &server.octets());
        assert_eq!(&p[20..22], &80u16.to_be_bytes());
    }
}
