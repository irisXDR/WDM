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

//! `platform::redir` (unix only): kernel-level interception plumbing for
//! Linux and macOS.
//!
//! The unix kernels have no stream-injection primitive. What they do
//! have is kernel-level *redirection*: netfilter `REDIRECT` on Linux,
//! pf `rdr` on macOS. Both hand the plaintext connection to
//! `crate::intercept`, the userland proxy inside WDM, which performs
//! the stream surgery.
//!
//! Loop prevention: takeover downloads and the proxy's own upstream
//! connections must bypass interception. iptables/pf can't match by
//! process name, but both match by **group** — WDM is installed
//! setgid-`wdm` (packaging) so every WDM process carries the group and
//! the firewall rules skip it. Without the group membership WDM's own
//! traffic loops back into the proxy (the takeover dies with a forged
//! 204 — visible failure, not silent corruption).
//!
//! Rule installation needs root. The functions try direct execution
//! (agents/roots shells) and report honest errors; production packaging
//! must handle elevation.

use std::io;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::net::Ipv4Addr;
#[cfg(target_os = "linux")]
use std::net::Ipv6Addr;
use std::net::{SocketAddr, TcpListener, TcpStream};

use crate::intercept;
use crate::model::Settings;

use super::ipc;

/// Local listener port for the interception proxy. Fixed so firewall
/// rules can target it; in the ephemeral-intercept range nothing else
/// should claim.
pub const INTERCEPT_PORT: u16 = 8734;

/// Group whose processes bypass interception (see module docs).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub const BYPASS_GROUP: &str = "wdm";

/// Numeric gid used by the macOS pf rules and the matching setgid
/// packaging step. pfctl only resolves group names present in the
/// directory service, and dscl group creation proved unreliable on
/// macOS 26 — a fixed high gid needs no directory entry at all while
/// `chgrp <num>`/`chmod g+s` behave identically. Empirically validated
/// end-to-end: an egid-8734 process bypasses the redirect, anything
/// else is captured.
#[cfg(target_os = "macos")]
pub const BYPASS_GID: u32 = 8734;

// ---------------------------------------------------- original dst -------

#[cfg(target_os = "linux")]
pub fn original_dst(conn: &TcpStream) -> Option<SocketAddr> {
    use std::os::unix::io::AsRawFd;

    let (level, opt) = match conn.peer_addr().ok()? {
        SocketAddr::V4(_) => (libc::SOL_IP, libc::SO_ORIGINAL_DST),
        SocketAddr::V6(_) => (libc::SOL_IPV6, libc::IP6T_SO_ORIGINAL_DST),
    };
    let mut buf = [0u8; 64];
    let mut len = buf.len() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            conn.as_raw_fd(),
            level,
            opt,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return None;
    }
    // sockaddr layout: family (native u16), port (BE u16), then the
    // address — v4 at byte 4, v6 flowinfo/addr at byte 8.
    let family = u16::from_ne_bytes([buf[0], buf[1]]);
    if family == libc::AF_INET as u16 {
        let port = u16::from_be_bytes([buf[2], buf[3]]);
        let ip = Ipv4Addr::new(buf[4], buf[5], buf[6], buf[7]);
        Some(SocketAddr::new(ip.into(), port))
    } else if family == libc::AF_INET6 as u16 {
        let port = u16::from_be_bytes([buf[2], buf[3]]);
        let mut a = [0u8; 16];
        a.copy_from_slice(&buf[8..24]);
        Some(SocketAddr::new(Ipv6Addr::from(a).into(), port))
    } else {
        None
    }
}

