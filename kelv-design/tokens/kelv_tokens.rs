#![allow(dead_code)]

//! KELV design tokens — Split dashboard + B Semantic Clean dither +
//! glance-first polish F + Polished Graph (revised for kelv).
//!
//! Strict 1-bit: black/white only (#000000 / #FFFFFF). Dithering supplies
//! semantic state only (one density = one meaning).
//! Tagline: "Monitor the signal. Remove the noise."

pub const BLACK: u32 = 0x000000;
pub const WHITE: u32 = 0xFFFFFF;

// Panel: 2.4-inch 320x240 physical display.
pub const PANEL_W: u32 = 320;
pub const PANEL_H: u32 = 240;
pub const PANEL_DIAGONAL_IN: f32 = 2.4;
pub const PANEL_PHYS_W_MM: f32 = 48.8; // approximate (4:3 2.4")
pub const PANEL_PHYS_H_MM: f32 = 36.6; // approximate
pub const TARGET_FPS: u32 = 10;

// Split polarity (normal state).
pub const CPU_HALF_BG: u32 = WHITE;
pub const CPU_HALF_FG: u32 = BLACK;
pub const GPU_HALF_BG: u32 = BLACK;
pub const GPU_HALF_FG: u32 = WHITE;
pub const RAM_BAND_BG: u32 = BLACK;
pub const RAM_BAND_FG: u32 = WHITE;

// Warning polarity: affected half flips against normal inside the 12 px
// checker alarm frame. Unaffected half and RAM band keep normal polarity.
pub const WARN_CPU_HALF_BG: u32 = BLACK;
pub const WARN_CPU_HALF_FG: u32 = WHITE;
pub const WARN_GPU_HALF_BG: u32 = WHITE;
pub const WARN_GPU_HALF_FG: u32 = BLACK;

// Critical polarity: full-panel inversion, RAM band included.
pub const CRITICAL_CPU_HALF_BG: u32 = BLACK;
pub const CRITICAL_CPU_HALF_FG: u32 = WHITE;
pub const CRITICAL_GPU_HALF_BG: u32 = WHITE;
pub const CRITICAL_GPU_HALF_FG: u32 = BLACK;
pub const CRITICAL_RAM_BAND_BG: u32 = WHITE;
pub const CRITICAL_RAM_BAND_FG: u32 = BLACK;

// Main layout: 160 + 160 = 320; 192 split + 48 RAM band = 240.
pub const HALF_W: u32 = 160;
pub const SPLIT_ZONE_H: u32 = 192;
pub const RAM_BAND_H: u32 = 48;

// Inside each Main half: 8 + 144 + 8 = 160;
// 16 pad + 28 load + 16 gap + 116 temp + 16 pad = 192.
pub const HALF_PAD_X: u32 = 8;
pub const HALF_CONTENT_W: u32 = 144;
pub const HALF_PAD_TOP: u32 = 16;
pub const LOAD_ZONE_H: u32 = 28;
pub const HALF_GAP_H: u32 = 16;
pub const TEMP_ZONE_H: u32 = 116;
pub const HALF_PAD_BOTTOM: u32 = 16;

// True Minimal layout: cuts load % and RAM band completely so temperatures
// dominate full-height 160x240 split halves (2 elements total).
pub const MINIMAL_ZONE_H: u32 = PANEL_H;
pub const MINIMAL_PAD_TOP: u32 = 20;
pub const MINIMAL_LABEL_ZONE_H: u32 = 28;
pub const MINIMAL_DIGIT_SLOT: u32 = 52; // 2-digit at TEMP_MINIMAL (112 px)
pub const MINIMAL_DIGIT_SLOT_3DIGIT: u32 = 39; // 3-digit at TEMP_MINIMAL_3DIGIT (88 px)

