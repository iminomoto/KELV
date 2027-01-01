//! GDI+ text rasterization into cached 1-bit bitmaps.
//!
//! The dashboard type is Bahnschrift Bold, matching the C# GDI+ renderer. GDI+ is
//! loaded dynamically (no import library / dlltool needed) and is only called
//! when a text string or its layout origin changes — never per frame. Each
//! string is drawn at its final panel position into a scratch 24bpp bitmap,
//! thresholded exactly like the C# panel conversion, and stored as a 1-bit
//! mask that the direct-to-RGB565 renderer blits.

use crate::frame::Frame;
use crate::protocol::{HEIGHT, WIDTH};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Status = i32;
type GpBitmap = c_void;
type GpBrush = c_void;
type GpFont = c_void;
type GpFontFamily = c_void;
type GpGraphics = c_void;
type GpStringFormat = c_void;

const PIXEL_FORMAT_24BPP_RGB: u32 = 0x0002_1808;
const IMAGE_LOCK_MODE_READ: u32 = 1;
const SMOOTHING_MODE_ANTIALIAS: i32 = 4;
const TEXT_RENDERING_HINT_ANTIALIAS: i32 = 4;
const PIXEL_OFFSET_MODE_HALF: i32 = 4;
const FONT_STYLE_BOLD: i32 = 1;
const UNIT_PIXEL: i32 = 2;
const STRING_FORMAT_FLAGS_NO_CLIP: i32 = 0x4000;
const STRING_ALIGNMENT_NEAR: i32 = 0;
const STRING_TRIMMING_NONE: i32 = 0;

