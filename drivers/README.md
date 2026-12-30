# CPU sensor driver — PawnIO + `AMDFamily17.bin` / `IntelMSR.bin`

kelv reads CPU temperature through the **signed external PawnIO driver**
(`namazso.PawnIO`) plus **one unmodified, signed bytecode module** matching
the detected CPU. No other driver is used, bundled, or installed.

| CPU | Module | Read |
|---|---|---|
| AMD Family 17h / 19h / 1Ah | `AMDFamily17.bin` | SMN `0x59800` (`ioctl_read_smn`) |
| Intel Family 6 | `IntelMSR.bin` | Package temperature (`ioctl_read_msr`) |

GPU temperature providers add **no kernel driver, service, or bundled
library**. They use vendor user-mode DLLs already installed by the graphics
driver (`nvapi64.dll`, `atiadlxx.dll`, or `ControlLib.dll`) and load only
the DLL for the single hardware-selected GPU provider. See
[`../README.md`](../README.md) for the GPU priority and opt-out flags.

## What kelv does *not* do

- **No WinRing0.** kelv does not use, bundle, or install
  `WinRing0x64.sys` (or any WinRing0 device/cleanup code).
- **No other driver fallback.** If PawnIO is unavailable, CPU shows `--`
  while GPU, RAM, tray, and panel streaming continue normally.

## Provenance and licenses

Both modules are unmodified signed binaries from
[`namazso/PawnIO.Modules`](https://github.com/namazso/PawnIO.Modules) release
**`0.2.12`** (asset `release_0_2_12.zip`):

| Module | Size | SHA-256 | Source | License |
|---|---|---|---|---|
| `drivers/AMDFamily17.bin` | **10,652 bytes** | `DAE74615761B78BDF064DFB3E136252DDCC6FC727D88F14738D0E5800D427A91` | [`AMDFamily17.p`](https://github.com/namazso/PawnIO.Modules/blob/main/AMDFamily17.p) | LGPL-2.1-or-later |
| `drivers/IntelMSR.bin` | **5,452 bytes** | `30A5A302283DE1E080DFEE99E686ECA91D7E53E911095CB91A320FB961F1CE12` | [`IntelMSR.p`](https://github.com/namazso/PawnIO.Modules/blob/main/IntelMSR.p) | LGPL-2.1-or-later |

The full LGPL-2.1 license text for both modules is in
[`PawnIO-Modules-COPYING.txt`](PawnIO-Modules-COPYING.txt).

* **PawnIO driver (`PawnIO_setup.exe`)** — developed by `namazso`, licensed
  under **GPL-2.0-or-later** with a linking exception for independent
  programs communicating solely via `DeviceIoControl`. KELV neither bundles
  nor links GPL code from PawnIO; it communicates strictly through Win32
  `DeviceIoControl` on `\\?\GLOBALROOT\Device\PawnIO`.
  * Setup repo: `https://github.com/namazso/PawnIO.Setup`

## Runtime behavior and LGPL-2.1 module loading

CPU support is hardware-gated with CPUID before any driver or module is
touched. When CPU temperature support is enabled (no `KELV_NO_CPU` truthy
value and no `--no-cpu`):

1. KELV classifies the CPU from CPUID. Supported targets are AMD Family
   17h/19h/1Ah and Intel Family 6. Unsupported CPUs never open or install
   PawnIO and never extract or load a module.
2. On a supported CPU, KELV tries to open an existing
   `\\?\GLOBALROOT\Device\PawnIO` device (falling back to `\\.\PawnIO` or
   starting an already-installed `PawnIO` service if stopped).
3. During `--install` / auto-deploy or tray startup, if PawnIO is not
   installed yet and the process is elevated:
   * it downloads `PawnIO_setup.exe` over HTTPS from
     `https://github.com/namazso/PawnIO.Setup/releases/latest/download/PawnIO_setup.exe`
     (WinHTTP with HTTPS-only redirect policy);
   * verifies the Authenticode trust chain with `WinVerifyTrust` and checks
     that the leaf signing certificate belongs to `namazso`;
   * runs `PawnIO_setup.exe -install -silent` hidden and deletes the
     temporary installer file afterward.
4. `--self-test` and `--benchmark` are strictly read-only and never
   download or install PawnIO (or extract a module to disk).
5. KELV loads only the module matching the CPU:
   * AMD: `AMDFamily17.bin` from
     `%LOCALAPPDATA%\KELV\modules\AMDFamily17.bin` if present on disk, so
     users can replace the LGPL-2.1 module per Section 6; otherwise the
     bundled copy is extracted there during install/tray launch.
   * Intel: `IntelMSR.bin` from
     `%LOCALAPPDATA%\KELV\modules\IntelMSR.bin` with the same on-disk
     override and extract-on-install/tray behavior.
   * AMD reads SMN `0x59800` via `ioctl_read_smn`; Intel reads
     `IA32_TEMPERATURE_TARGET` (`0x1A2`) once for TjMax and then
     `IA32_PACKAGE_THERM_STATUS` (`0x1B1`, falling back to
     `IA32_THERM_STATUS` `0x19C`) via `ioctl_read_msr`.
6. Reads hold `Global\Access_PCI` to prevent concurrent PCI configuration
   space races with HWiNFO/LibreHardwareMonitor.
7. If PawnIO is unavailable (for example an offline first run or a missing
   administrator token), there is no other driver fallback: CPU shows `--`
   while GPU, RAM, tray, and panel streaming continue normally.

## Opt-out and uninstall

* Set `KELV_NO_CPU=1` before launching (or pass `--no-cpu` with
  `--tray-no-usb`, `--self-test`, or `--benchmark`) to never open or install
  PawnIO and never extract or load either module.
* `--uninstall` removes the `KELV` task, installed exe, logs, and both
  extracted modules (`%LOCALAPPDATA%\KELV\modules\AMDFamily17.bin` and
  `IntelMSR.bin`), and the install folder is deleted after the reboot.
  The shared system `PawnIO` installation stays intact so other tools
  (FanControl, LibreHardwareMonitor, OpenRGB) keep working.
* On exit, transient files in `%TEMP%\KELV\` (`PawnIO_setup-<pid>.exe`
  and `schtasks-<pid>.out`) are deleted, stale leftovers are swept on
  startup, and the empty temp directory is removed. PawnIO is a shared,
  permanently installed driver service, not a service started per run, so
  it remains installed and running after `kelv.exe` exits. To avoid PawnIO
  entirely, use `KELV_NO_CPU=1` / `--no-cpu`.
* WinRing0 support was fully removed. KELV no longer opens WinRing0
  devices and no longer provides WinRing0 cleanup or install logic. A
  stopped `WinRing0_1_2_0` service left by a pre-PawnIO build must be
  removed once from an elevated shell (`sc.exe delete WinRing0_1_2_0`)
  along with any leftover `%TEMP%\KELV\WinRing0x64.sys`.
