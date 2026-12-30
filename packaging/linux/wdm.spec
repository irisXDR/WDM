#  WDM - Web Download Manager, an open sourced
#  multi platform Download Manager written in RUST
#
#  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
#
#  This file is part of WDM.
#
#  WDM is free software: you can redistribute it and/or modify
#  it under the terms of the GNU Affero General Public License v3.0 as published
#  by the Free Software Foundation, either version 3 of the License, or
#  (at your option) any later version.
#
#  WDM is distributed in the hope that it will be useful,
#  but WITHOUT ANY WARRANTY; without even the implied warranty of
#  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
#  GNU Affero General Public License v3.0 for more details.
#
#  WDM is inspired from IDM
#
#  You should have received a copy of the GNU Affero General Public License v3.0
#  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

Name:           wdm
Version:        @VERSION@
Release:        1%{?dist}
Summary:        WDM - Web Download Manager

License:        AGPL-3.0-or-later
URL:            https://github.com/irisXDR/WDM
Source0:        wdm.tar.gz
Source1:        wdm.desktop
BuildArch:      @ARCH@
Requires:       libX11 libX11-xcb libXcursor libXi libxcb libxkbcommon libxkbcommon-x11 libwayland-client libwayland-cursor libwayland-egl mesa-libEGL mesa-libGL openssl-libs

%description
Segmented download manager with queues and scheduling.

%prep
%setup -q -n wdm-%{version}

%install
mkdir -p %{buildroot}/usr
cp -a bin share %{buildroot}/usr/
install -D -m 0644 %{SOURCE1} %{buildroot}%{_sysconfdir}/xdg/autostart/wdm.desktop

%files
%license /usr/share/doc/wdm/LICENSE
/usr/bin/wdm
/usr/share/applications/io.github.irisxdr.WDM.desktop
/usr/share/metainfo/io.github.irisxdr.WDM.metainfo.xml
/usr/share/icons/hicolor/256x256/apps/io.github.irisxdr.WDM.png
%{_sysconfdir}/xdg/autostart/wdm.desktop

%changelog
* Wed Jan 01 2025 irisXDR
- Initial packaged release
