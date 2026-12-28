# Release notes

## v0.5.0

- Windows x64 release built with the GNU Rust toolchain
  (`stable-x86_64-pc-windows-gnu`).
- GUI subsystem, embedded icon/version/manifest (`requireAdministrator`).
- CPU temperature via PawnIO with only the matching LGPL-2.1 module
  (AMD Family 17h/19h/1Ah or Intel Family 6); GPU via one selected vendor
  user-mode provider.
- Release packages are **unsigned**. Windows SmartScreen or antivirus
  software may warn about them.

Build a release zip and `SHA256SUMS.txt` with:

```powershell
powershell.exe -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

CI runs on GitHub Actions (`windows-latest`): tests, clippy, and a release
build. See [`.github/workflows/ci.yml`](../.github/workflows/ci.yml).
