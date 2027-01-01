# kelv

### Temperatures, rendered in pure black & white — straight on your DeepCool LM360 panel.

![kelv dashboard frames](kelv-design/frames/contact-sheet.png)

`kelv` is a native Rust monitor for the **DeepCool LM360** (2.4″, 320×240).
No web UI. No Electron. No extra kernel drivers. One small `kelv.exe` that
streams CPU and GPU temperatures onto the panel in crisp **1-bit** — every
frame is exactly black or white, so what you see is exactly what the panel
shows.

> **v0.8.1 · Windows x64 · Rust (GNU toolchain) · MIT**

---

## ✨ Why kelv is different

| | |
|---|---|
| **🎨 Pixel-exact 1-bit rendering** | Every frame is `0x0000` / `0xFFFF` in RGB565. No greyscale guesswork, no dithered mush — hard edges, legible at 16 px. |
| **⚡ One binary, zero runtime GUI** | Native Rust + `windows-sys` only. No browser, no Node, no web server. |
| **🛡️ Drivers stay put** | CPU reads go through the already-signed external **PawnIO** driver. GPU reads use vendor DLLs *already installed* by your graphics driver — loaded only when that GPU is actually selected. Nothing new is bundled as a kernel driver or service. |
| **🧩 Graceful degradation** | Unsupported or unavailable hardware shows `--` — the rest of the panel, the tray, and other sensors keep working. |
| **🔍 Verifiable by design** | `--self-test` never opens USB or installs drivers. `--dump-frame` / `--dump-splash` render reference frames offline. Releases ship `kelv.exe` with `SHA256SUMS.txt`. |

## 🖥️ What you see on the panel

![Splash sequence](kelv-design/frames/00-splash-sequence.png)

The design system is a single, pixel-exact visual language — **Split + Polish F
+ Semantic Clean + Polished Graph** — built on hard 1-bit edges and a strict
16 px minimum for every label:

- **Main** — CPU and GPU temperatures and load %, split halves, tabular digits that never shift.
- **Warning / Critical** — the offending sensor is named, with unified thresholds (warning at 80 °C, critical at 95 °C for CPU and GPU).
- **No-signal (partial / full)** — healthy sensors stay visible; a calm frame explains what's missing.
- **Graph** — CPU vs GPU history with distinct endpoint markers (tray-switchable).
- **Zen** — KELV-rendered, not firmware: a letter-spaced "ZEN MODE" header and a single CPU temperature.
- **Splash** — the Kelvin Aperture mark and a progress bar that fills over 2400 ms, then holds full for the final 300 ms of the 2700 ms boot hold.

All reference frames live in [`kelv-design/frames/`](kelv-design/frames/): 10 frame sets (`00-splash` through `11-zen`, each in `.png`, `.rgb565` and `.1bit`), plus `00-splash-sequence.png` and `contact-sheet.png` — generated and verified by one script.

## 🌡️ Sensor coverage

| Sensor | How |
|---|---|
| **CPU — AMD Family 17h / 19h / 1Ah** | SMN `0x59800` via PawnIO + `AMDFamily17.bin` |
| **CPU — Intel Family 6** | MSR package temperature via PawnIO + `IntelMSR.bin` |
| **GPU — NVIDIA discrete** | NVAPI (direct) |
| **GPU — AMD discrete** | ADL (user-mode) |
| **GPU — Intel iGPU** | IGCL (user-mode) |
| **GPU — AMD iGPU** | vendor user-mode provider |
| **CPU load %** | `GetSystemTimes` deltas (busy share, idle excluded) |
| **GPU load % — NVIDIA** | NVAPI periodic utilization callback |
| **GPU load % — AMD / Intel** | PDH `GPU Engine` utilization counters |
| **RAM** | System metrics |

GPU priority per start: **NVIDIA discrete → AMD discrete → Intel iGPU → AMD
iGPU**. Only one provider is loaded. Opt out any time with `--no-cpu` /
`--no-gpu` or `KELV_NO_CPU=1`.

> CPU driver modules are unmodified, signed, LGPL-2.1 binaries — see
> [`drivers/README.md`](drivers/README.md) for provenance, hashes, and the
> PawnIO setup flow.

## 🚀 Quick start

```powershell
# Build
cargo build --locked --release

# Run (installs to %LOCALAPPDATA%\KELV\app and starts tray + panel)
.\target\release\kelv.exe
```

Downloaded `kelv.exe` from Releases installs itself on first run and appears in Settings → Apps → Installed apps, where it can be uninstalled.

Or build the release exe + checksums:

```powershell
powershell.exe -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

## 🧰 Commands

| Command | What it does |
|---|---|
| `kelv` | Install/update to `%LOCALAPPDATA%\KELV\app`, install PawnIO during deploy if missing on a supported CPU, and start |
| `kelv --install` | Install/update explicitly (installs PawnIO during deploy if missing) |
| `kelv --uninstall` | Remove the KELV boot task and installed copy |
| `kelv --tray-no-usb` | Start tray/render loop without opening USB |
| `kelv --self-test` | Read-only protocol, renderer, and sensor checks — never opens USB or installs drivers |
| `kelv --benchmark 20` | Headless 20 s render/sensor benchmark |
| `kelv --dump-frame out.bmp` | Render the reference dashboard to a BMP |
| `kelv --dump-splash out.bmp [0..8]` | Render the boot splash (default step 5/8) |
| `kelv --version` | Print version |

An installed tray start retries the verified PawnIO install once if the driver
is still missing (the release build runs elevated). The CPU module loaded from
disk is verified against its pinned SHA-256 every time; KELV does not load a
user-supplied replacement.

Environment: `KELV_NODEPLOY=1` runs from this exe without installing first ·
`KELV_NO_CPU=1` never opens/installs PawnIO. Logs land in
`%LOCALAPPDATA%\KELV\logs\`.

## 🏗️ How it works

```
kelv.exe
  ├─ sensors  (CPU via PawnIO · GPU via one selected vendor DLL · RAM)
  ├─ renderer (1-bit frames · 320×240 · RGB565 · hard 16 px floor)
  ├─ USB      (LM360 panel protocol)
  ├─ tray     (theme-aware icons · light/dark aware)
  └─ deploy   (install to %LOCALAPPDATA%\KELV · boot task · clean uninstall)
```

## 🛠️ Build & test

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

CI runs the same checks on GitHub Actions (`windows-latest`, GNU Rust) —
see [`.github/workflows/ci.yml`](.github/workflows/ci.yml).

## ⚠️ Honest status

Release packages are **unsigned**. Windows SmartScreen or antivirus software
may warn about them. That is a known, deliberate trade-off, not a bug —
see [`docs/RELEASE.md`](docs/RELEASE.md) and [`ROADMAP.md`](ROADMAP.md).

## 📚 Documentation

- [`docs/RELEASE.md`](docs/RELEASE.md) — release notes & build instructions
- [`docs/RELEASE-GUIDELINE.md`](docs/RELEASE-GUIDELINE.md) — uniform tag, title, notes, and attachment rules
- [`ROADMAP.md`](ROADMAP.md) — where kelv is headed
- [`drivers/README.md`](drivers/README.md) — PawnIO, module provenance & licenses
- [`kelv-design/README.md`](kelv-design/README.md) — the visual system, tokens, and asset generation

## 📜 License

**MIT** (see [`LICENSE`](LICENSE)). Driver modules in `drivers/` keep their
own LGPL-2.1 notices — see [`drivers/README.md`](drivers/README.md).
