# Roadmap

## Now — v0.6.0

- Windows x64, native Rust, GNU toolchain.
- 1-bit LM360 dashboard (Main, Minimal, Warning, Critical, Calibration,
  Stale, Edge, No-signal, Graph) + boot splash.
- CPU (AMD 17h/19h/1Ah, Intel Family 6) via PawnIO; GPU via one
  selected vendor user-mode provider; RAM metrics.
- CPU load % (`GetSystemTimes` busy share); GPU load % (NVAPI utilization
  callback on NVIDIA, PDH `GPU Engine` counters on AMD / Intel).
- Tray app, install/boot task, clean uninstall, diagnostics
  (`--self-test`, `--benchmark`, `--dump-frame`, `--dump-splash`).
- CI: tests, clippy, release build on `windows-latest`.
- **Unsigned** release packages.

## Next

- Live dashboard renderer switching between Main / Minimal / Graph /
  Calibration views from the tray (the LM360 has no physical controls).
- OLED/LCD burn-in protection (`SHIFT` handling without exposing 1 px
  seams on full-bleed Split halves).
- Trusted code signing for releases — only when a certificate that
  actually reduces SmartScreen/antivirus flags is available. Self-signed
  certificates do **not** help, so they will not be used.

## Not planned

- Bundling or installing WinRing0 — removed; kelv uses PawnIO only.
- Web/Electron UIs, extra kernel drivers, or services beyond PawnIO.
- Non-Windows platforms.

Future work is tracked in issues and pull requests.
