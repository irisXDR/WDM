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

// Proxy auto-config helper functions (the Netscape PAC API plus the
// Internet Explorer "Ex" extensions), written for WDM. The DNS and local
// address lookups are native: __wdmDnsResolve / __wdmDnsResolveEx /
// __wdmMyIp / __wdmMyIpEx return "" when nothing is found.

function alert(msg) {}

function dnsResolve(host) {
  var r = __wdmDnsResolve(String(host));
  return r === '' ? null : r;
}

function dnsResolveEx(host) {
  return __wdmDnsResolveEx(String(host));
}

function myIpAddress() {
  var r = __wdmMyIp();
  return r === '' ? '127.0.0.1' : r;
}

function myIpAddressEx() {
  return __wdmMyIpEx();
}

function isPlainHostName(host) {
  return String(host).indexOf('.') < 0;
}

function dnsDomainIs(host, domain) {
  host = String(host).toLowerCase();
  domain = String(domain).toLowerCase();
  return host.length >= domain.length &&
    host.substring(host.length - domain.length) === domain;
}

function localHostOrDomainIs(host, hostdom) {
  host = String(host).toLowerCase();
  hostdom = String(hostdom).toLowerCase();
  if (host === hostdom) return true;
  return host.indexOf('.') < 0 &&
    hostdom.substring(0, host.length + 1) === host + '.';
}

function isResolvable(host) {
  return dnsResolve(host) !== null;
}

function isResolvableEx(host) {
  return dnsResolveEx(host) !== '';
}

function dnsDomainLevels(host) {
  var s = String(host), n = 0;
  for (var i = 0; i < s.length; i++) {
    if (s.charAt(i) === '.') n++;
  }
  return n;
}

// Dotted IPv4 text -> 32-bit number, or null.
function __wdmIp4(s) {
  var p = String(s).split('.');
  if (p.length !== 4) return null;
  var n = 0;
  for (var i = 0; i < 4; i++) {
    if (!/^[0-9]{1,3}$/.test(p[i])) return null;
    var b = parseInt(p[i], 10);
    if (b > 255) return null;
    n = n * 256 + b;
  }
  return n;
}

function isInNet(host, pattern, mask) {
  var a = __wdmIp4(host);
  if (a === null) {
    var r = dnsResolve(host);
    if (r === null) return false;
    a = __wdmIp4(r);
    if (a === null) return false;
  }
  var p = __wdmIp4(pattern), m = __wdmIp4(mask);
  if (p === null || m === null) return false;
  return ((a & m) >>> 0) === ((p & m) >>> 0);
}

// "10.0.0.0/8" style prefixes, for any of the addresses in a
// ";"-separated list (IPv4 only).
function isInNetEx(ipList, prefix) {
  var parts = String(prefix).split('/');
  var net = __wdmIp4(parts[0]);
  var bits = parts.length > 1 ? parseInt(parts[1], 10) : 32;
  if (net === null || isNaN(bits) || bits < 0 || bits > 32) return false;
  var mask = bits === 0 ? 0 : (0xffffffff << (32 - bits)) >>> 0;
  var ips = String(ipList).split(';');
  for (var i = 0; i < ips.length; i++) {
    var a = __wdmIp4(ips[i]);
    if (a !== null && ((a & mask) >>> 0) === ((net & mask) >>> 0)) return true;
  }
  return false;
}

function sortIpAddressList(list) {
  return String(list);
}

function getClientVersion() {
  return '1.0';
}

function shExpMatch(str, pattern) {
  var re = '^', specials = '\\^$+.()|{}[]/';
  pattern = String(pattern);
  for (var i = 0; i < pattern.length; i++) {
    var c = pattern.charAt(i);
    if (c === '*') re += '.*';
    else if (c === '?') re += '.';
    else if (specials.indexOf(c) >= 0) re += '\\' + c;
    else re += c;
  }
  return new RegExp(re + '$').test(String(str));
}

var __wdmDays = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'];
var __wdmMonths = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN',
                   'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];

// Arguments without a trailing "GMT", and whether it was there.
function __wdmArgs(args) {
  var a = [];
  for (var i = 0; i < args.length; i++) a.push(args[i]);
  var gmt = a.length > 0 && String(a[a.length - 1]).toUpperCase() === 'GMT';
  if (gmt) a.pop();
  return { a: a, gmt: gmt };
}