/// macOS: original destination via the DIOCNATLOOK ioctl on /dev/pf.
///
/// The ioctl number is computed from the pfvar.h layout — VALIDATE on
/// first run against the target system header (see the macOS test
/// prompt); a wrong constant fails the ioctl, which fails the lookup,
/// which closes connections fast rather than corrupting them.
#[cfg(target_os = "macos")]
pub fn original_dst(conn: &TcpStream) -> Option<SocketAddr> {
    // Validated against xnu bsd/net/pfvar.h + pf_ioctl.c (Darwin 25,
    // macOS 26): modern pfioc_natlook is NOT the ancient 4×sockaddr
    // layout the first draft assumed. Addresses are bare pf_addr
    // (16 B union, network order) and ports live in separate
    // pf_state_xport unions (network order, first 2 bytes):
    //
    //   struct pfioc_natlook {
    //       pf_addr saddr, daddr, rsaddr, rdaddr;   // 16 B each
    //       pf_state_xport sxport, dxport, rsxport, rdxport; // 4 B each
    //       sa_family_t af; u_int8_t proto, proto_variant, direction;
    //   }                                          // sizeof = 84, align 4
    //
    // pf_ioctl.c:pfioctl_ioc_natlook with direction != PF_IN (our
    // PF_INOUT=0 lands here) keys the OUTBOUND state by
    // lan=(daddr,dxport) ext_lan=(saddr,sxport) — the POST-translation
    // pair the proxy itself observes — and answers rdaddr=sk->gwy, the
    // pre-translation target. So saddr must be the CLIENT (our peer)
    // and daddr our own redirect socket; the original draft had them
    // swapped.
    const DIOCNATLOOK: u64 = 0xC000_0000 | (84 << 16) | ((b'D' as u64) << 8) | 23;
    const PF_INOUT: u8 = 0;
    const IPPROTO_TCP: u8 = 6;
    const AF_INET: u8 = 2;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct pf_addr {
        addr: [u8; 16],
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct pf_xport {
        data: [u8; 4],
    }
    #[repr(C)]
    struct pfioc_natlook {
        saddr: pf_addr,
        daddr: pf_addr,
        rsaddr: pf_addr,
        rdaddr: pf_addr,
        sxport: pf_xport,
        dxport: pf_xport,
        rsxport: pf_xport,
        rdxport: pf_xport,
        af: u8,
        proto: u8,
        proto_variant: u8,
        direction: u8,
    }
    // Compile-time proof of the layout the ioctl number encodes. (The
    // C struct is align-4 via u32 union members, but every field here
    // is byte-accessed and the kernel copyin/copyout is byte-wise —
    // only size and byte order are ABI-relevant.)
    const _: () = assert!(std::mem::size_of::<pfioc_natlook>() == 84);

    let local = conn.local_addr().ok()?;
    let peer = conn.peer_addr().ok()?;
    let SocketAddr::V4(local4) = local else {
        return original_dst_v6_todo();
    };
    let SocketAddr::V4(peer4) = peer else {
        return original_dst_v6_todo();
    };

    let zero = pf_addr { addr: [0; 16] };
    let zx = pf_xport { data: [0; 4] };
    let mut nl = pfioc_natlook {
        saddr: zero,
        daddr: zero,
        rsaddr: zero,
        rdaddr: zero,
        sxport: zx,
        dxport: zx,
        rsxport: zx,
        rdxport: zx,
        af: AF_INET,
        proto: IPPROTO_TCP,
        proto_variant: 0,
        direction: PF_INOUT,
    };
    nl.saddr.addr[..4].copy_from_slice(&peer4.ip().octets());
    nl.sxport.data[..2].copy_from_slice(&peer4.port().to_be_bytes());
    nl.daddr.addr[..4].copy_from_slice(&local4.ip().octets());
    nl.dxport.data[..2].copy_from_slice(&local4.port().to_be_bytes());

    let fd = unsafe { libc::open(b"/dev/pf\0".as_ptr() as *const libc::c_char, libc::O_RDWR) };
    if fd < 0 {
        return None;
    }
    let rc = unsafe { libc::ioctl(fd, DIOCNATLOOK, &mut nl) };
    unsafe { libc::close(fd) };
    if rc != 0 {
        return None;
    }
    let port = u16::from_be_bytes([nl.rdxport.data[0], nl.rdxport.data[1]]);
    let ip = Ipv4Addr::new(nl.rdaddr.addr[0], nl.rdaddr.addr[1], nl.rdaddr.addr[2], nl.rdaddr.addr[3]);
    Some(SocketAddr::new(ip.into(), port))
}

/// Is `dst` one of this machine's own addresses? Cheap probe: a UDP
/// "connect" sends nothing but makes the kernel pick the source it
/// would use — for a machine-local destination that source IS the
/// destination itself (or loopback for 127/8).
#[cfg(target_os = "macos")]
pub fn machine_local(dst: &SocketAddr) -> bool {
    // Test seam: locality is environmental (interface addresses), so
    // unit tests pin it instead of probing — default false keeps the
    // hijack path exercisable, `true` verifies the suppression.
    #[cfg(test)]
    {
        let _ = dst;
        return crate::intercept::test_machine_local();
    }
    #[cfg(not(test))]
    {
    if dst.ip().is_loopback() {
        return true;
    }
    let Ok(udp) = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)) else {
        return false;
    };
    if udp.connect(dst).is_err() {
        return false;
    }
    udp.local_addr().map(|a| a.ip() == dst.ip()).unwrap_or(false)
    }
}

