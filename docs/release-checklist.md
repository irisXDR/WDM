# Public release checklist

## Before changing repository visibility

- Review redistribution rights and required notices for shipped artwork and
  bundled binaries. Historical commit `ea168ab` introduced extracted
  third-party artwork; changing repository visibility exposes history, not
  just the current tree. The WDM license does not grant rights to
  third-party content.
- Review repository history for secrets and private material; rotate any
  exposed credentials. Enable private vulnerability reporting and check the
  instructions in [SECURITY.md](../SECURITY.md).
- Confirm the project has permission to distribute all contributions under
  AGPL-3.0-or-later.

## Before publishing binaries

- Run the Windows, Linux, macOS and FreeBSD checks. Build and smoke-test the
  packages on their target systems, including upgrades and startup.
- Verify the signed extension, Windows update manifest, and published
  `SHA256SUMS.txt`. Set the documented release credentials without committing
  them. A browser store publication is separate.
- Update `version.md` and all three Cargo package versions together.
  Dispatch `Release` only after the checks above pass.