// Polish F type alignment.
pub const LABEL_LETTERSPACING: u32 = 5;
pub const LOAD_PCT_COLUMN_X: u32 = 152; // half-local right edge
pub const TEMP_DIGIT_SLOT: u32 = 50; // 2-digit at 92 px
pub const TEMP_DIGIT_SLOT_3DIGIT: u32 = 38; // 3-digit at 76 px (natural aspect, no squish)
pub const TEMP_UNIT_W: u32 = 26; // at 92 px (24 px degC)
pub const TEMP_UNIT_W_3DIGIT: u32 = 24; // at 76 px (22 px degC)
pub const TEMP_UNIT_GAP: u32 = 2;
pub const RAM_PCT_COLUMN_X: u32 = 112; // panel x right edge

// RAM band: 8 + 104 + 11 + 188 + 9 = 320; 13 + 22 + 13 = 48.
pub const RAM_BAND_PAD_X: u32 = 8;
pub const RAM_LABEL_W: u32 = 104;
pub const RAM_GAP_X: u32 = 11;
pub const RAM_BAR_W: u32 = 188;
pub const RAM_BAND_PAD_RIGHT: u32 = 9;
pub const RAM_BAND_PAD_Y: u32 = 13;
pub const RAM_CONTENT_H: u32 = 22;

// Chunky 8-segment RAM bar at (123, 205), 188 x 22 px.
pub const RAM_BAR_X: u32 = 123;
pub const RAM_BAR_Y: u32 = 205;
pub const RAM_BAR_H: u32 = 22;
pub const RAM_BAR_SEGMENTS: u32 = 8;
pub const RAM_BAR_SEGMENT_W: u32 = 20;
pub const RAM_BAR_SEGMENT_GAP: u32 = 4;
pub const RAM_BAR_SEGMENT_STEP: u32 = 24;
pub const RAM_BAR_EMPTY_OUTLINE: u32 = 2;

/// Filled RAM segments for an exact percentage: nearest eighth.
/// `ram_filled_segments(64) == 5`.
pub const fn ram_filled_segments(pct: u32) -> u32 {
    (pct * RAM_BAR_SEGMENTS + 50) / 100
}

pub const MAIN_ELEMENT_COUNT: u32 = 6;
pub const MINIMAL_ELEMENT_COUNT: u32 = 2;

// Type scale (px, panel space). Hard floor: LABEL_FLOOR = 16 px.
// Native Windows reference font: Bahnschrift Condensed Bold (or DIN Condensed).
pub const TEMP_MINIMAL: u32 = 112; // Minimal full-height split temperatures
pub const TEMP_MINIMAL_3DIGIT: u32 = 88; // Minimal 3-digit natural scale
pub const TEMP_MAIN_WARNING: u32 = 92; // Main + Warning 2-digit temperatures
pub const TEMP_MAIN_3DIGIT: u32 = 76; // Main + Warning 3-digit natural scale (no squish)
pub const TEMP_CRITICAL: u32 = 80; // Critical 2-digit under banner
pub const TEMP_CRITICAL_3DIGIT: u32 = 68; // Critical 3-digit natural scale
pub const TEMP_UNIT_TYPE: u32 = 24; // cap-aligned degC unit at 92 px
pub const TEMP_UNIT_MINIMAL: u32 = 28; // cap-aligned degC unit at 112 px
pub const LOAD_TYPE: u32 = 22; // load label + % columns, bold, type only
pub const RAM_LABEL: u32 = 20; // "RAM" + exact %
pub const ALERT_BANNER: u32 = 19; // Critical banner
pub const NO_SIGNAL_TITLE: u32 = 22; // Full No Signal headline
pub const SPLASH_WORDMARK_SIZE: u32 = 34; // "KELV" on splash
pub const LABEL_FLOOR: u32 = 16; // Warning tag, stale spine, graph & action labels