/// Blocking connect with the source bound to loopback — escapes the
/// rdr (`from ! 127.0.0.0/8`) for machine-local destinations. Only used
/// after `machine_local` confirmed the target is ours, so the connect
/// resolves instantly either way and no timeout handling is needed.
#[cfg(target_os = "macos")]
pub fn loopback_connect(dst: &SocketAddr) -> io::Result<TcpStream> {
    use std::os::unix::io::FromRawFd;
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let lo = libc::sockaddr_in {
        sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as u8,
        sin_port: 0,
        sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes([127, 0, 0, 1]) },
        sin_zero: [0; 8],
    };
    let rc = unsafe {
        libc::bind(
            fd,
            &lo as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as u32,
        )
    };
    if rc != 0 {
        let e = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    let SocketAddr::V4(d4) = dst else {
        unsafe { libc::close(fd) };
        return Err(io::Error::other("loopback escape is ipv4-only for now"));
    };
    let sa = libc::sockaddr_in {
        sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as u8,
        sin_port: d4.port().to_be(),
        sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(d4.ip().octets()) },
        sin_zero: [0; 8],
    };
    let rc = unsafe {
        libc::connect(
            fd,
            &sa as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as u32,
        )
    };
    if rc != 0 {
        let e = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    Ok(unsafe { TcpStream::from_raw_fd(fd) })
}