// lo..hi inclusive, wrapping past the end when lo > hi.
function __wdmIn(v, lo, hi) {
  return lo <= hi ? (v >= lo && v <= hi) : (v >= lo || v <= hi);
}

function weekdayRange() {
  var x = __wdmArgs(arguments), a = x.a, d = new Date();
  var today = x.gmt ? d.getUTCDay() : d.getDay();
  var w1 = __wdmDays.indexOf(String(a[0]).toUpperCase());
  if (w1 < 0) return false;
  if (a.length < 2) return today === w1;
  var w2 = __wdmDays.indexOf(String(a[1]).toUpperCase());
  if (w2 < 0) return false;
  return __wdmIn(today, w1, w2);
}

function dateRange() {
  var x = __wdmArgs(arguments), a = x.a, d = new Date();
  var cur = {
    d: x.gmt ? d.getUTCDate() : d.getDate(),
    m: x.gmt ? d.getUTCMonth() : d.getMonth(),
    y: x.gmt ? d.getUTCFullYear() : d.getFullYear()
  };
  function kind(v) {
    if (typeof v === 'string' && __wdmMonths.indexOf(v.toUpperCase()) >= 0) return 'm';
    return Number(v) > 31 ? 'y' : 'd';
  }
  function val(v, k) {
    return k === 'm' ? __wdmMonths.indexOf(String(v).toUpperCase()) : Number(v);
  }
  if (a.length === 1) {
    var k = kind(a[0]);
    return cur[k] === val(a[0], k);
  }
  if (a.length === 2) {
    var k2 = kind(a[0]);
    return __wdmIn(cur[k2], val(a[0], k2), val(a[1], k2));
  }
  if (a.length === 4) {
    var k0 = kind(a[0]), k1 = kind(a[1]);
    if (k0 === 'd' && k1 === 'm') {
      return __wdmIn(cur.m * 32 + cur.d,
                     val(a[1], 'm') * 32 + val(a[0], 'd'),
                     val(a[3], 'm') * 32 + val(a[2], 'd'));
    }
    if (k0 === 'm' && k1 === 'y') {
      var c = cur.y * 12 + cur.m;
      return c >= val(a[1], 'y') * 12 + val(a[0], 'm') &&
             c <= val(a[3], 'y') * 12 + val(a[2], 'm');
    }
    return false;
  }
  if (a.length === 6) {
    var c6 = (cur.y * 12 + cur.m) * 32 + cur.d;
    return c6 >= (val(a[2], 'y') * 12 + val(a[1], 'm')) * 32 + val(a[0], 'd') &&
           c6 <= (val(a[5], 'y') * 12 + val(a[4], 'm')) * 32 + val(a[3], 'd');
  }
  return false;
}

function timeRange() {
  var x = __wdmArgs(arguments), a = x.a, d = new Date();
  for (var i = 0; i < a.length; i++) a[i] = Number(a[i]);
  var h = x.gmt ? d.getUTCHours() : d.getHours();
  var c = h * 3600 + (x.gmt ? d.getUTCMinutes() : d.getMinutes()) * 60 +
          (x.gmt ? d.getUTCSeconds() : d.getSeconds());
  var lo, hi;
  if (a.length === 1) return h === a[0];
  if (a.length === 2) {
    lo = a[0] * 3600; hi = a[1] * 3600 + 3599;
  } else if (a.length === 4) {
    lo = a[0] * 3600 + a[1] * 60; hi = a[2] * 3600 + a[3] * 60 + 59;
  } else if (a.length === 6) {
    lo = a[0] * 3600 + a[1] * 60 + a[2]; hi = a[3] * 3600 + a[4] * 60 + a[5];
  } else {
    return false;
  }
  return __wdmIn(c, lo, hi);
}

// Calls the script's entry point: IE's FindProxyForURLEx when defined
// (it may return IPv6-aware answers), else FindProxyForURL.
function __wdmFind(url, host) {
  if (typeof FindProxyForURLEx === 'function') {
    return String(FindProxyForURLEx(url, host));
  }
  return String(FindProxyForURL(url, host));
}