// Splash screen (animated continuous boot hold): 96x96 canonical mark +
// tracked KELV wordmark + continuous progress bar (188x16 outline, 2 px
// border, 184x12 fill interior); no status text. Composition is vertically
// centered: visible mark rows 32..=121, wordmark 142..=165, bar 192..=207
// (equal 32 px top/bottom margins, 20 px mark-to-wordmark gap, 26 px
// wordmark-to-bar gap). The fill ramps linearly over the first 8/9 of the
// hold (2400 ms of 2700 ms) and stays full for the final 300 ms beat.
pub const SPLASH_BG: u32 = BLACK;
pub const SPLASH_FG: u32 = WHITE;
pub const SPLASH_MARK_SIZE: u32 = 96;
pub const SPLASH_MARK_CENTER_Y: u32 = 77;
pub const SPLASH_WORDMARK_Y: u32 = 142;
pub const SPLASH_WORDMARK_TRACKING: u32 = 14;
pub const SPLASH_BAR_W: u32 = RAM_BAR_W; // 188
pub const SPLASH_BAR_H: u32 = 16;
pub const SPLASH_BAR_X: u32 = (PANEL_W - SPLASH_BAR_W) / 2; // 66
pub const SPLASH_BAR_Y: u32 = 192;
pub const SPLASH_BAR_BORDER: u32 = 2;
pub const SPLASH_BAR_FILL_W: u32 = SPLASH_BAR_W - 2 * SPLASH_BAR_BORDER; // 184
pub const SPLASH_BAR_FILL_H: u32 = SPLASH_BAR_H - 2 * SPLASH_BAR_BORDER; // 12
pub const SPLASH_PROGRESS_STEPS: u32 = 8; // preview snapshots 0..=8 (1/8 fill each)
pub const SPLASH_HOLD_MS_DEFAULT: u32 = 2700;

/// Continuous progress-bar fill width in px (0..=SPLASH_BAR_FILL_W) across
/// `hold_ms`: linear ramp over the first 8/9 of the hold, then full for the
/// final beat (2400 ms ramp + 300 ms hold at the default 2700 ms).
pub const fn splash_fill_px(elapsed_ms: u32, hold_ms: u32) -> u32 {
    if hold_ms == 0 {
        return SPLASH_BAR_FILL_W;
    }
    let ramp_ms = hold_ms as u64 * SPLASH_PROGRESS_STEPS as u64
        / (SPLASH_PROGRESS_STEPS as u64 + 1);
    if ramp_ms == 0 {
        return SPLASH_BAR_FILL_W;
    }
    let elapsed = elapsed_ms as u64;
    if elapsed >= ramp_ms {
        SPLASH_BAR_FILL_W
    } else {
        (elapsed * SPLASH_BAR_FILL_W as u64 / ramp_ms) as u32
    }
}

/// Fill width for a preview snapshot step `0..=8`.
pub const fn splash_step_fill_px(step: u32) -> u32 {
    let capped = if step > SPLASH_PROGRESS_STEPS {
        SPLASH_PROGRESS_STEPS
    } else {
        step
    };
    capped * SPLASH_BAR_FILL_W / SPLASH_PROGRESS_STEPS
}

// Edge test values.
pub const EDGE_TEMP_C_EXAMPLE: u32 = 100;
pub const EDGE_LOAD_PCT_EXAMPLE: u32 = 100;
pub const EDGE_RAM_PCT_EXAMPLE: u32 = 98;

// Per-sensor configurable thermal alert thresholds (defaults match kelv).
// RAM does not trigger thermal warning/critical alerts.
pub const CPU_WARN_C_DEFAULT: f32 = 75.0;
pub const CPU_CRITICAL_C_DEFAULT: f32 = 85.0;
pub const GPU_WARN_C_DEFAULT: f32 = 78.0;
pub const GPU_CRITICAL_C_DEFAULT: f32 = 86.0;

pub const WARN_CHECKER_FRAME: u32 = 12; // 3 x 4 px checker blocks
pub const WARN_TAG: u32 = LABEL_FLOOR;

pub const CRITICAL_BANNER_ZONE_H: u32 = 32;
pub const CRITICAL_ZONE_H: u32 = 208;
pub const CRITICAL_CHECKER_FRAME: u32 = 8; // 2 x 4 px checker blocks
pub const CRITICAL_BLINK_HZ: u32 = 1;

