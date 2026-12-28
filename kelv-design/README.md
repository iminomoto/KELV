# KELV Design & Asset Pack

The single source of truth for the visual system of **kelv** on the
**DeepCool LM360** (2.4″, 320×240, approx. 48.8 × 36.6 mm).

## The rules

- **Visual direction:** **Split + Polish F + B Semantic Clean + Polished Graph**
- **Color constraint:** Strict 1-bit (`#000000` / `#FFFFFF` → `0x0000` / `0xFFFF`
  RGB565 LE, 153,600 bytes per frame)
- **Type rule:** Hard **16 px** minimum across every in-panel label;
  Bahnschrift Condensed Bold (or DIN Condensed) thresholded to hard 1-bit
  edges; tabular digit slots so values never shift horizontally
- **Target toolchain:** `x86_64-pc-windows-gnu`, `windows-sys`, zero runtime
  GUI/web dependencies

## Status

| Area | Status |
|---|---|
| Splash (boot-hold) | ✅ Done — `src/splash.rs`, verified byte-exact at step 5/8 |
| Application icon | ✅ Done — 9-entry `kelv-app.ico` → `assets/app.ico` |
| Theme-aware tray icons | ✅ Done — `assets/tray-dark.ico` / `tray-light.ico` |
| Identity (manifest, labels, paths) | ✅ Done — `KELV` everywhere |
| Live dashboard renderer | ⏳ Deferred — see below |
| Load % telemetry | ⏳ Deferred |
| Tray view switching | ⏳ Deferred |
| Burn-in protection | ⏳ Deferred |

## Folder contents

| Path | Contents |
|---|---|
| [`tokens/kelv_tokens.rs`](tokens/kelv_tokens.rs) | Rust design tokens + compile-time geometry, slot, threshold, and Bayer invariants |
| [`brand/`](brand) | Canonical Kelvin Aperture SVGs (24×24 primary + small cut, 3.6-unit clearspace cards, canonical lockups) |
| [`icons/`](icons) | Transparent-background Windows tray PNGs (16..256 px, strictly 2 ARGB colors) + multi-size `kelv-tray-white.ico` / `kelv-tray-black.ico` + curated 9-entry `kelv-app.ico` |
| [`frames/`](frames) | 11 pixel-exact 320×240 frames (`00-splash`..`10-graph` in `.png`, `.rgb565`, `.1bit`), `00-splash-sequence.png`, `contact-sheet.png`, and `SHA256SUMS` |
| [`store-assets/`](store-assets) | Store-ready mark and tiles (44..2048 px) |
| [`generate_assets.ps1`](generate_assets.ps1) | Native Windows generator (WPF Bahnschrift Condensed Bold + .NET) that rebuilds and verifies all `icons/` and `frames/` |

## Design issues resolved

1. **Removed conflicting Gen-1 artifacts:** Archived/excluded the old
   44 px / 7 px / sparkline / vernier / 32-bar-RAM / MSVC specs so only
   the revised Split system remains.
2. **Fixed transparent tray icons + `.ico` packaging:** All
   `icons/kelv-tray-*.png` assets use a transparent (`alpha = 0`) background
   with strictly 2 ARGB values, tight 0.5–1 px margin, and crisp 16×16
   needle-tip legibility, bundled into `kelv-tray-white.ico` and
   `kelv-tray-black.ico` compatible with `build.rs`.
3. **Unified canonical mark in SVG lockups:** Rebuilt
   `brand/kelv-logo-lockup-*.svg` using the exact `kelv-mark.svg` geometry
   (`r = 9.5`, `stroke = 3.6`, `butt` caps, tapered polygon needle,
   3.4 × 3.4 square pivot) and added proper clearspace to
   `kelv-mark-on-*.svg`.
4. **Differentiated `02-minimal`:** Cut load % and the RAM band completely
   so `02-minimal` uses full-height 160×240 split halves with 112 px
   temperatures (2 elements instead of 6).
5. **Fixed `100°C` squishing & Stale spine clearance:** Added
   natural-aspect 3-digit scale tokens (`TEMP_MAIN_3DIGIT = 76`,
   `TEMP_CRITICAL_3DIGIT = 68`, `TEMP_MINIMAL_3DIGIT = 88`,
   `STALE_TEMP_3DIGIT = 72`) and shifted Stale half centers 4 px outward
   (76 / 244) so `100°C` clears the 16 px central spine cleanly.