#[cfg(target_os = "macos")]
fn original_dst_v6_todo() -> Option<SocketAddr> {
    // v6 natlook needs the pfvar sockaddr_in6 layout; the first macOS
    // test run validates v4 end-to-end, then this is filled in.
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn original_dst(_conn: &TcpStream) -> Option<SocketAddr> {
    None
}

// --------------------------------------------------------- firewall ------

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn sh(script: &str) -> io::Result<std::process::Output> {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .output()
}

#[cfg(target_os = "linux")]
fn install_script(port: u16, ipv6: bool) -> String {
    // Dedicated chains make removal deterministic. Order inside the
    // chain: wdm-group bypass, loopback bypass, then redirect. The jump
    // in OUTPUT gates on destination port 80 (plaintext http only).
    format!(
        r#"set -e
if ! getent group {grp} >/dev/null; then groupadd -r {grp} 2>/dev/null || true; fi
GID=$(getent group {grp} | cut -d: -f3)
install_one() {{
  T=$1
  "$T" -t nat -N WDM 2>/dev/null || true
  "$T" -t nat -F WDM
  if [ -n "$GID" ]; then
    "$T" -t nat -A WDM -m owner --gid-owner "$GID" -j RETURN
  fi
  if [ "$T" = iptables ]; then
    "$T" -t nat -A WDM -d 127.0.0.0/8 -j RETURN
  else
    "$T" -t nat -A WDM -d ::1/128 -j RETURN
  fi
  "$T" -t nat -A WDM -p tcp -j REDIRECT --to-ports {port}
  if ! "$T" -t nat -C OUTPUT -p tcp --dport 80 -j WDM 2>/dev/null; then
    "$T" -t nat -A OUTPUT -p tcp --dport 80 -j WDM
  fi
}}
install_one iptables
if [ "{ipv6}" = "1" ]; then install_one ip6tables; fi
"#,
        grp = BYPASS_GROUP,
        port = port,
        ipv6 = if ipv6 { 1 } else { 0 }
    )
}

#[cfg(target_os = "linux")]
fn remove_script() -> String {
    r#"for T in iptables ip6tables; do
  while $T -t nat -C OUTPUT -p tcp --dport 80 -j WDM 2>/dev/null; do
    $T -t nat -D OUTPUT -p tcp --dport 80 -j WDM
  done
  $T -t nat -F WDM 2>/dev/null || true
  $T -t nat -X WDM 2>/dev/null || true
done
"#
    .to_string()
}

#[cfg(target_os = "macos")]
fn install_script(port: u16) -> String {
    // The macOS transparent-redirect dance, validated on macOS 26:
    // rdr alone doesn't capture outbound traffic — the route-to-lo0
    // pass rule pushes it through the loopback where the rdr fires.
    // Two distinct exclusion mechanisms are needed:
    //  * group != on the pass rule handles EXTERNAL destinations — pf's
    //    group matcher does match socket-owner egid (proven: an
    //    egid-8734 process bypasses, others are captured).
    //  * the rdr rule's loopback-SOURCE exclusion handles MACHINE-LOCAL
    //    destinations, which traverse lo0 intrinsically with no
    //    route-to involved, so the group exclusion can never apply
    //    there. The proxy's relay binds a loopback source for those
    //    (see loopback_connect) — rdr rules themselves cannot match
    //    user/group on this pf version (syntax error).
    // Remaining gap: the download ENGINE's own plaintext fetches to a
    // same-machine port-80 server are still recaptured (its connects
    // are inside ureq, not loopback-bound) — see the bring-up report.
    r#"set -e
ANCHOR=/etc/pf.anchors/wdm
mkdir -p /etc/pf.anchors
cat > "$ANCHOR" <<EOF
rdr pass log (all) proto tcp from ! 127.0.0.0/8 to any port 80 -> 127.0.0.1 port {port}
pass out quick route-to lo0 proto tcp from any to any port 80 group != {gid} keep state
EOF
# pf.conf edits, validated empirically on macOS 26 (Darwin 25):
#  * the anchor references CANNOT be appended: pf.conf sections are
#    ordered (options, normalization, queueing, translation, filtering)
#    and a trailing rdr-anchor is a syntax error, so rdr-anchor "wdm"
#    goes right after the last existing rdr-/nat-/scrub-anchor line and
#    anchor "wdm" after the last plain anchor line.
#  * the new file is parse-checked with pfctl -nf before it replaces
#    the live one — a blind append-and-reload corrupts the ruleset and
#    then the naive backup-copy corrupts the backup too.
#  * the group matcher is numeric: pfctl only resolves group NAMES
#    present in the directory, and dscl group creation is unreliable
#    on modern macOS — a fixed high gid needs no directory entry and
#    `chgrp <num>` + chmod g+s works the same.
[ -f /etc/pf.conf.pre-wdm ] || cp /etc/pf.conf /etc/pf.conf.pre-wdm
# idempotent: strip any existing wdm references first (the pre-wdm
# snapshot itself can be polluted when a user or an earlier broken
# installer touched the file by hand), then insert exactly one set.
grep -v wdm /etc/pf.conf > /etc/pf.conf.wdm-clean
awk '
  /^rdr-anchor/ { rdr=NR }
  /^nat-anchor/ && !rdr { nat=NR }
  /^scrub-anchor/ && !rdr && !nat { scrub=NR }
  /^anchor / { anch=NR }
  { lines[NR]=$0 }
  END {
    ins_rdr = rdr ? rdr : (nat ? nat : (scrub ? scrub : 0))
    ins_anch = anch ? anch : 0
    for (i=1; i<=NR; i++) {
      print lines[i]
      if (i == ins_rdr) print "rdr-anchor \"wdm\""
      if (i == ins_anch) print "anchor \"wdm\""
    }
    print "load anchor \"wdm\" from \"/etc/pf.anchors/wdm\""
  }
' /etc/pf.conf.wdm-clean > /etc/pf.conf.wdm-new
if [ -s /etc/pf.conf.wdm-new ] && pfctl -nf /etc/pf.conf.wdm-new 2>/dev/null; then
  cp /etc/pf.conf.wdm-new /etc/pf.conf
else
  echo "wdm: generated pf.conf failed to parse — leaving live config untouched" >&2
  exit 1
fi
rm -f /etc/pf.conf.wdm-new
pfctl -f /etc/pf.conf 2>/dev/null || true
pfctl -E 2>/dev/null || true
"#
    .replace("{port}", &port.to_string())
    .replace("{gid}", &BYPASS_GID.to_string())
}

#[cfg(target_os = "macos")]
fn remove_script() -> String {
    r#"if [ -f /etc/pf.conf.pre-wdm ]; then
  cp /etc/pf.conf.pre-wdm /etc/pf.conf
  rm -f /etc/pf.conf.pre-wdm
fi
rm -f /etc/pf.anchors/wdm
pfctl -a wdm -F all 2>/dev/null || true
pfctl -f /etc/pf.conf 2>/dev/null || true
"#
    .to_string()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn install_rules_for(ipv6: bool) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let script = install_script(INTERCEPT_PORT, ipv6);
    #[cfg(target_os = "macos")]
    let script = {
        let _ = ipv6;
        install_script(INTERCEPT_PORT)
    };
    let out = sh(&script)?;
    if out.status.success() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "firewall install failed (root required): {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn install_rules_for(_ipv6: bool) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported OS"))
}