// Stale (readings stopped updating): hollow numerals, counting STALE spine,
// TONE_25 white dots on black RAM segments. Centers shift 4 px outward so even
// 3-digit temperatures clear the 16 px spine (x=152..167).
pub const STALE_SPINE_W: u32 = 16;
pub const STALE_LABEL: u32 = LABEL_FLOOR;
pub const STALE_CPU_CENTER_X: u32 = 76;
pub const STALE_GPU_CENTER_X: u32 = 244;
pub const STALE_TEMP_3DIGIT: u32 = 72;
pub const STALE_SLOT_3DIGIT: u32 = 36;

// Partial & full No Signal: calm, plain wording, no checker/blink/dither.
pub const NO_SIGNAL_HALF_TAG_SIZE: u32 = LABEL_FLOOR;
pub const NO_SIGNAL_SUB_SIZE: u32 = LABEL_FLOOR;

// Polished Graph view: 8 + 40 + 256 + 16 = 320; 40 + 168 + 32 = 240.
// Scale: 30 C at baseline (y=204) to 100 C at top (y=48), 156 px span.
pub const GRAPH_MARGIN_X: u32 = 8;
pub const GRAPH_LABEL_ZONE_W: u32 = 40;
pub const GRAPH_PLOT_W: u32 = 256;
pub const GRAPH_RIGHT_PAD: u32 = 16;
pub const GRAPH_PLOT_X: u32 = 48;
pub const GRAPH_PLOT_RIGHT_X: u32 = 304;
pub const GRAPH_LEGEND_ZONE_H: u32 = 40;
pub const GRAPH_PLOT_ZONE_H: u32 = 168;
pub const GRAPH_SCALE_ZONE_H: u32 = 32;
pub const GRAPH_BASELINE_Y: u32 = 204;
pub const GRAPH_PLOT_TOP_Y: u32 = 48;
pub const GRAPH_SCALE_SPAN_PX: u32 = 156;
pub const GRAPH_SCALE_MIN_C: i32 = 30;
pub const GRAPH_SCALE_MAX_C: i32 = 100;
pub const GRAPH_SCALE_MARKS_C: [i32; 3] = [40, 60, 80];
pub const GRAPH_GRIDLINE_W: u32 = 1;
pub const GRAPH_THR_C: i32 = 80;
pub const GRAPH_THR_LINE_W: u32 = 2;
pub const GRAPH_THR_DASH_LEN: u32 = 10;
pub const GRAPH_THR_DASH_GAP: u32 = 6;
pub const GRAPH_BASELINE_W: u32 = 2;
pub const GRAPH_TRACE_W: u32 = 4;
pub const GRAPH_GPU_TRACE_HALO: u32 = 1; // px bg cutout around GPU dashes on crossings
pub const GRAPH_CPU_TRACE_DASHED: bool = false;
pub const GRAPH_GPU_TRACE_DASHED: bool = true;
// Distinct endpoint shapes so coincident CPU/GPU temps remain legible at NOW:
// CPU = solid disc (r=6, 2 px core); GPU = 10x10 framed square (2 px border).
pub const GRAPH_END_DOT_R: u32 = 6;
pub const GRAPH_END_DOT_CORE_R: u32 = 2;
pub const GRAPH_GPU_END_SQUARE: u32 = 10;
pub const GRAPH_GPU_END_BORDER: u32 = 2;
pub const GRAPH_SAMPLE_STEP_X: u32 = 23; // 12 samples (11 intervals = 253 px)
pub const GRAPH_WINDOW_S: u32 = 60;
pub const GRAPH_LABEL: u32 = LABEL_FLOOR;
pub const GRAPH_LEGEND_CHIP_W: u32 = 79;
pub const GRAPH_LEGEND_CHIP_H: u32 = 27;
pub const GRAPH_LEGEND_CHIP_GAP: u32 = 7;
pub const GRAPH_LEGEND_CHIP_Y: u32 = 8;
pub const GRAPH_LEGEND_CPU_CHIP_X: u32 = 8;
pub const GRAPH_LEGEND_GPU_CHIP_X: u32 = 94;
pub const GRAPH_LEGEND_CPU_BG: u32 = WHITE;
pub const GRAPH_LEGEND_CPU_FG: u32 = BLACK;
pub const GRAPH_LEGEND_CPU_OUTLINE: u32 = 2;
pub const GRAPH_LEGEND_GPU_BG: u32 = BLACK;
pub const GRAPH_LEGEND_GPU_FG: u32 = WHITE;

