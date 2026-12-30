# Network download interception

The browser extension hands downloads to WDM through native messaging. The optional network-level backend is separate and handles only plaintext HTTP; HTTPS capture still needs the browser extension.

| Platform | Network-level backend |
| --- | --- |
| Windows | [WinDivert](windivert/SOURCE.md) and the WDM interception helper ([implementation](../src/platform/divert.rs)). The MSI configures the helper. |
| Linux | Netfilter redirects eligible connections into the [WDM proxy](../src/intercept.rs). The [platform backend](../src/platform/redir.rs) manages the redirect rules. |
| macOS | The [platform backend](../src/platform/redir.rs) uses `pf` to redirect connections into the same proxy. This requires a privileged helper. |
| FreeBSD | Browser extension only; no network-level backend. |