#[repr(C)]
struct StartupInput {
    version: u32,
    callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RectF {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[repr(C)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[repr(C)]
struct BitmapData {
    width: u32,
    height: u32,
    stride: i32,
    format: u32,
    scan0: *mut u8,
    reserved: usize,
}

type FnStartup =
    unsafe extern "system" fn(*mut usize, *const StartupInput, *mut c_void) -> Status;
type FnCreateBitmap = unsafe extern "system" fn(
    i32,
    i32,
    i32,
    u32,
    *mut u8,
    *mut *mut GpBitmap,
) -> Status;
type FnDisposeImage = unsafe extern "system" fn(*mut GpBitmap) -> Status;
type FnGetGraphics = unsafe extern "system" fn(*mut GpBitmap, *mut *mut GpGraphics) -> Status;
type FnDeleteGraphics = unsafe extern "system" fn(*mut GpGraphics) -> Status;
type FnGraphicsClear = unsafe extern "system" fn(*mut GpGraphics, u32) -> Status;
type FnSetMode = unsafe extern "system" fn(*mut GpGraphics, i32) -> Status;
type FnCreateFontFamily =
    unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut GpFontFamily) -> Status;
type FnDeleteFontFamily = unsafe extern "system" fn(*mut GpFontFamily) -> Status;
type FnCreateFont =
    unsafe extern "system" fn(*mut GpFontFamily, f32, i32, i32, *mut *mut GpFont) -> Status;
type FnDeleteFont = unsafe extern "system" fn(*mut GpFont) -> Status;
type FnGetGenericTypographic =
    unsafe extern "system" fn(*mut *mut GpStringFormat) -> Status;
type FnCloneStringFormat =
    unsafe extern "system" fn(*mut GpStringFormat, *mut *mut GpStringFormat) -> Status;
type FnDeleteStringFormat = unsafe extern "system" fn(*mut GpStringFormat) -> Status;
type FnSetStringFormatInt = unsafe extern "system" fn(*mut GpStringFormat, i32) -> Status;
type FnCreateSolidFill = unsafe extern "system" fn(u32, *mut *mut GpBrush) -> Status;
type FnDeleteBrush = unsafe extern "system" fn(*mut GpBrush) -> Status;
type FnMeasureString = unsafe extern "system" fn(
    *mut GpGraphics,
    *const u16,
    i32,
    *mut GpFont,
    *const RectF,
    *mut GpStringFormat,
    *mut RectF,
    *mut i32,
    *mut i32,
) -> Status;
type FnDrawString = unsafe extern "system" fn(
    *mut GpGraphics,
    *const u16,
    i32,
    *mut GpFont,
    *const RectF,
    *mut GpStringFormat,
    *mut GpBrush,
) -> Status;
type FnBitmapLockBits =
    unsafe extern "system" fn(*mut GpBitmap, *const Rect, u32, u32, *mut BitmapData) -> Status;
type FnBitmapUnlockBits = unsafe extern "system" fn(*mut GpBitmap, *mut BitmapData) -> Status;

struct Api {
    startup: FnStartup,
    create_bitmap_from_scan0: FnCreateBitmap,
    dispose_image: FnDisposeImage,
    get_image_graphics_context: FnGetGraphics,
    delete_graphics: FnDeleteGraphics,
    graphics_clear: FnGraphicsClear,
    set_smoothing_mode: FnSetMode,
    set_text_rendering_hint: FnSetMode,
    set_pixel_offset_mode: FnSetMode,
    create_font_family_from_name: FnCreateFontFamily,
    delete_font_family: FnDeleteFontFamily,
    create_font: FnCreateFont,
    delete_font: FnDeleteFont,
    string_format_get_generic_typographic: FnGetGenericTypographic,
    clone_string_format: FnCloneStringFormat,
    delete_string_format: FnDeleteStringFormat,
    set_string_format_flags: FnSetStringFormatInt,
    set_string_format_align: FnSetStringFormatInt,
    set_string_format_line_align: FnSetStringFormatInt,
    set_string_format_trimming: FnSetStringFormatInt,
    create_solid_fill: FnCreateSolidFill,
    delete_brush: FnDeleteBrush,
    measure_string: FnMeasureString,
    draw_string: FnDrawString,
    bitmap_lock_bits: FnBitmapLockBits,
    bitmap_unlock_bits: FnBitmapUnlockBits,
}

fn load_api() -> Option<Api> {
    let name: Vec<u16> = "gdiplus.dll\0".encode_utf16().collect();
    let module = unsafe { LoadLibraryW(name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    macro_rules! load {
        ($name:literal, $ty:ty) => {{
            let proc = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) };
            match proc {
                Some(function) => unsafe {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(function)
                },
                None => return None,
            }
        }};
    }
    Some(Api {
        startup: load!("GdiplusStartup", FnStartup),
        create_bitmap_from_scan0: load!("GdipCreateBitmapFromScan0", FnCreateBitmap),
        dispose_image: load!("GdipDisposeImage", FnDisposeImage),
        get_image_graphics_context: load!("GdipGetImageGraphicsContext", FnGetGraphics),
        delete_graphics: load!("GdipDeleteGraphics", FnDeleteGraphics),
        graphics_clear: load!("GdipGraphicsClear", FnGraphicsClear),
        set_smoothing_mode: load!("GdipSetSmoothingMode", FnSetMode),
        set_text_rendering_hint: load!("GdipSetTextRenderingHint", FnSetMode),
        set_pixel_offset_mode: load!("GdipSetPixelOffsetMode", FnSetMode),
        create_font_family_from_name: load!("GdipCreateFontFamilyFromName", FnCreateFontFamily),
        delete_font_family: load!("GdipDeleteFontFamily", FnDeleteFontFamily),
        create_font: load!("GdipCreateFont", FnCreateFont),
        delete_font: load!("GdipDeleteFont", FnDeleteFont),
        string_format_get_generic_typographic: load!(
            "GdipStringFormatGetGenericTypographic",
            FnGetGenericTypographic
        ),
        clone_string_format: load!("GdipCloneStringFormat", FnCloneStringFormat),
        delete_string_format: load!("GdipDeleteStringFormat", FnDeleteStringFormat),
        set_string_format_flags: load!("GdipSetStringFormatFlags", FnSetStringFormatInt),
        set_string_format_align: load!("GdipSetStringFormatAlign", FnSetStringFormatInt),
        set_string_format_line_align: load!("GdipSetStringFormatLineAlign", FnSetStringFormatInt),
        set_string_format_trimming: load!("GdipSetStringFormatTrimming", FnSetStringFormatInt),
        create_solid_fill: load!("GdipCreateSolidFill", FnCreateSolidFill),
        delete_brush: load!("GdipDeleteBrush", FnDeleteBrush),
        measure_string: load!("GdipMeasureString", FnMeasureString),
        draw_string: load!("GdipDrawString", FnDrawString),
        bitmap_lock_bits: load!("GdipBitmapLockBits", FnBitmapLockBits),
        bitmap_unlock_bits: load!("GdipBitmapUnlockBits", FnBitmapUnlockBits),
    })
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let api = load_api()?;
        let input = StartupInput {
            version: 1,
            callback: null_mut(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut token = 0usize;
        let status = unsafe { (api.startup)(&mut token, &input, null_mut()) };
        if status != 0 || token == 0 {
            return None;
        }
        Some(api)
    })
    .as_ref()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontKind {
    // Metrics-only faces used by the GDI+ metric tests.
    #[cfg(test)]
    Label = 0,
    #[cfg(test)]
    Value = 1,
    #[cfg(test)]
    Unit = 2,
    #[cfg(test)]
    RamValue = 3,
    #[cfg(test)]
    Used = 4,
    Header = 5,
    Temp92 = 6,
    Temp86 = 7,
    Temp80 = 8,
    Temp72 = 9,
    Unit92 = 10,
    Unit86 = 11,
    Unit80 = 12,
    Unit72 = 13,
    RamLabel = 14,
    RamPct = 15,
    Tag = 16,
    Banner = 17,
    Stale = 18,
}

const FONT_COUNT: usize = 19;
const FONT_SIZES: [f32; FONT_COUNT] = [
    12.0, 38.0, 13.0, 44.0, 13.0, 22.0, 92.0, 86.0, 80.0, 72.0, 31.0, 29.0, 27.0,
    24.0, 22.0, 22.0, 16.0, 17.0, 16.0,
];

pub struct CachedText {
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    bits: Vec<u8>,
}

impl CachedText {
    fn empty() -> Self {
        Self {
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            bits: Vec::new(),
        }
    }

    /// Test-only: counts ink pixels in the cached mask.
    #[cfg(test)]
    pub fn ink_pixels(&self) -> usize {
        self.bits.iter().filter(|&&bit| bit != 0).count()
    }

    /// Test-only: returns the cached ink bounds `(left, top, width, height)`.
    #[cfg(test)]
    pub fn ink_bounds(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.w, self.h)
    }

    /// Blits the cached ink at its absolute panel position.
    pub fn blit(&self, frame: &mut Frame, ink: bool) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        for row in 0..self.h {
            let base = (row * self.w) as usize;
            for col in 0..self.w {
                if self.bits[base + col as usize] != 0 {
                    frame.pixel(self.left + col, self.top + row, ink);
                }
            }
        }
    }

    /// Blits only the outline of the cached ink (stale hollow numerals):
    /// interior pixels whose four neighbours are all ink are skipped.
    pub fn blit_hollow(&self, frame: &mut Frame, ink: bool) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        let is_ink = |x: i32, y: i32| -> bool {
            x >= 0 && y >= 0 && x < self.w && y < self.h
                && self.bits[(y * self.w + x) as usize] != 0
        };
        for row in 0..self.h {
            for col in 0..self.w {
                if !is_ink(col, row) {
                    continue;
                }
                if is_ink(col - 1, row)
                    && is_ink(col + 1, row)
                    && is_ink(col, row - 1)
                    && is_ink(col, row + 1)
                {
                    continue;
                }
                frame.pixel(self.left + col, self.top + row, ink);
            }
        }
    }