6. **Per-component thermal thresholds:** Replaced the single 80/95 °C
   assumption with configurable per-sensor defaults (CPU 75/85 °C,
   GPU 78/86 °C), named the offending sensor in `04-critical`, and kept
   RAM excluded from thermal alarms.
7. **Added missing Splash, No Signal (partial & full), and Graph golden
   frames:**
   - `00-splash` + `00-splash-sequence.png`: vertically centered lockup
     with 96×96 canonical Kelvin Aperture + tracked `KELV` wordmark +
     continuous progress bar (no status text). The 188×16 bar has a 2 px
     outline and a 184×12 interior that fills smoothly over 2400 ms,
     holds full for the final 300 ms of the `SPLASH_HOLD_MS_DEFAULT =
     2700 ms` hold, then switches to Main; the sequence sheet samples
     1/8 fill steps (0/8 → 8/8).
   - `08-no-signal-partial`: preserves healthy sensors + RAM when one
     sensor is unavailable or disabled (`--no-cpu` / `--no-gpu`).
   - `09-no-signal-full`: calm uninverted loss frame with 22 px title
     and 16 px action lines.
   - `10-graph`: 1 px crossing halo on the dashed GPU trace and distinct
     endpoint markers (CPU solid disc vs GPU framed square) so coinciding
     values remain readable.
8. **Fixed `05-calibration` swatch bug:** Filled the full 56×24 px dither
   interiors inside 60×28 px boxes with no 4 px bottom gap.

## Implemented wiring

- **Splash (done):** `src/splash.rs` provides the KELV animated boot-hold
  splash (Kelvin Aperture, `KELV` wordmark, continuous progress bar, no
  status text; logo and bar centered with equal 32 px top/bottom margins;
  fill ramps over 2400 ms and holds full for the last 300 ms of the
  2700 ms hold). Step 5/8 is asserted byte-exact against
  `frames/00-splash.rgb565`, and `--dump-splash out.bmp [0..8]` renders
  any 1/8-fill snapshot without opening USB.
- **Application icon (done):** the curated 9-entry high-quality
  anti-aliased `icons/kelv-app.ico` (16, 20, 24, 32, 40, 48, 64, 128,
  256) uses a white Kelvin Aperture mark on a black rounded tile with a
  thin white keyline ring, so the tile stays visible on dark
  taskbars/Explorer (ring) and on light ones (black tile), while the
  white mark always contrasts. It is preserved by `generate_assets.ps1`
  and copied to `assets/app.ico` so `build.rs` embeds 9 `RT_ICON`
  resources in group 1 as required by `scripts/package-release.ps1`.
- **Theme-aware tray icon (done):** `assets/tray-dark.ico` (white mark,
  16..48 px) and `assets/tray-light.ico` (black mark, 16..48 px) are
  embedded by `build.rs` as icon groups 2 and 3; `src/tray.rs` selects
  the mark from
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\SystemUsesLightTheme`
  and refreshes the tray icon on `WM_SETTINGCHANGE` / `WM_THEMECHANGED`.
- **Identity (done):** `assets/app.manifest` uses `KELV.app`; `build.rs`
  and `scripts/package-release.ps1` use `KELV` / `KELV project` /
  `KELV - LM360 1-bit display monitor`; visible tray and CLI labels and
  runtime identifiers use KELV (`KELV_NO_CPU`, `KELV_NODEPLOY`,
  `%LOCALAPPDATA%\KELV`, `%TEMP%\KELV`, `KELV` task, `KELV-LM360`
  mutex, `kelv.exe`).

## Deferred for later implementation

Intentionally left out of this design & asset pass:

- **Live dashboard renderer:** Switching `src/renderer.rs` from the
  earlier dashboard cards/rings/waves to the KELV split dashboard frames
  (01-main .. 10-graph), the 16 px floor tokens, and the no-meter layout.
- **OLED/LCD burn-in protection:** Handling `SHIFT` in `src/renderer.rs`
  without exposing 1 px seams on full-bleed Split halves or clipping
  the 8 px Critical checker frame.
- **CPU & GPU load % telemetry:** Extending `Snapshot` (`src/sensors.rs`)
  with `GetSystemTimes` CPU utilization and vendor GPU utilization
  (`nvapi64.dll`, `atiadlxx.dll`, `ControlLib.dll`).
- **Tray view switching:** Adding Main / Minimal / Graph / Calibration
  mode selection and info/details exposure via `src/tray.rs` (since the
  LM360 has no physical buttons/touch).

## Regenerating & checking

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\kelv-design\generate_assets.ps1
```
