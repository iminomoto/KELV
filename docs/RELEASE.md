# Release notes

## v0.6.2

Burn-in protection was made seam-free:

- The 1 px `SHIFT` cycle (six offsets every 3 minutes) no longer leaves a
  1 px seam at the panel edges on the full-bleed Split halves. After
  drawing, `Frame::seal_edges()` fills each edge row/column from the
  nearest interior pixel, so halves and checker frames stay continuous
  under every offset.
- Covered by tests for every `SHIFT` offset and for a shifted Dashboard
  render.

## v0.6.1

Minimal mode was removed entirely:

- The tray minimal switch is gone; Zen mode (firmware ZEN screen) is
  restored as a tray toggle. The dashboard now only renders Main /
  Warning / Critical / Stale states.
- `State::Minimal`, `Dashboard::set_minimal` and `--dump-minimal` were
  removed from the renderer and CLI, and the unused 96 px font variants
  (Temp96 / Unit96) were dropped.
- The `02-minimal` reference frame was removed from `kelv-design`
  (tokens, asset generator, README, and frame files); the frame set is
  now 10 frames.

## v0.6.0

Load telemetry landed on the dashboard:

- **CPU load %** from `GetSystemTimes` deltas — busy share with idle time
  excluded from the kernel total (matches Task Manager within a percent).
- **GPU load % for NVIDIA** from the NVAPI periodic utilization callback
  (graphics domain, sampled every second).
- **GPU load % for AMD / Intel** from vendor-independent PDH `GPU Engine`
  utilization counters, summed across engine instances.
- Unavailable loads show `--%`; temperatures and the rest of the panel keep
  working.

## v0.5.0

The first public release of **kelv** — a native Rust monitor for the
DeepCool LM360 panel.

### Highlights

- **Windows x64 only**, built with the GNU Rust toolchain
  (`stable-x86_64-pc-windows-gnu`, `rust-toolchain.toml`).
- GUI subsystem, embedded icon, version information, and manifest
  (`requireAdministrator`).
- **1-bit, pixel-exact rendering** — 320×240 frames in RGB565, hard
  black/white edges, 16 px minimum label size.
- **Splash + dashboard frames** — Main, Warning, Critical, Calibration,
  Stale, Edge, No-signal (partial/full), and Graph.
- **CPU temperature** via the signed external PawnIO driver, using only
  the matching LGPL-2.1 module: AMD Family 17h/19h/1Ah (`AMDFamily17.bin`)
  or Intel Family 6 (`IntelMSR.bin`). See [`../drivers/README.md`](../drivers/README.md).
- **GPU temperature** via one selected vendor user-mode provider:
  NVIDIA discrete (NVAPI), AMD discrete (ADL), Intel iGPU (IGCL), or
  AMD iGPU. Vendor DLLs are not bundled and add no kernel driver or service.
- **Tray app** with theme-aware icons, install to
  `%LOCALAPPDATA%\KELV\app`, boot task, and clean uninstall.
- **Diagnostics**: `--self-test` (read-only), `--benchmark`, `--dump-frame`,
  and `--dump-splash`.

### Honest status

Release packages are **unsigned**. Windows SmartScreen or antivirus
software may warn about them. Signing is not currently used; releases
remain unsigned until a trusted signing method is adopted (see
[`../ROADMAP.md`](../ROADMAP.md)).

### Build a release

```powershell
powershell.exe -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

This produces `kelv.exe` and `SHA256SUMS.txt` (exe-only; the exe installs
itself). The packaging script checks the source tree, brand consistency, and
the built exe before copying it out.

### CI

GitHub Actions (`windows-latest`): tests, clippy with `-D warnings`, and
a release build. See [`.github/workflows/ci.yml`](../.github/workflows/ci.yml).