    /// Blits the cached ink rotated -90 degrees about (pivot_x, pivot_y),
    /// so the text reads bottom-to-top (the stale spine).
    pub fn blit_rotated(&self, frame: &mut Frame, pivot_x: i32, pivot_y: i32, ink: bool) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        for row in 0..self.h {
            for col in 0..self.w {
                if self.bits[(row * self.w + col) as usize] != 0 {
                    let x = pivot_x + row - self.h / 2;
                    let y = pivot_y - col + self.w / 2;
                    frame.pixel(x, y, ink);
                }
            }
        }
    }
}

pub struct TextEngine {
    api: &'static Api,
    family: *mut GpFontFamily,
    fonts: [*mut GpFont; FONT_COUNT],
    format: *mut GpStringFormat,
    brush: *mut GpBrush,
    bitmap: *mut GpBitmap,
    graphics: *mut GpGraphics,
}

impl TextEngine {
    pub fn new() -> Option<Self> {
        let api = api()?;
        // Prefer Bahnschrift (the design font); fall back to the
        // always-present Segoe UI on machines without it installed.
        let mut family: *mut GpFontFamily = null_mut();
        for name in ["Bahnschrift", "Segoe UI"] {
            let family_name: Vec<u16> = format!("{name}\0").encode_utf16().collect();
            let status = unsafe {
                (api.create_font_family_from_name)(family_name.as_ptr(), null_mut(), &mut family)
            };
            if status == 0 && !family.is_null() {
                break;
            }
            family = null_mut();
        }
        if family.is_null() {
            return None;
        }

        let mut fonts: [*mut GpFont; FONT_COUNT] = [null_mut(); FONT_COUNT];
        for (index, size) in FONT_SIZES.iter().enumerate() {
            let mut font: *mut GpFont = null_mut();
            let status = unsafe {
                (api.create_font)(family, *size, FONT_STYLE_BOLD, UNIT_PIXEL, &mut font)
            };
            if status != 0 || font.is_null() {
                for created in fonts {
                    if !created.is_null() {
                        unsafe { (api.delete_font)(created) };
                    }
                }
                unsafe { (api.delete_font_family)(family) };
                return None;
            }
            fonts[index] = font;
        }

        // C# clones StringFormat.GenericTypographic, then overrides Alignment,
        // LineAlignment, Trimming and FormatFlags. Creating a fresh format with
        // only NoClip is NOT equivalent: the generic format carries internal
        // typographic state that changes both measurement and glyph placement.
        let mut generic: *mut GpStringFormat = null_mut();
        let status = unsafe { (api.string_format_get_generic_typographic)(&mut generic) };
        if status != 0 || generic.is_null() {
            for font in fonts {
                unsafe { (api.delete_font)(font) };
            }
            unsafe { (api.delete_font_family)(family) };
            return None;
        }
        let mut format: *mut GpStringFormat = null_mut();
        let status = unsafe { (api.clone_string_format)(generic, &mut format) };
        if status != 0 || format.is_null() {
            for font in fonts {
                unsafe { (api.delete_font)(font) };
            }
            unsafe { (api.delete_font_family)(family) };
            return None;
        }
        unsafe {
            (api.set_string_format_align)(format, STRING_ALIGNMENT_NEAR);
            (api.set_string_format_line_align)(format, STRING_ALIGNMENT_NEAR);
            (api.set_string_format_trimming)(format, STRING_TRIMMING_NONE);
            (api.set_string_format_flags)(format, STRING_FORMAT_FLAGS_NO_CLIP);
        }

        let mut brush: *mut GpBrush = null_mut();
        let status = unsafe { (api.create_solid_fill)(0xFFFF_FFFF, &mut brush) };
        if status != 0 || brush.is_null() {
            unsafe {
                (api.delete_string_format)(format);
                for font in fonts {
                    (api.delete_font)(font);
                }
                (api.delete_font_family)(family);
            }
            return None;
        }

        let mut bitmap: *mut GpBitmap = null_mut();
        let status = unsafe {
            (api.create_bitmap_from_scan0)(
                WIDTH as i32,
                HEIGHT as i32,
                0,
                PIXEL_FORMAT_24BPP_RGB,
                null_mut(),
                &mut bitmap,
            )
        };
        if status != 0 || bitmap.is_null() {
            unsafe {
                (api.delete_brush)(brush);
                (api.delete_string_format)(format);
                for font in fonts {
                    (api.delete_font)(font);
                }
                (api.delete_font_family)(family);
            }
            return None;
        }

        let mut graphics: *mut GpGraphics = null_mut();
        let status = unsafe { (api.get_image_graphics_context)(bitmap, &mut graphics) };
        if status != 0 || graphics.is_null() {
            unsafe {
                (api.dispose_image)(bitmap);
                (api.delete_brush)(brush);
                (api.delete_string_format)(format);
                for font in fonts {
                    (api.delete_font)(font);
                }
                (api.delete_font_family)(family);
            }
            return None;
        }
        unsafe {
            (api.set_smoothing_mode)(graphics, SMOOTHING_MODE_ANTIALIAS);
            (api.set_text_rendering_hint)(graphics, TEXT_RENDERING_HINT_ANTIALIAS);
            (api.set_pixel_offset_mode)(graphics, PIXEL_OFFSET_MODE_HALF);
        }

        Some(Self {
            api,
            family,
            fonts,
            format,
            brush,
            bitmap,
            graphics,
        })
    }