// Calibration swatches: 56 x 24 px interiors (multiples of 4), filling 60 x 28 boxes.
pub const CALIB_SWATCH_OUTER_W: u32 = 60;
pub const CALIB_SWATCH_OUTER_H: u32 = 28;
pub const CALIB_SWATCH_BORDER: u32 = 2;
pub const CALIB_SWATCH_INNER_W: u32 = 56;
pub const CALIB_SWATCH_INNER_H: u32 = 24;

// Kelvin Aperture mark, 24x24 grid, centre (12, 12).
// Canonical geometry for >= 24 px; small cut for < 24 px.
pub const MARK_GRID: f32 = 24.0;
pub const MARK_CENTRE: (f32, f32) = (12.0, 12.0);
pub const MARK_CLEARSPACE: f32 = 3.6; // minimum padding on all sides (in 24-unit grid)
pub const MARK_ARC_RADIUS: f32 = 9.5;
pub const MARK_ARC_STROKE: f32 = 3.6;
pub const MARK_ARC_FROM: (f32, f32) = (21.5, 12.0);
pub const MARK_ARC_TO: (f32, f32) = (12.0, 21.5);
pub const MARK_NEEDLE: [(f32, f32); 4] = [(10.8, 13.2), (13.2, 10.8), (19.4, 18.0), (18.0, 19.4)];
pub const MARK_PIVOT: f32 = 3.4;
pub const MARK_MIN_PX: u32 = 24;

pub const MARK_SMALL_ARC_RADIUS: f32 = 9.2;
pub const MARK_SMALL_ARC_STROKE: f32 = 4.6;
pub const MARK_SMALL_NEEDLE: [(f32, f32); 4] = [(10.2, 13.8), (13.8, 10.2), (19.6, 17.6), (17.6, 19.6)];
pub const MARK_SMALL_PIVOT: f32 = 4.4;

// B Semantic Clean dither: phase-locked 4x4 Bayer matrix.
pub const BAYER_4X4: [[u32; 4]; 4] = [
    [0, 8, 2, 10],
    [12, 4, 14, 6],
    [3, 11, 1, 9],
    [15, 7, 13, 5],
];
pub const DITHER_TILE: u32 = 4;
pub const TONE_12_COUNT: u32 = 2; // 12.5% background field only
pub const TONE_25_COUNT: u32 = 4; // 25% stale/inactive only
pub const TONE_50_COUNT: u32 = 8; // 50% calibration only

pub const fn bayer_on(x: u32, y: u32, count: u32) -> bool {
    BAYER_4X4[(y % DITHER_TILE) as usize][(x % DITHER_TILE) as usize] < count
}

pub const fn bayer_tile_on_count(count: u32) -> u32 {
    let mut on = 0;
    let mut y = 0;
    while y < DITHER_TILE {
        let mut x = 0;
        while x < DITHER_TILE {
            if bayer_on(x, y, count) {
                on += 1;
            }
            x += 1;
        }
        y += 1;
    }
    on
}

// Alarm checker: 4 px blocks, phase-locked to panel origin.
pub const CHECKER_BLOCK: u32 = 4;

pub const fn checker_on(x: u32, y: u32) -> bool {
    ((x / CHECKER_BLOCK) + (y / CHECKER_BLOCK)) % 2 == 0
}