pub fn remove_rules() -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let out = sh(&remove_script())?;
        if out.status.success() {
            return Ok(());
        }
        return Err(io::Error::other(format!(
            "firewall removal failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported OS"))
}

// ------------------------------------------------------------ wiring -----

#[cfg(target_os = "linux")]
fn has_net_admin(status: &str) -> bool {
    const CAP_NET_ADMIN: u64 = 1 << 12;
    status.lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|mask| mask & CAP_NET_ADMIN != 0)
}

fn can_configure_firewall() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/thread-self/status")
            .map(|status| has_net_admin(&status))
            .unwrap_or_else(|_| unsafe { libc::geteuid() == 0 })
    }
    #[cfg(not(target_os = "linux"))]
    true
}

static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static V6_LISTENER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A SIGKILL cannot run Rust destructors, and a normal Rust watchdog
/// thread dies with the process. This tiny process-level watchdog is the
/// only portable way to guarantee the machine-wide redirect is removed
/// when the owning WDM process disappears.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn watchdog_script(pid: u32) -> String {
    let mut s = format!("while kill -0 {pid} 2>/dev/null; do sleep 1; done\n");
    s.push_str(&remove_script());
    s
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn start_watchdog() {
    if let Err(e) = std::process::Command::new("sh")
        .arg("-c")
        .arg(watchdog_script(std::process::id()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        eprintln!("intercept: watchdog failed to start: {e}");
    }
}

/// Startup entry: when the setting is on, bind the listener, install
/// the kernel redirect rules, and serve. Rule-install failure (no root)
/// disables interception honestly — without the rules nothing is
/// redirected to us, so the proxy would listen for nothing.
pub fn start(st: &Settings) {
    // Browser extension capture does not need kernel interception.
    if !can_configure_firewall() {
        return;
    }
    if STARTED
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    let listener = match TcpListener::bind(("127.0.0.1", INTERCEPT_PORT)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("intercept: listen on 127.0.0.1:{INTERCEPT_PORT}: {e}");
            STARTED.store(false, std::sync::atomic::Ordering::Release);
            return;
        }
    };
    // v6 is additive: an IPv4-only box must not lose the main listener,
    // and a missing v6 listener must not get redirect rules pointed at a
    // dead port.
    #[cfg(target_os = "linux")]
    let listener6 = match TcpListener::bind((Ipv6Addr::LOCALHOST, INTERCEPT_PORT)) {
        Ok(l) => Some(l),
        Err(e) => {
            eprintln!("intercept: listen on [::1]:{INTERCEPT_PORT}: {e}");
            None
        }
    };
    #[cfg(not(target_os = "linux"))]
    let listener6: Option<TcpListener> = None;
    V6_LISTENER.store(listener6.is_some(), std::sync::atomic::Ordering::Release);
    if let Err(e) = install_rules_for(listener6.is_some()) {
        eprintln!("intercept: {e}");
        let _ = remove_rules();
        STARTED.store(false, std::sync::atomic::Ordering::Release);
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    start_watchdog();
    settings_cell().write().unwrap().clone_from(st);
    for listener in [Some(listener), listener6].into_iter().flatten() {
        let st = settings_cell().clone();
        std::thread::spawn(move || {
            intercept::serve(
                listener,
                st,
                |conn| original_dst(conn),
                |msg| {
                    let _ = ipc::send_to_app(msg);
                },
            );
        });
    }
}

/// The settings the running proxy decides by — resynced on every
/// options apply, so file-type/min-size edits reach it without a
/// restart.
fn settings_cell() -> &'static intercept::SharedSettings {
    static C: std::sync::OnceLock<intercept::SharedSettings> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Arc::new(std::sync::RwLock::new(Settings::default())))
}