    fn measure_wide(&self, font: FontKind, wide: &[u16]) -> f32 {
        let layout = RectF {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        let mut bounds = RectF {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        let status = unsafe {
            (self.api.measure_string)(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                self.fonts[font as usize],
                &layout,
                self.format,
                &mut bounds,
                null_mut(),
                null_mut(),
            )
        };
        if status == 0 {
            bounds.width
        } else {
            0.0
        }
    }

    /// Measures a string with GDI+ using the same format as the C# renderer.
    pub fn measure(&self, font: FontKind, text: &str) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return 0.0;
        }
        self.measure_wide(font, &wide)
    }

    /// Test-only: measures the tracked-label width (sum of glyph advances +
    /// tracking, minus the trailing tracking after the last glyph; matches
    /// `CreateLabel`). Runtime tracking is applied character-by-character.
    #[cfg(test)]
    pub fn measure_tracked(&self, text: &str, tracking: f32) -> f32 {
        let mut total = 0.0f32;
        let mut glyph: Vec<u16> = Vec::with_capacity(2);
        for character in text.chars() {
            glyph.clear();
            glyph.extend(character.to_string().encode_utf16());
            total += self.measure_wide(FontKind::Label, &glyph) + tracking;
        }
        if total > 0.0 {
            total -= tracking;
        }
        total
    }

