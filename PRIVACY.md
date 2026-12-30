# Privacy Policy — WDM Integration Module

Last updated December 6, 2026.

## Summary

The WDM Integration Module sends download information to the WDM desktop
application on your computer, which uses it to request files from their
sources. The extension has no developer data collection, analytics,
advertising or telemetry.

## What the extension does

The extension hands download jobs from your browser to WDM, processing the
following data for that purpose.

- **Browsing activity.** Download URLs, referring pages, and page or media
  URLs, used to find downloadable files and identify their source.
- **Website activity.** The extension checks download events and the actions
  you use to start a download against your capture settings.
- **Website content and request context.** A handoff can include a filename,
  response metadata, request headers, cookies, a form submission, the browser's
  user agent and its configured proxy, used to fetch files that depend on the
  original request or your signed-in session.

## How data moves

The extension hands data to WDM on your computer over the browser's native
messaging channel, and WDM contacts the download source to retrieve the file.
Browser cookies supplied with a download are scoped to the captured host and
its associated media hosts. You can turn automatic download capture off from
the extension's toolbar menu.

## Data retention

The extension saves capture preferences and site settings in local browser
storage and keeps detected media information for the browser session. WDM
keeps download history and the context needed to retry or resume a download
in your local profile, encrypting stored cookies, form bodies and captured
request headers. You can remove download entries from WDM.

## Permissions used

| Permission | Why it's needed |
|---|---|
| `downloads` | Intercept browser downloads and offer them to WDM |
| `cookies` | Forward session cookies so WDM can download authenticated files |
| `webRequest` | Detect media resources and read download response headers |
| `tabs`, `contextMenus` | "Download with WDM" menus and per-tab link grabbing |
| `storage` | Remember your capture preference |
| `nativeMessaging` | Talk to the WDM desktop app |
| `<all_urls>` | Downloads can come from any website |

## Contact

Questions or concerns: open an issue on the project repository.