// Compile-time invariants.
const _: () = assert!(HALF_W * 2 == PANEL_W);
const _: () = assert!(SPLIT_ZONE_H + RAM_BAND_H == PANEL_H);
const _: () = assert!(MINIMAL_ZONE_H == PANEL_H);
const _: () = assert!(HALF_PAD_X * 2 + HALF_CONTENT_W == HALF_W);
const _: () = assert!(
    HALF_PAD_TOP + LOAD_ZONE_H + HALF_GAP_H + TEMP_ZONE_H + HALF_PAD_BOTTOM == SPLIT_ZONE_H
);
const _: () = assert!(
    RAM_BAND_PAD_X + RAM_LABEL_W + RAM_GAP_X + RAM_BAR_W + RAM_BAND_PAD_RIGHT == PANEL_W
);
const _: () = assert!(RAM_BAND_PAD_Y * 2 + RAM_CONTENT_H == RAM_BAND_H);
const _: () = assert!(
    RAM_BAR_SEGMENT_W * RAM_BAR_SEGMENTS + RAM_BAR_SEGMENT_GAP * (RAM_BAR_SEGMENTS - 1)
        == RAM_BAR_W
);
const _: () = assert!(RAM_BAR_SEGMENT_STEP == RAM_BAR_SEGMENT_W + RAM_BAR_SEGMENT_GAP);
const _: () = assert!(RAM_BAR_X + RAM_BAR_W + RAM_BAND_PAD_RIGHT == PANEL_W);
const _: () = assert!(RAM_BAR_Y == SPLIT_ZONE_H + RAM_BAND_PAD_Y);
const _: () = assert!(RAM_BAR_Y + RAM_BAR_H + RAM_BAND_PAD_Y == PANEL_H);
const _: () = assert!(RAM_BAND_PAD_X + RAM_LABEL_W == RAM_PCT_COLUMN_X);
const _: () = assert!(ram_filled_segments(64) == 5);
const _: () = assert!(ram_filled_segments(0) == 0 && ram_filled_segments(100) == 8);
const _: () = assert!(ram_filled_segments(EDGE_RAM_PCT_EXAMPLE) == 8);
const _: () = assert!(CRITICAL_BANNER_ZONE_H + CRITICAL_ZONE_H == PANEL_H);
const _: () = assert!(
    GRAPH_MARGIN_X + GRAPH_LABEL_ZONE_W + GRAPH_PLOT_W + GRAPH_RIGHT_PAD == PANEL_W
);
const _: () = assert!(GRAPH_LEGEND_ZONE_H + GRAPH_PLOT_ZONE_H + GRAPH_SCALE_ZONE_H == PANEL_H);
const _: () = assert!(GRAPH_PLOT_X == GRAPH_MARGIN_X + GRAPH_LABEL_ZONE_W);
const _: () = assert!(GRAPH_PLOT_RIGHT_X == GRAPH_PLOT_X + GRAPH_PLOT_W);
const _: () = assert!(GRAPH_PLOT_RIGHT_X + GRAPH_RIGHT_PAD == PANEL_W);
const _: () = assert!(GRAPH_BASELINE_Y - GRAPH_PLOT_TOP_Y == GRAPH_SCALE_SPAN_PX);
const _: () = assert!(11 * GRAPH_SAMPLE_STEP_X <= GRAPH_PLOT_W);

// Splash invariants.
const _: () = assert!(SPLASH_MARK_SIZE >= MARK_MIN_PX && SPLASH_MARK_SIZE % 24 == 0);
const _: () = assert!(SPLASH_BAR_X * 2 + SPLASH_BAR_W == PANEL_W);
const _: () = assert!(SPLASH_BAR_BORDER * 2 < SPLASH_BAR_H);
const _: () = assert!(SPLASH_BAR_FILL_W == 184 && SPLASH_BAR_FILL_H == 12);
const _: () = assert!(SPLASH_BAR_FILL_W % SPLASH_PROGRESS_STEPS == 0);
const _: () = assert!(SPLASH_BAR_Y + SPLASH_BAR_H == PANEL_H - 32);
const _: () = assert!(SPLASH_HOLD_MS_DEFAULT % (SPLASH_PROGRESS_STEPS + 1) == 0);
const _: () = assert!(splash_fill_px(0, SPLASH_HOLD_MS_DEFAULT) == 0);
const _: () = assert!(splash_fill_px(100, SPLASH_HOLD_MS_DEFAULT) == 7);
const _: () = assert!(splash_fill_px(300, SPLASH_HOLD_MS_DEFAULT) == 23);
const _: () = assert!(splash_fill_px(1500, SPLASH_HOLD_MS_DEFAULT) == 115);
const _: () = assert!(splash_fill_px(2400, SPLASH_HOLD_MS_DEFAULT) == 184);
const _: () = assert!(splash_fill_px(2700, SPLASH_HOLD_MS_DEFAULT) == 184);
const _: () = assert!(splash_fill_px(0, 0) == SPLASH_BAR_FILL_W);
const _: () = assert!(splash_step_fill_px(5) == 115 && splash_step_fill_px(8) == 184);

