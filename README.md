# kelv

Native Rust implementation for the DeepCool LM360 monitor.

kelv streams CPU and GPU temperatures to a DeepCool LM360 panel and provides
a Windows tray app. It is Windows x64 only.

## What it does

- Streams temperature readings to the LM360 panel.
- Shows a tray app with system status.
- CPU temperature (supported CPUs only): AMD Family 17h/19h/1Ah (SMN) and
  Intel Family 6 (MSR), via the signed external PawnIO driver and only the
  matching LGPL-2.1 module (`AMDFamily17.bin` or `IntelMSR.bin`). See
  [`drivers/README.md`](drivers/README.md).
- GPU temperature: one vendor user-mode provider per start — NVIDIA discrete
  (NVAPI), AMD discrete (ADL), Intel iGPU (IGCL), or AMD iGPU. Vendor DLLs
  are loaded only when selected; they are not bundled and add no kernel
  driver or service.
- Unsupported or unavailable hardware shows `--` without affecting other
  sensors, the tray, or panel streaming.

## Usage

```
kelv                  Install/update to %LOCALAPPDATA%\KELV\app and start
kelv --install       Install/update explicitly
kelv --uninstall     Remove the KELV boot task and installed copy
kelv --tray-no-usb  Start tray/render loop without opening USB
kelv --self-test     Read-only protocol, renderer, and sensor checks
kelv --benchmark 20  Headless 20 s render/sensor benchmark
kelv --version       Print version
```

Opt out of CPU or GPU support with `--no-cpu` / `--no-gpu`, or set
`KELV_NO_CPU=1` before launching. Logs are written to
`%LOCALAPPDATA%\KELV\logs\`.

## Build

Requires Rust (toolchain `stable-x86_64-pc-windows-gnu`, see
`rust-toolchain.toml`).

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

To build a release zip and `SHA256SUMS.txt`:

```powershell
powershell.exe -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

## Status

Release packages are **unsigned**. Windows SmartScreen or antivirus software
may warn about them. See [`docs/RELEASE.md`](docs/RELEASE.md).

## License

MIT (see [`LICENSE`](LICENSE)). Driver modules in `drivers/` retain their
own LGPL-2.1 notices; see [`drivers/README.md`](drivers/README.md).
