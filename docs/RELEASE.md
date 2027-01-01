# Release notes

## v0.8.1

### Fix

- **Installs, upgrades, and uninstalls no longer stop unrelated `kelv.exe`
  copies** (development builds or a copy run from `dist\`), and abort file
  replacement with an actionable error if the installed copy cannot be
  monitored or stopped. Uninstall also leaves no recreated `%TEMP%\KELV`
  folder behind.
- **CPU driver modules loaded from disk are verified against the pinned
  SHA-256** of the signed module before use; empty, truncated, or modified
  copies are rejected and replaced with the bundled verified bytes. KELV
  does not load user-supplied module overrides.
- **PawnIO is installed during deploy** on a supported CPU when missing, and
  the installed tray retries the verified install once at startup if it is
  still missing. `--self-test` and `--benchmark` remain read-only.
- **The non-GDI+ fallback renderer** places headers, readings, and RAM text
  inside their own panes and areas, and the 1 px burn-in shift is applied
  without cropping the frame when the shift is zero.
- **Pause, Zen, and Graph modes** keep the splash hold on resume, apply
  brightness commands in every view, and pace frames consistently.
- **GPU utilization telemetry** drops stale samples after 5 s and releases
  its driver callback when the provider shuts down.
- **Console, logoff, and shutdown close** now finish within Windows' 5 s
  close timeout, and a cleanup that misses the deadline is logged.
- **Documentation now matches the app**: warning at 80 °C and critical at
  95 °C for both CPU and GPU, 10 reference frame sets, and the actual
  PawnIO install flow.

## v0.8.0

### Feature

- **Zen and Graph views are remembered across reboot** — the last chosen
  view is restored at startup instead of resetting to the default view.

### Fix

- **Pause always resumes on start** — pausing is transient, so a paused
  panel is never restored after a reboot.

## v0.7.0

### Feature

- **Zen mode is now rendered by kelv itself** — a letter-spaced "ZEN MODE"
  header, a divider, and a single CPU temperature, instead of the
  firmware's ZEN screen.
- **New Graph view** from the tray: CPU and GPU temperature traces over
  the last 60 seconds, with axis labels and a threshold line. Since the
  LM360 has no physical controls, the tray is the only way to switch
  views.
- **All panel text now uses Bahnschrift Bold**, falling back to Segoe UI
  when Bahnschrift is unavailable.

### Fix

- **Uninstall now fully removes the install folder**, modules, and logs
  after the reboot, instead of leaving them behind.

## v0.6.2

### Fix

- The 1 px burn-in shift (every 3 minutes) no longer leaves a visible
  seam at the panel edges on the split halves or the warning/critical
  frames. Every edge now fills continuously, so the shift is only the
  intended 1 px movement of the display.
- The RAM label and percentage text are now perfectly centered on the
  segment bar, instead of sitting 1–2 px below it.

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
