# WinDivert chain of custody

- Version: WinDivert 2.2.2, binary release variant A
- Download URL: `https://reqrypt.org/download/WinDivert-2.2.2-A.zip`
- Downloaded: 2026-12-12 UTC
- ZIP SHA-256: `63cb41763bb4b20f600b6de04e991a9c2be73279e317d4d82f237b150c5f3f15`
- `x64/WinDivert.dll` SHA-256: `c1e060ee19444a259b2162f8af0f3fe8c4428a1c6f694dce20de194ac8d7d9a2`
- `x64/WinDivert64.sys` SHA-256: `8da085332782708d8767bcace5327a6ec7283c17cfb85e40b03cd2323a90ddc2`

Authenticode inspection on 2026-12-12 UTC (`signtool verify /all /pa`):
`WinDivert64.sys` carries two valid signatures — the publisher's timestamped
Sectigo EV chain and the Microsoft Windows Hardware Compatibility Publisher
chain rooted in Microsoft Root Certificate Authority 2010. `WinDivert.dll`
itself is not Authenticode-signed in this zip; it is the userland API loader,
not the kernel driver.

The zip ships the LGPLv3 license text in `LICENSE`. WDM loads
`WinDivert.dll` at runtime and does not patch or recompile either binary.
The unmodified x64 binaries and upstream license are checked in under
`bin/` and bundled in the Windows MSI and portable ZIP.