/// Options-apply entry: enable installs the kernel redirect and starts
/// the proxy on demand; disable removes the redirect. The serve thread,
/// once running, stays — with no rules it is handed nothing, and
/// re-enabling only needs the rules back.
pub fn apply(st: &Settings) {
    if st.kernel_intercept {
        start(st);
        // settings may have changed underneath a running proxy
        if STARTED.load(std::sync::atomic::Ordering::Acquire) {
            let _ = install_rules_for(V6_LISTENER.load(std::sync::atomic::Ordering::Acquire));
        }
    } else if can_configure_firewall() {
        let _ = remove_rules();
    }
    if let Ok(mut g) = settings_cell().write() {
        g.clone_from(st);
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_requires_effective_net_admin() {
        assert!(has_net_admin("Name:\twdm\nCapEff:\t0000000000001200\n"));
        assert!(!has_net_admin("CapPrm:\t0000000000001000\nCapEff:\t0000000000000200\n"));
        assert!(!has_net_admin("CapEff:\tinvalid\n"));
        assert!(!has_net_admin("Name:\twdm\n"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_install_script_has_bypass_and_redirect() {
        let s = install_script(INTERCEPT_PORT, true);
        assert!(s.contains("getent group wdm"));
        assert!(s.contains("--gid-owner \"$GID\" -j RETURN"));
        assert!(s.contains("-d 127.0.0.0/8 -j RETURN"));
        assert!(s.contains("-d ::1/128 -j RETURN"));
        assert!(s.contains("REDIRECT --to-ports 8734"));
        assert!(s.contains("install_one ip6tables"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_install_script_can_skip_ipv6() {
        let s = install_script(INTERCEPT_PORT, false);
        assert!(s.contains("if [ \"0\" = \"1\" ]; then install_one ip6tables; fi"));
    }

    #[test]
    fn watchdog_removes_rules_after_owner_exit() {
        let s = watchdog_script(4242);
        assert!(s.contains("kill -0 4242"));
        #[cfg(target_os = "linux")]
        assert!(s.contains("-t nat -D OUTPUT -p tcp --dport 80 -j WDM"));
        #[cfg(target_os = "macos")]
        assert!(s.contains("pfctl -a wdm -F all"));
    }
}