// Type & slot invariants.
const _: () = assert!(LABEL_FLOOR == 16);
const _: () = assert!(TEMP_MINIMAL > TEMP_MAIN_WARNING);
const _: () = assert!(TEMP_MAIN_3DIGIT < TEMP_MAIN_WARNING);
const _: () = assert!(TEMP_CRITICAL_3DIGIT < TEMP_CRITICAL);
const _: () = assert!(TEMP_UNIT_TYPE >= LABEL_FLOOR && ALERT_BANNER >= LABEL_FLOOR);
const _: () = assert!(WARN_TAG >= LABEL_FLOOR && GRAPH_LABEL >= LABEL_FLOOR && STALE_LABEL >= LABEL_FLOOR);
const _: () = assert!(NO_SIGNAL_HALF_TAG_SIZE >= LABEL_FLOOR && NO_SIGNAL_SUB_SIZE >= LABEL_FLOOR);
const _: () = assert!(LOAD_PCT_COLUMN_X + HALF_PAD_X == HALF_W);
const _: () = assert!(TEMP_DIGIT_SLOT * 2 + TEMP_UNIT_GAP + TEMP_UNIT_W <= HALF_CONTENT_W);
const _: () = assert!(TEMP_DIGIT_SLOT_3DIGIT * 3 + TEMP_UNIT_GAP + TEMP_UNIT_W_3DIGIT <= HALF_CONTENT_W);
const _: () = assert!(MINIMAL_DIGIT_SLOT_3DIGIT * 3 + TEMP_UNIT_GAP + TEMP_UNIT_W_3DIGIT <= HALF_CONTENT_W);
const _: () = assert!(
    STALE_CPU_CENTER_X + (STALE_SLOT_3DIGIT * 3 + TEMP_UNIT_GAP + TEMP_UNIT_W) / 2
        < (PANEL_W - STALE_SPINE_W) / 2
);

// Calibration swatch invariants.
const _: () = assert!(CALIB_SWATCH_INNER_W + 2 * CALIB_SWATCH_BORDER == CALIB_SWATCH_OUTER_W);
const _: () = assert!(CALIB_SWATCH_INNER_H + 2 * CALIB_SWATCH_BORDER == CALIB_SWATCH_OUTER_H);
const _: () = assert!(CALIB_SWATCH_INNER_W % DITHER_TILE == 0 && CALIB_SWATCH_INNER_H % DITHER_TILE == 0);

// Threshold & dither invariants.
const _: () = assert!(CPU_WARN_C_DEFAULT < CPU_CRITICAL_C_DEFAULT);
const _: () = assert!(GPU_WARN_C_DEFAULT < GPU_CRITICAL_C_DEFAULT);
const _: () = assert!(bayer_tile_on_count(TONE_12_COUNT) == 2);
const _: () = assert!(bayer_tile_on_count(TONE_25_COUNT) == 4);
const _: () = assert!(bayer_tile_on_count(TONE_50_COUNT) == 8);
const _: () = assert!(PANEL_W % DITHER_TILE == 0 && PANEL_H % DITHER_TILE == 0);
const _: () = assert!(HALF_W % DITHER_TILE == 0 && SPLIT_ZONE_H % DITHER_TILE == 0);
const _: () = assert!(RAM_BAND_H % DITHER_TILE == 0);
const _: () = assert!(WARN_CHECKER_FRAME == 3 * CHECKER_BLOCK);
const _: () = assert!(CRITICAL_CHECKER_FRAME == 2 * CHECKER_BLOCK);