    /// Renders a single string at its final fractional panel position and
    /// returns the thresholded ink mask with absolute coordinates.
    pub fn render_at(&mut self, font: FontKind, text: &str, x: f32, y: f32) -> CachedText {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return CachedText::empty();
        }
        unsafe {
            (self.api.graphics_clear)(self.graphics, 0xFF00_0000);
        }
        let layout = RectF {
            x,
            y,
            width: 0.0,
            height: 0.0,
        };
        unsafe {
            (self.api.draw_string)(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                self.fonts[font as usize],
                &layout,
                self.format,
                self.brush,
            );
        }
        self.capture()
    }

    /// Test-only: renders a tracked label glyph-by-glyph starting at (x, y),
    /// matching the C# `DrawCenteredLabel` / `DrawLeftLabel` loop.
    #[cfg(test)]
    pub fn render_tracked_at(
        &mut self,
        text: &str,
        tracking: f32,
        x: f32,
        y: f32,
    ) -> CachedText {
        unsafe {
            (self.api.graphics_clear)(self.graphics, 0xFF00_0000);
        }
        let mut cursor = x;
        let mut glyph: Vec<u16> = Vec::with_capacity(2);
        for character in text.chars() {
            glyph.clear();
            glyph.extend(character.to_string().encode_utf16());
            if glyph.is_empty() {
                continue;
            }
            let advance = self.measure_wide(FontKind::Label, &glyph);
            let layout = RectF {
                x: cursor,
                y,
                width: 0.0,
                height: 0.0,
            };
            unsafe {
                (self.api.draw_string)(
                    self.graphics,
                    glyph.as_ptr(),
                    glyph.len() as i32,
                    self.fonts[FontKind::Label as usize],
                    &layout,
                    self.format,
                    self.brush,
                );
            }
            cursor += advance + tracking;
        }
        self.capture()
    }

    fn capture(&self) -> CachedText {
        let lock_rect = Rect {
            x: 0,
            y: 0,
            width: WIDTH as i32,
            height: HEIGHT as i32,
        };
        let mut data: BitmapData = unsafe { std::mem::zeroed() };
        let status = unsafe {
            (self.api.bitmap_lock_bits)(
                self.bitmap,
                &lock_rect,
                IMAGE_LOCK_MODE_READ,
                PIXEL_FORMAT_24BPP_RGB,
                &mut data,
            )
        };
        if status != 0 || data.scan0.is_null() {
            return CachedText::empty();
        }

        let height = HEIGHT as i32;
        let width_px = WIDTH as i32;
        let stride = data.stride as isize;
        let row_ptr = |y: i32| -> *const u8 {
            unsafe {
                if stride >= 0 {
                    data.scan0.offset(y as isize * stride)
                } else {
                    data.scan0.offset((height - 1 - y) as isize * -stride)
                }
            }
        };
        let is_ink = |x: i32, y: i32| -> bool {
            let row = row_ptr(y);
            let pixel = unsafe { row.add(x as usize * 3) };
            let sum = unsafe { *pixel as u32 + *pixel.add(1) as u32 + *pixel.add(2) as u32 };
            sum >= 3 * 128
        };

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = -1;
        let mut max_y = -1;
        for y in 0..height {
            for x in 0..width_px {
                if is_ink(x, y) {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }

        let mut cached = CachedText::empty();
        if max_x >= min_x && max_y >= min_y {
            let w = max_x - min_x + 1;
            let h = max_y - min_y + 1;
            let mut bits = vec![0u8; (w * h) as usize];
            for y in 0..h {
                for x in 0..w {
                    if is_ink(min_x + x, min_y + y) {
                        bits[(y * w + x) as usize] = 1;
                    }
                }
            }
            cached = CachedText {
                left: min_x,
                top: min_y,
                w,
                h,
                bits,
            };
        }

        unsafe {
            (self.api.bitmap_unlock_bits)(self.bitmap, &mut data);
        }
        cached
    }
}

impl Drop for TextEngine {
    fn drop(&mut self) {
        unsafe {
            if !self.graphics.is_null() {
                (self.api.delete_graphics)(self.graphics);
            }
            if !self.bitmap.is_null() {
                (self.api.dispose_image)(self.bitmap);
            }
            if !self.brush.is_null() {
                (self.api.delete_brush)(self.brush);
            }
            if !self.format.is_null() {
                (self.api.delete_string_format)(self.format);
            }
            for font in self.fonts {
                if !font.is_null() {
                    (self.api.delete_font)(font);
                }
            }
            if !self.family.is_null() {
                (self.api.delete_font_family)(self.family);
            }
        }
    }
}

/// One dynamically updated string slot. It re-rasterizes only when the font,
/// text, or fractional layout origin changes.
pub struct TextSlot {
    font: Option<FontKind>,
    text: String,
    width: f32,
    cached_font: Option<FontKind>,
    cached_text: String,
    origin_x: f32,
    origin_y: f32,
    cache: Option<CachedText>,
}

impl TextSlot {
    pub fn new() -> Self {
        Self {
            font: None,
            text: String::new(),
            width: 0.0,
            cached_font: None,
            cached_text: String::new(),
            origin_x: 0.0,
            origin_y: 0.0,
            cache: None,
        }
    }

    /// Returns the cached GDI+ width, measuring only when font/text change.
    pub fn width(&mut self, engine: &TextEngine, font: FontKind, text: &str) -> f32 {
        if self.font != Some(font) || self.text != text {
            self.font = Some(font);
            self.text.clear();
            self.text.push_str(text);
            self.width = engine.measure(font, text);
        }
        self.width
    }

    pub fn set(
        &mut self,
        engine: &mut TextEngine,
        font: FontKind,
        text: &str,
        x: f32,
        y: f32,
    ) {
        if self.cache.is_some()
            && self.cached_font == Some(font)
            && self.cached_text == text
            && self.origin_x.to_bits() == x.to_bits()
            && self.origin_y.to_bits() == y.to_bits()
        {
            return;
        }
        self.font = Some(font);
        self.text.clear();
        self.text.push_str(text);
        self.width = engine.measure(font, text);
        self.cached_font = Some(font);
        self.cached_text.clear();
        self.cached_text.push_str(text);
        self.origin_x = x;
        self.origin_y = y;
        self.cache = Some(engine.render_at(font, text, x, y));
    }

    pub fn cache(&self) -> Option<&CachedText> {
        self.cache.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdiplus_engine_renders_ink() {
        let mut engine = TextEngine::new().expect("GDI+ text engine should initialize");
        let text = engine.render_at(FontKind::Value, "53", 10.0, 10.0);
        assert!(engine.measure(FontKind::Value, "53") > 0.0);
        assert!(text.ink_pixels() > 0);
        let label = engine.render_tracked_at("CPU", 1.2, 10.0, 10.0);
        assert!(engine.measure_tracked("CPU", 1.2) > 0.0);
        assert!(label.ink_pixels() > 0);
    }

    #[test]
    fn temp92_renders_ink() {
        let mut engine = TextEngine::new().expect("GDI+ text engine should initialize");
        let text = engine.render_at(FontKind::Temp92, "40", 12.0, 84.0);
        assert!(text.ink_pixels() > 0, "Temp92 drew no ink");
        assert!(engine.measure(FontKind::Temp92, "40") > 0.0);
    }

    #[test]
    fn gdiplus_metrics_match_csharp_reference() {
        let engine = TextEngine::new().expect("GDI+ text engine should initialize");
        let close = |actual: f32, expected: f32| {
            assert!(
                (actual - expected).abs() < 0.05,
                "expected {expected}, got {actual}"
            );
        };
        close(engine.measure(FontKind::Label, "C"), 7.424);
        close(engine.measure(FontKind::Value, "53"), 40.783);
        close(engine.measure(FontKind::RamValue, "38"), 48.018);
        close(engine.measure(FontKind::Unit, "°C"), 12.778);
        close(engine.measure(FontKind::Used, "12.4 / 32 GB"), 67.158);
        close(engine.measure_tracked("CPU", 1.2), 25.158);
    }

    #[test]
    fn glyph_origin_matches_csharp_reference() {
        let mut engine = TextEngine::new().expect("GDI+ text engine should initialize");
        let text = engine.render_at(FontKind::Label, "C", 0.0, 0.0);
        assert_eq!(text.ink_bounds(), (0, 1, 6, 8));
        assert_eq!(text.ink_pixels(), 24);
    }

    #[test]
    fn text_slot_rerenders_when_measured_text_changes_at_same_origin() {
        let mut engine = TextEngine::new().expect("GDI+ text engine should initialize");
        let mut slot = TextSlot::new();
        let _ = slot.width(&engine, FontKind::Value, "40");
        slot.set(&mut engine, FontKind::Value, "40", 10.0, 10.0);
        let first = slot.cache().expect("first cached text");
        let first_bits = first.bits.clone();

        // Callers measure first to center the string, then set it. If the new
        // string has the same layout origin, the cached glyphs must still
        // change (previously `set` compared against the measurement text that
        // `width()` had just overwritten).
        let _ = slot.width(&engine, FontKind::Value, "41");
        slot.set(&mut engine, FontKind::Value, "41", 10.0, 10.0);
        let second = slot.cache().expect("second cached text");
        let fresh = engine.render_at(FontKind::Value, "41", 10.0, 10.0);
        assert_eq!(second.ink_bounds(), fresh.ink_bounds());
        assert_eq!(second.bits, fresh.bits);
        assert_ne!(first_bits, second.bits);
    }
}
