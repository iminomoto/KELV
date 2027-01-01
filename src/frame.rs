//! 1-bit RGB565 frame buffer and fallback bitmap font.

use crate::protocol::{FRAME_BYTES, HEIGHT, WIDTH};

pub struct Frame {
    bytes: Vec<u8>,
    offset_x: i32,
    offset_y: i32,
}

impl Frame {
    pub fn new() -> Self {
        Self {
            bytes: vec![0; FRAME_BYTES],
            offset_x: 0,
            offset_y: 0,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn clear(&mut self) {
        self.bytes.fill(0);
        self.offset_x = 0;
        self.offset_y = 0;
    }

    pub fn set_offset(&mut self, x: i32, y: i32) {
        self.offset_x = x;
        self.offset_y = y;
    }

    /// Width in pixels of a fallback-font string at `scale` (5×7 glyphs with
    /// one blank column between characters, no trailing blank column).
    pub fn text_width(text: &str, scale: i32) -> i32 {
        let count = text.chars().count() as i32;
        if count == 0 {
            0
        } else {
            count * 6 * scale - scale
        }
    }

    /// Seals the panel edges after a 1 px burn-in shift: the un-shifted edge
    /// row/column that `pixel()` clipping left clear is filled from the
    /// nearest interior pixel, so full-bleed halves (and checker frames)
    /// never show a 1 px seam. With no shift the frame is left untouched.
    /// Interior edge rows are copied first, interior edge columns second, and
    /// each corner is then set explicitly from its diagonal interior pixel so
    /// the two passes never race over corner content.
    pub fn seal_edges(&mut self) {
        if self.offset_x == 0 && self.offset_y == 0 {
            return;
        }
        for x in 1..WIDTH - 1 {
            let top = x * 2;
            let bottom = ((HEIGHT - 1) * WIDTH + x) * 2;
            self.bytes[top] = self.bytes[WIDTH * 2 + x * 2];
            self.bytes[top + 1] = self.bytes[WIDTH * 2 + x * 2 + 1];
            self.bytes[bottom] = self.bytes[((HEIGHT - 2) * WIDTH + x) * 2];
            self.bytes[bottom + 1] = self.bytes[((HEIGHT - 2) * WIDTH + x) * 2 + 1];
        }
        for y in 1..HEIGHT - 1 {
            let left = (y * WIDTH) * 2;
            let right = (y * WIDTH + WIDTH - 1) * 2;
            self.bytes[left] = self.bytes[(y * WIDTH + 1) * 2];
            self.bytes[left + 1] = self.bytes[(y * WIDTH + 1) * 2 + 1];
            self.bytes[right] = self.bytes[(y * WIDTH + WIDTH - 2) * 2];
            self.bytes[right + 1] = self.bytes[(y * WIDTH + WIDTH - 2) * 2 + 1];
        }
        let corners = [
            (0, 0, 1, 1),
            (WIDTH - 1, 0, WIDTH - 2, 1),
            (0, HEIGHT - 1, 1, HEIGHT - 2),
            (WIDTH - 1, HEIGHT - 1, WIDTH - 2, HEIGHT - 2),
        ];
        for (x, y, source_x, source_y) in corners {
            let target = (y * WIDTH + x) * 2;
            let source = (source_y * WIDTH + source_x) * 2;
            self.bytes[target] = self.bytes[source];
            self.bytes[target + 1] = self.bytes[source + 1];
        }
    }

    pub fn pixel(&mut self, x: i32, y: i32, white: bool) {
        let x = x + self.offset_x;
        let y = y + self.offset_y;
        if x < 0 || y < 0 || x >= WIDTH as i32 || y >= HEIGHT as i32 {
            return;
        }
        let index = (y as usize * WIDTH + x as usize) * 2;
        let value = if white { 0xFF } else { 0x00 };
        self.bytes[index] = value;
        self.bytes[index + 1] = value;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, white: bool) {
        for py in y..y + height {
            for px in x..x + width {
                self.pixel(px, py, white);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, width: i32, height: i32, thickness: i32, white: bool) {
        if width <= 0 || height <= 0 || thickness <= 0 {
            return;
        }
        let t = thickness.min(width).min(height);
        self.fill_rect(x, y, width, t, white);
        self.fill_rect(x, y + height - t, width, t, white);
        self.fill_rect(x, y, t, height, white);
        self.fill_rect(x + width - t, y, t, height, white);
    }

    /// Blits a row-major, MSB-first packed 1-bit mask (`ceil(width / 8)` bytes per row).
    pub fn blit_1bpp(&mut self, x0: i32, y0: i32, width: i32, height: i32, packed: &[u8], white: bool) {
        let stride = (width + 7) / 8;
        for y in 0..height {
            for x in 0..width {
                let byte = packed[(y * stride + x / 8) as usize];
                if byte & (0x80 >> (x % 8)) != 0 {
                    self.pixel(x0 + x, y0 + y, white);
                }
            }
        }
    }

    /// Fallback 5×7 bitmap text, used only when GDI+ text is unavailable
    /// (tests and degraded hosts without `gdiplus.dll`).
    pub fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, white: bool) {
        let mut px = x;
        for character in text.chars() {
            let glyph = glyph(character);
            for (row, bits) in glyph.iter().enumerate() {
                for column in 0..5 {
                    if bits & (1 << (4 - column)) != 0 {
                        self.fill_rect(
                            px + column * scale,
                            y + row as i32 * scale,
                            scale,
                            scale,
                            white,
                        );
                    }
                }
            }
            px += 6 * scale;
        }
    }

    /// Fallback centered bitmap text, used only when GDI+ text is unavailable.
    pub fn centered_text(&mut self, cx: i32, y: i32, text: &str, scale: i32, white: bool) {
        let width = Self::text_width(text, scale);
        self.text(cx - width / 2, y, text, scale, white);
    }

    #[cfg(test)]
    pub(crate) fn is_strict_1bit(&self) -> bool {
        self.bytes.len() == FRAME_BYTES
            && self
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .all(|pixel| pixel[0] == pixel[1] && (pixel[0] == 0 || pixel[0] == 0xFF))
    }
}

#[rustfmt::skip]
fn glyph(character: char) -> [u8; 7] {
    match character.to_ascii_uppercase() {
        '0' => [0x0E,0x11,0x13,0x15,0x19,0x11,0x0E],
        '1' => [0x04,0x0C,0x04,0x04,0x04,0x04,0x0E],
        '2' => [0x0E,0x11,0x01,0x02,0x04,0x08,0x1F],
        '3' => [0x1F,0x02,0x04,0x02,0x01,0x11,0x0E],
        '4' => [0x02,0x06,0x0A,0x12,0x1F,0x02,0x02],
        '5' => [0x1F,0x10,0x1E,0x01,0x01,0x11,0x0E],
        '6' => [0x06,0x08,0x10,0x1E,0x11,0x11,0x0E],
        '7' => [0x1F,0x01,0x02,0x04,0x08,0x08,0x08],
        '8' => [0x0E,0x11,0x11,0x0E,0x11,0x11,0x0E],
        '9' => [0x0E,0x11,0x11,0x0F,0x01,0x02,0x0C],
        'A' => [0x0E,0x11,0x11,0x1F,0x11,0x11,0x11],
        'B' => [0x1E,0x11,0x11,0x1E,0x11,0x11,0x1E],
        'C' => [0x0E,0x11,0x10,0x10,0x10,0x11,0x0E],
        'D' => [0x1E,0x11,0x11,0x11,0x11,0x11,0x1E],
        'E' => [0x1F,0x10,0x10,0x1E,0x10,0x10,0x1F],
        'F' => [0x1F,0x10,0x10,0x1E,0x10,0x10,0x10],
        'G' => [0x0E,0x11,0x10,0x17,0x11,0x11,0x0F],
        'H' => [0x11,0x11,0x11,0x1F,0x11,0x11,0x11],
        'I' => [0x0E,0x04,0x04,0x04,0x04,0x04,0x0E],
        'J' => [0x07,0x02,0x02,0x02,0x12,0x12,0x0C],
        'K' => [0x11,0x12,0x14,0x18,0x14,0x12,0x11],
        'L' => [0x10,0x10,0x10,0x10,0x10,0x10,0x1F],
        'M' => [0x11,0x1B,0x15,0x15,0x11,0x11,0x11],
        'N' => [0x11,0x19,0x15,0x13,0x11,0x11,0x11],
        'O' => [0x0E,0x11,0x11,0x11,0x11,0x11,0x0E],
        'P' => [0x1E,0x11,0x11,0x1E,0x10,0x10,0x10],
        'Q' => [0x0E,0x11,0x11,0x11,0x15,0x12,0x0D],
        'R' => [0x1E,0x11,0x11,0x1E,0x14,0x12,0x11],
        'S' => [0x0F,0x10,0x10,0x0E,0x01,0x01,0x1E],
        'T' => [0x1F,0x04,0x04,0x04,0x04,0x04,0x04],
        'U' => [0x11,0x11,0x11,0x11,0x11,0x11,0x0E],
        'V' => [0x11,0x11,0x11,0x11,0x11,0x0A,0x04],
        'W' => [0x11,0x11,0x11,0x15,0x15,0x1B,0x11],
        'X' => [0x11,0x11,0x0A,0x04,0x0A,0x11,0x11],
        'Y' => [0x11,0x11,0x0A,0x04,0x04,0x04,0x04],
        'Z' => [0x1F,0x01,0x02,0x04,0x08,0x10,0x1F],
        '%' => [0x19,0x19,0x02,0x04,0x08,0x13,0x13],
        '\u{b0}' => [0x0E,0x0A,0x0E,0x00,0x00,0x00,0x00],
        '/' => [0x01,0x01,0x02,0x04,0x08,0x10,0x10],
        '.' => [0x00,0x00,0x00,0x00,0x00,0x0C,0x0C],
        '-' => [0x00,0x00,0x00,0x1F,0x00,0x00,0x00],
        '+' => [0x00,0x04,0x04,0x1F,0x04,0x04,0x00],
        ':' => [0x00,0x0C,0x0C,0x00,0x0C,0x0C,0x00],
        ' ' => [0; 7],
        _ => [0x0E,0x11,0x01,0x02,0x04,0x00,0x04],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_pattern(frame: &mut Frame) {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let index = (y * WIDTH + x) * 2;
                let value = ((x * 3 + y * 5) & 0xFE) as u8;
                frame.bytes[index] = value;
                frame.bytes[index + 1] = value;
            }
        }
    }

    fn value(frame: &Frame, x: usize, y: usize) -> u8 {
        frame.bytes[(y * WIDTH + x) * 2]
    }

    #[test]
    fn seal_edges_does_nothing_without_shift() {
        let mut frame = Frame::new();
        set_pattern(&mut frame);
        let before = frame.bytes().to_vec();
        frame.set_offset(0, 0);
        frame.seal_edges();
        assert_eq!(frame.bytes(), before.as_slice());
        // Specifically the bottom rows (including HEIGHT - 2) stay intact.
        for x in 0..WIDTH {
            assert_eq!(
                value(&frame, x, HEIGHT - 2),
                before[((HEIGHT - 2) * WIDTH + x) * 2]
            );
            assert_eq!(
                value(&frame, x, HEIGHT - 1),
                before[((HEIGHT - 1) * WIDTH + x) * 2]
            );
        }
    }

    #[test]
    fn seal_edges_copies_nearest_interior_rows_and_columns() {
        let mut frame = Frame::new();
        set_pattern(&mut frame);
        let original = frame.bytes().to_vec();
        frame.set_offset(1, 1);
        frame.seal_edges();

        for x in 1..WIDTH - 1 {
            // Top edge comes from row 1; bottom edge from row HEIGHT - 2.
            assert_eq!(value(&frame, x, 0), original[(WIDTH + x) * 2]);
            assert_eq!(
                value(&frame, x, HEIGHT - 1),
                original[((HEIGHT - 2) * WIDTH + x) * 2]
            );
        }
        for y in 1..HEIGHT - 1 {
            // Left edge comes from column 1; right edge from column WIDTH - 2.
            assert_eq!(value(&frame, 0, y), original[(y * WIDTH + 1) * 2]);
            assert_eq!(
                value(&frame, WIDTH - 1, y),
                original[(y * WIDTH + WIDTH - 2) * 2]
            );
        }
        // Corners deterministically take the diagonal interior pixel.
        let corners = [
            (0, 0, 1, 1),
            (WIDTH - 1, 0, WIDTH - 2, 1),
            (0, HEIGHT - 1, 1, HEIGHT - 2),
            (WIDTH - 1, HEIGHT - 1, WIDTH - 2, HEIGHT - 2),
        ];
        for (x, y, source_x, source_y) in corners {
            assert_eq!(
                value(&frame, x, y),
                original[(source_y * WIDTH + source_x) * 2],
                "corner ({x}, {y}) should come from diagonal ({source_x}, {source_y})"
            );
        }
        // Both RGB565 bytes are copied for the edges.
        for x in 1..WIDTH - 1 {
            let top = x * 2;
            assert_eq!(
                &frame.bytes()[top..top + 2],
                &original[WIDTH * 2 + x * 2..WIDTH * 2 + x * 2 + 2]
            );
        }
        // Interior pixels are untouched.
        for y in 1..HEIGHT - 1 {
            for x in 1..WIDTH - 1 {
                assert_eq!(
                    value(&frame, x, y),
                    original[(y * WIDTH + x) * 2],
                    "interior ({x}, {y}) modified"
                );
            }
        }
    }

    #[test]
    fn seal_edges_uses_row_above_bottom_not_third_from_bottom() {
        let mut frame = Frame::new();
        // Row HEIGHT - 3 is patterned differently from row HEIGHT - 2 so a
        // wrong source row would be caught immediately.
        for x in 0..WIDTH {
            let index = ((HEIGHT - 3) * WIDTH + x) * 2;
            frame.bytes[index] = 0x11;
            frame.bytes[index + 1] = 0x11;
            let index = ((HEIGHT - 2) * WIDTH + x) * 2;
            frame.bytes[index] = 0xEE;
            frame.bytes[index + 1] = 0xEE;
        }
        frame.set_offset(0, 1);
        frame.seal_edges();
        for x in 1..WIDTH - 1 {
            assert_eq!(value(&frame, x, HEIGHT - 1), 0xEE);
        }
    }
}
