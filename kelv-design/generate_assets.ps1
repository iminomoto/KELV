$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$IconsDir = Join-Path $Root 'icons'
$FramesDir = Join-Path $Root 'frames'
New-Item -ItemType Directory -Force -Path $IconsDir | Out-Null
New-Item -ItemType Directory -Force -Path $FramesDir | Out-Null

Add-Type -AssemblyName PresentationCore, WindowsBase, System.Drawing

$csharp = @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Globalization;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;

public static class KelvGenerator {
    const int W = 320;
    const int H = 240;

    static readonly int[,] BAYER = new int[4, 4] {
        {  0,  8,  2, 10 },
        { 12,  4, 14,  6 },
        {  3, 11,  1,  9 },
        { 15,  7, 13,  5 }
    };

    const int TONE_12 = 2;
    const int TONE_25 = 4;
    const int TONE_50 = 8;

    static readonly System.Windows.Media.FontFamily BAHN = new System.Windows.Media.FontFamily("Bahnschrift");
    static readonly Typeface TF_COND = new Typeface(BAHN, FontStyles.Normal, FontWeights.Bold, FontStretches.Condensed);
    static readonly Typeface TF_SEMI = new Typeface(BAHN, FontStyles.Normal, FontWeights.Bold, FontStretches.SemiCondensed);
    static readonly Typeface TF_REG = new Typeface(BAHN, FontStyles.Normal, FontWeights.Bold, FontStretches.Normal);

    // -------------------------------------------------------------------------
    // Geometry / Mark Evaluation (24x24 canonical and small cut)
    // -------------------------------------------------------------------------

    static bool PointInPoly(double px, double py, double[] vx, double[] vy) {
        bool inside = false;
        int n = vx.Length;
        for (int i = 0, j = n - 1; i < n; j = i++) {
            if (((vy[i] > py) != (vy[j] > py)) &&
                (px < (vx[j] - vx[i]) * (py - vy[i]) / (vy[j] - vy[i]) + vx[i])) {
                inside = !inside;
            }
        }
        return inside;
    }

    static bool HitMark(double x24, double y24, bool smallCut) {
        double dx = x24 - 12.0;
        double dy = y24 - 12.0;
        double r = Math.Sqrt(dx * dx + dy * dy);
        bool inOpen = (dx > 0.0 && dy > 0.0);

        if (smallCut) {
            if (!inOpen && r >= 6.9 && r <= 11.5) return true;
            if (x24 >= 9.8 && x24 <= 14.2 && y24 >= 9.8 && y24 <= 14.2) return true;
            double[] nx = { 10.2, 13.8, 19.6, 17.6 };
            double[] ny = { 13.8, 10.2, 17.6, 19.6 };
            return PointInPoly(x24, y24, nx, ny);
        } else {
            if (!inOpen && r >= 7.7 && r <= 11.3) return true;
            if (x24 >= 10.3 && x24 <= 13.7 && y24 >= 10.3 && y24 <= 13.7) return true;
            double[] nx = { 10.8, 13.2, 19.4, 18.0 };
            double[] ny = { 13.2, 10.8, 18.0, 19.4 };
            return PointInPoly(x24, y24, nx, ny);
        }
    }

    static bool[,] BuildTrayMask(int size) {
        bool smallCut = size < 24;
        double padPx = size == 16 ? 0.5 : (size * 1.0 / 24.0);
        double span = size - 2.0 * padPx;
        bool[,] mask = new bool[size, size];

        for (int py = 0; py < size; py++) {
            for (int px = 0; px < size; px++) {
                int hits = 0;
                for (int sy = 0; sy < 4; sy++) {
                    for (int sx = 0; sx < 4; sx++) {
                        double gx = (px + (sx + 0.5) * 0.25 - padPx) / span * 24.0;
                        double gy = (py + (sy + 0.5) * 0.25 - padPx) / span * 24.0;
                        if (gx >= 0.0 && gx <= 24.0 && gy >= 0.0 && gy <= 24.0 && HitMark(gx, gy, smallCut)) {
                            hits++;
                        }
                    }
                }
                mask[py, px] = hits >= 8;
            }
        }

        // At 16x16, reinforce the 1 px diagonal needle tip so it reads cleanly at 1x
        if (size == 16) {
            mask[12, 10] = true;
            mask[11, 12] = true;
        }
        return mask;
    }

    static byte[] RenderTrayPngBytes(int size, bool whiteForeground) {
        bool[,] mask = BuildTrayMask(size);

        using (var bmp = new Bitmap(size, size, System.Drawing.Imaging.PixelFormat.Format32bppArgb)) {
            System.Drawing.Color fg = whiteForeground
                ? System.Drawing.Color.FromArgb(255, 255, 255, 255)
                : System.Drawing.Color.FromArgb(255, 0, 0, 0);
            System.Drawing.Color clear = System.Drawing.Color.FromArgb(0, 0, 0, 0);

            for (int py = 0; py < size; py++) {
                for (int px = 0; px < size; px++) {
                    bmp.SetPixel(px, py, mask[py, px] ? fg : clear);
                }
            }

            using (var ms = new MemoryStream()) {
                bmp.Save(ms, ImageFormat.Png);
                return ms.ToArray();
            }
        }
    }

    // Opaque 1-bit app tile: pure black ground with the white Kelvin Aperture
    // mark. Carries its own background so it stays legible on both the dark
    // taskbar and light Explorer surfaces without runtime theme adaptation.
    static byte[] RenderTilePngBytes(int size) {
        bool[,] mask = BuildTrayMask(size);

        using (var bmp = new Bitmap(size, size, System.Drawing.Imaging.PixelFormat.Format32bppArgb)) {
            System.Drawing.Color bg = System.Drawing.Color.FromArgb(255, 0, 0, 0);
            System.Drawing.Color fg = System.Drawing.Color.FromArgb(255, 255, 255, 255);

            for (int py = 0; py < size; py++) {
                for (int px = 0; px < size; px++) {
                    bmp.SetPixel(px, py, mask[py, px] ? fg : bg);
                }
            }

            using (var ms = new MemoryStream()) {
                bmp.Save(ms, ImageFormat.Png);
                return ms.ToArray();
            }
        }
    }

    static void WriteIco(string path, int[] sizes, List<byte[]> pngChunks) {
        using (var fs = new FileStream(path, FileMode.Create, FileAccess.Write))
        using (var bw = new BinaryWriter(fs)) {
            bw.Write((ushort)0); // reserved
            bw.Write((ushort)1); // ICO type
            bw.Write((ushort)sizes.Length);

            int offset = 6 + sizes.Length * 16;
            for (int i = 0; i < sizes.Length; i++) {
                byte dim = (byte)(sizes[i] >= 256 ? 0 : sizes[i]);
                bw.Write(dim);
                bw.Write(dim);
                bw.Write((byte)0); // color count
                bw.Write((byte)0); // reserved
                bw.Write((ushort)1); // planes
                bw.Write((ushort)32); // bpp
                bw.Write((uint)pngChunks[i].Length);
                bw.Write((uint)offset);
                offset += pngChunks[i].Length;
            }
            for (int i = 0; i < pngChunks.LengthOrCount(sizes.Length); i++) {
                bw.Write(pngChunks[i]);
            }
        }
    }

    static int LengthOrCount(this List<byte[]> list, int _) { return list.Count; }

    public static void GenerateIcons(string iconsDir) {
        int[] sizes = { 16, 24, 32, 48, 64, 128, 256 };
        var whitePngs = new List<byte[]>();
        var blackPngs = new List<byte[]>();
        var tilePngs = new List<byte[]>();

        foreach (int sz in sizes) {
            byte[] wBytes = RenderTrayPngBytes(sz, true);
            File.WriteAllBytes(Path.Combine(iconsDir, string.Format("kelv-tray-{0}.png", sz)), wBytes);
            whitePngs.Add(wBytes);

            byte[] bBytes = RenderTrayPngBytes(sz, false);
            File.WriteAllBytes(Path.Combine(iconsDir, string.Format("kelv-tray-{0}-black.png", sz)), bBytes);
            blackPngs.Add(bBytes);

            tilePngs.Add(RenderTilePngBytes(sz));
        }

        WriteIco(Path.Combine(iconsDir, "kelv-tray-white.ico"), sizes, whitePngs);
        WriteIco(Path.Combine(iconsDir, "kelv-tray-black.ico"), sizes, blackPngs);
        // 7-entry opaque 1-bit tile icon used as assets/app.ico (build.rs embeds
        // every entry as an RT_ICON; package-release.ps1 asserts 7 icons).
        WriteIco(Path.Combine(iconsDir, "kelv-app.ico"), sizes, tilePngs);
    }

    // -------------------------------------------------------------------------
    // 1-Bit Canvas & Font Primitives
    // -------------------------------------------------------------------------

    static bool[] NewCanvas(bool whiteBg) {
        bool[] buf = new bool[W * H];
        if (whiteBg) {
            for (int i = 0; i < buf.Length; i++) buf[i] = true;
        }
        return buf;
    }

    static void SetPx(bool[] buf, int x, int y, bool fg) {
        if (x >= 0 && x < W && y >= 0 && y < H) {
            buf[y * W + x] = fg;
        }
    }

    static void FillRect(bool[] buf, int x0, int y0, int x1, int y1, bool fg) {
        for (int y = y0; y <= y1; y++) {
            for (int x = x0; x <= x1; x++) {
                SetPx(buf, x, y, fg);
            }
        }
    }

    static void StrokeRect(bool[] buf, int x0, int y0, int x1, int y1, int thick, bool fg) {
        FillRect(buf, x0, y0, x1, y0 + thick - 1, fg);
        FillRect(buf, x0, y1 - thick + 1, x1, y1, fg);
        FillRect(buf, x0, y0, x0 + thick - 1, y1, fg);
        FillRect(buf, x1 - thick + 1, y0, x1, y1, fg);
    }

    static void FillCircle(bool[] buf, int cx, int cy, int r, bool fg) {
        int r2 = r * r;
        for (int dy = -r; dy <= r; dy++) {
            for (int dx = -r; dx <= r; dx++) {
                if (dx * dx + dy * dy <= r2) {
                    SetPx(buf, cx + dx, cy + dy, fg);
                }
            }
        }
    }

    static void DrawLineThick(bool[] buf, double x0, double y0, double x1, double y1, double thick, bool fg) {
        double dx = x1 - x0;
        double dy = y1 - y0;
        double len2 = dx * dx + dy * dy;
        double half = thick * 0.5;
        int minX = Math.Max(0, (int)Math.Floor(Math.Min(x0, x1) - half - 1));
        int maxX = Math.Min(W - 1, (int)Math.Ceiling(Math.Max(x0, x1) + half + 1));
        int minY = Math.Max(0, (int)Math.Floor(Math.Min(y0, y1) - half - 1));
        int maxY = Math.Min(H - 1, (int)Math.Ceiling(Math.Max(y0, y1) + half + 1));

        for (int y = minY; y <= maxY; y++) {
            for (int x = minX; x <= maxX; x++) {
                double px = x + 0.5;
                double py = y + 0.5;
                double t = len2 > 0 ? ((px - x0) * dx + (py - y0) * dy) / len2 : 0.0;
                if (t < 0.0) t = 0.0;
                if (t > 1.0) t = 1.0;
                double cx = x0 + t * dx;
                double cy = y0 + t * dy;
                double dist = Math.Sqrt((px - cx) * (px - cx) + (py - cy) * (py - cy));
                if (dist <= half) {
                    buf[y * W + x] = fg;
                }
            }
        }
    }

    static void DrawDither(bool[] buf, int x0, int y0, int w, int h, bool fg, int count) {
        for (int y = y0; y < y0 + h; y++) {
            for (int x = x0; x < x0 + w; x++) {
                if (BAYER[y & 3, x & 3] < count) {
                    SetPx(buf, x, y, fg);
                }
            }
        }
    }

    static void DrawCheckerFrame(bool[] buf, int x0, int y0, int x1, int y1, int thick, bool ink, bool other) {
        for (int y = y0; y <= y1; y++) {
            for (int x = x0; x <= x1; x++) {
                if (x < x0 + thick || x > x1 - thick || y < y0 + thick || y > y1 - thick) {
                    bool on = (((x / 4) + (y / 4)) % 2) == 0;
                    SetPx(buf, x, y, on ? ink : other);
                }
            }
        }
    }

    static void DrawCheckerBox(bool[] buf, int x0, int y0, int x1, int y1) {
        for (int y = y0; y <= y1; y++) {
            for (int x = x0; x <= x1; x++) {
                bool on = (((x / 4) + (y / 4)) % 2) == 0;
                SetPx(buf, x, y, !on); // black on even blocks
            }
        }
    }

    struct Mask2D {
        public int Width;
        public int Height;
        public bool[] Bits;
    }

    static Mask2D RasterizeTextMask(string text, double size, bool condensed) {
        var tf = (condensed && size > 24.0) ? TF_COND : TF_SEMI;
        return RasterizeTextMaskWithTypeface(text, size, tf);
    }

    static Mask2D RasterizeTextMaskWithTypeface(string text, double size, Typeface tf) {
        var ft = new FormattedText(
            text,
            CultureInfo.InvariantCulture,
            FlowDirection.LeftToRight,
            tf,
            size,
            System.Windows.Media.Brushes.White,
            1.0);
        int rw = Math.Max(1, (int)Math.Ceiling(ft.Width) + 16);
        int rh = Math.Max(1, (int)Math.Ceiling(ft.Height) + 16);

        var dv = new DrawingVisual();
        using (var dc = dv.RenderOpen()) {
            dc.DrawRectangle(System.Windows.Media.Brushes.Black, null, new Rect(0, 0, rw, rh));
            dc.DrawText(ft, new System.Windows.Point(8, 8));
        }

        var rtb = new RenderTargetBitmap(rw, rh, 96, 96, PixelFormats.Pbgra32);
        rtb.Render(dv);
        byte[] raw = new byte[rw * rh * 4];
        rtb.CopyPixels(raw, rw * 4, 0);

        int minX = rw, maxX = -1, minY = rh, maxY = -1;
        for (int y = 0; y < rh; y++) {
            for (int x = 0; x < rw; x++) {
                if (raw[(y * rw + x) * 4] >= 128) {
                    if (x < minX) minX = x;
                    if (x > maxX) maxX = x;
                    if (y < minY) minY = y;
                    if (y > maxY) maxY = y;
                }
            }
        }

        if (maxX < minX || maxY < minY) {
            return new Mask2D { Width = 0, Height = 0, Bits = new bool[0] };
        }

        int cw = maxX - minX + 1;
        int ch = maxY - minY + 1;
        bool[] bits = new bool[cw * ch];
        for (int y = 0; y < ch; y++) {
            for (int x = 0; x < cw; x++) {
                bits[y * cw + x] = raw[((minY + y) * rw + (minX + x)) * 4] >= 128;
            }
        }
        return new Mask2D { Width = cw, Height = ch, Bits = bits };
    }

    static Mask2D MakeHollow(Mask2D src, int borderPx) {
        int w = src.Width;
        int h = src.Height;
        bool[] outBits = new bool[w * h];
        for (int y = 0; y < h; y++) {
            for (int x = 0; x < w; x++) {
                if (!src.Bits[y * w + x]) continue;
                bool nearEdge = false;
                for (int dy = -borderPx; dy <= borderPx && !nearEdge; dy++) {
                    for (int dx = -borderPx; dx <= borderPx; dx++) {
                        int nx = x + dx;
                        int ny = y + dy;
                        if (nx < 0 || nx >= w || ny < 0 || ny >= h || !src.Bits[ny * w + nx]) {
                            nearEdge = true;
                            break;
                        }
                    }
                }
                if (nearEdge) outBits[y * w + x] = true;
            }
        }
        return new Mask2D { Width = w, Height = h, Bits = outBits };
    }

    static void BlitMask(bool[] buf, Mask2D m, int x0, int y0, bool fg) {
        for (int y = 0; y < m.Height; y++) {
            for (int x = 0; x < m.Width; x++) {
                if (m.Bits[y * m.Width + x]) {
                    SetPx(buf, x0 + x, y0 + y, fg);
                }
            }
        }
    }

    // Blit rotated 90 degrees CCW (bottom-to-top vertical spine text)
    static void BlitMaskRotatedCCW(bool[] buf, Mask2D m, int cx, int cy, bool fg) {
        int rw = m.Height;
        int rh = m.Width;
        int x0 = cx - rw / 2;
        int y0 = cy - rh / 2;
        for (int sy = 0; sy < m.Height; sy++) {
            for (int sx = 0; sx < m.Width; sx++) {
                if (m.Bits[sy * m.Width + sx]) {
                    int rx = sy;
                    int ry = (m.Width - 1) - sx;
                    SetPx(buf, x0 + rx, y0 + ry, fg);
                }
            }
        }
    }

    // Draw text using tight cropped box; anchorX: 0=left,1=center,2=right; anchorY: 0=top,1=mid,2=bottom
    static int DrawText(bool[] buf, int x, int y, string text, double size, bool fg, int anchorX, int anchorY) {
        Mask2D m = RasterizeTextMask(text, size, true);
        int x0 = anchorX == 0 ? x : (anchorX == 1 ? x - m.Width / 2 : x - m.Width);
        int y0 = anchorY == 0 ? y : (anchorY == 1 ? y - m.Height / 2 : y - m.Height);
        BlitMask(buf, m, x0, y0, fg);
        return m.Width;
    }

    static int DrawLetterspacedStyle(bool[] buf, int x, int y, string text, double size, bool fg, int gap, int anchorY, Typeface tf) {
        var masks = new List<Mask2D>();
        int maxH = 0;
        for (int i = 0; i < text.Length; i++) {
            Mask2D m = RasterizeTextMaskWithTypeface(text.Substring(i, 1), size, tf);
            if (m.Height > maxH) maxH = m.Height;
            masks.Add(m);
        }
        int curX = x;
        for (int i = 0; i < masks.Count; i++) {
            Mask2D m = masks[i];
            int y0 = anchorY == 0 ? y : (anchorY == 1 ? y - maxH / 2 : y - maxH);
            int gy = y0 + (maxH - m.Height);
            BlitMask(buf, m, curX, gy, fg);
            curX += m.Width + gap;
        }
        return curX - gap;
    }

    static int MeasureLetterspacedWidth(string text, double size, int gap, Typeface tf) {
        int total = 0;
        for (int i = 0; i < text.Length; i++) {
            Mask2D m = RasterizeTextMaskWithTypeface(text.Substring(i, 1), size, tf);
            total += m.Width;
            if (i + 1 < text.Length) total += gap;
        }
        return total;
    }

    static int DrawLetterspaced(bool[] buf, int x, int y, string text, double size, bool fg, int gap, int anchorY) {
        return DrawLetterspacedStyle(buf, x, y, text, size, fg, gap, anchorY, TF_SEMI);
    }

    static void DrawTemp(bool[] buf, int cx, int cy, string tempStr, double sz, double unitSz, int slot, bool fg, bool hollow) {
        int count = tempStr.Length;
        int unitGap = 2;
        int unitReserve = (int)Math.Round(26.0 * unitSz / 24.0);
        int total = slot * count + unitGap + unitReserve;
        int sx = cx - total / 2;

        var masks = new List<Mask2D>();
        int maxH = 0;
        for (int i = 0; i < count; i++) {
            Mask2D m = RasterizeTextMask(tempStr.Substring(i, 1), sz, true);
            if (hollow) m = MakeHollow(m, 2);
            if (m.Height > maxH) maxH = m.Height;
            masks.Add(m);
        }

        int topBase = cy - maxH / 2;
        for (int i = 0; i < count; i++) {
            Mask2D m = masks[i];
            int gx = sx + i * slot + (slot - m.Width) / 2;
            int gy = topBase + (maxH - m.Height);
            BlitMask(buf, m, gx, gy, fg);
        }

        Mask2D unit = RasterizeTextMask("°C", unitSz, true);
        BlitMask(buf, unit, sx + count * slot + unitGap, topBase, fg);
    }

    static void DrawSegments(bool[] buf, int x0, int y0, bool fg, int filled, bool stale, int segW, int segH, int step) {
        for (int i = 0; i < 8; i++) {
            int x = x0 + i * step;
            if (i < filled && stale) {
                DrawDither(buf, x, y0, segW, segH, fg, TONE_25);
            } else if (i < filled) {
                FillRect(buf, x, y0, x + segW - 1, y0 + segH - 1, fg);
            } else {
                StrokeRect(buf, x, y0, x + segW - 1, y0 + segH - 1, 2, fg);
            }
        }
    }

    static void DrawRamBand(bool[] buf, int pct, bool bg, bool fg, bool stale, int labelX, int y0, int y1, int pctRight, int segX, int segY) {
        FillRect(buf, 0, y0, W - 1, y1, bg);
        int cy = (y0 + y1) / 2;
        DrawLetterspaced(buf, labelX, cy, "RAM", 20, fg, 5, 1);
        DrawText(buf, pctRight, cy, string.Format("{0}%", pct), 20, fg, 2, 1);
        int filled = (pct * 8 + 50) / 100;
        DrawSegments(buf, segX, segY, fg, filled, stale, 20, 22, 24);
    }

    static void DrawUpTriangle(bool[] buf, int x0, int yBottom, int baseW, int h, bool fg) {
        for (int row = 0; row < h; row++) {
            double frac = (double)(h - 1 - row) / Math.Max(1, h - 1);
            int halfW = (int)Math.Round((baseW * 0.5) * (1.0 - frac));
            int cx = x0 + baseW / 2;
            FillRect(buf, cx - halfW, yBottom - (h - 1 - row), cx + halfW, yBottom - (h - 1 - row), fg);
        }
    }

    static void DrawHalf(bool[] buf, int x0, bool bg, bool fg, string label, string loadStr, string tempStr,
                         double tempSz, double unitSz, int slot, string warnThreshold, bool stale,
                         int labelX, int loadRight, int loadY, int tempCx, int tempCy) {
        FillRect(buf, x0, 0, x0 + 159, 191, bg);
        DrawLetterspaced(buf, labelX, loadY, label, 22, fg, 5, 0);
        DrawText(buf, loadRight, loadY, loadStr, 22, fg, 2, 0);
        DrawTemp(buf, tempCx, tempCy, tempStr, tempSz, unitSz, slot, fg, stale);
        if (!string.IsNullOrEmpty(warnThreshold)) {
            string words = string.Format("OVER {0}", warnThreshold);
            Mask2D wm = RasterizeTextMask(words, 16, true);
            int gx = x0 + (160 - (16 + wm.Width)) / 2;
            DrawUpTriangle(buf, gx, 174, 12, 11, fg);
            BlitMask(buf, wm, gx + 16, 174 - wm.Height, fg);
        }
    }

    // -------------------------------------------------------------------------
    // 10 Golden Frames
    // -------------------------------------------------------------------------

    static void DrawCanonicalMark(bool[] buf, int cx, int cy, int markSize, bool fg) {
        int x0 = cx - markSize / 2;
        int y0 = cy - markSize / 2;
        for (int py = 0; py < markSize; py++) {
            for (int px = 0; px < markSize; px++) {
                int hits = 0;
                for (int sy = 0; sy < 4; sy++) {
                    for (int sx = 0; sx < 4; sx++) {
                        double gx = (px + (sx + 0.5) * 0.25) / markSize * 24.0;
                        double gy = (py + (sy + 0.5) * 0.25) / markSize * 24.0;
                        if (HitMark(gx, gy, false)) hits++;
                    }
                }
                if (hits >= 8) SetPx(buf, x0 + px, y0 + py, fg);
            }
        }
    }

    static bool[] Frame00Splash(int filledSegments) {
        // Animated boot-hold splash: 96x96 canonical Kelvin Aperture + tracked KELV +
        // 16 px STARTING + chunky 8-segment bar (0/8 -> 8/8 across hold).
        bool[] buf = NewCanvas(false);
        DrawCanonicalMark(buf, 160, 80, 96, true);
        int wordW = MeasureLetterspacedWidth("KELV", 34, 14, TF_REG);
        DrawLetterspacedStyle(buf, (W - wordW) / 2, 142, "KELV", 34, true, 14, 0, TF_REG);
        DrawText(buf, 160, 186, "STARTING", 16, true, 1, 0);
        DrawSegments(buf, 66, 208, true, filledSegments, false, 20, 16, 24);
        return buf;
    }

    static bool[] Frame01Main() {
        bool[] buf = NewCanvas(true);
        DrawHalf(buf, 0, true, false, "CPU", "42%", "62", 92, 24, 50, null, false, 8, 152, 16, 80, 120);
        DrawHalf(buf, 160, false, true, "GPU", "38%", "54", 92, 24, 50, null, false, 168, 312, 16, 240, 120);
        DrawRamBand(buf, 64, false, true, false, 8, 192, 239, 112, 123, 205);
        return buf;
    }

    static bool[] Frame02Minimal() {
        // True Minimal: 2 elements only, full-height 160x240 split halves, 112 px temperatures
        bool[] buf = NewCanvas(true);
        FillRect(buf, 0, 0, 159, 239, true);
        DrawLetterspaced(buf, 8, 20, "CPU", 22, false, 5, 0);
        DrawTemp(buf, 80, 138, "62", 112, 28, 52, false, false);

        FillRect(buf, 160, 0, 319, 239, false);
        DrawLetterspaced(buf, 168, 20, "GPU", 22, true, 5, 0);
        DrawTemp(buf, 240, 138, "54", 112, 28, 52, true, false);
        return buf;
    }

    static bool[] Frame03WarningGpu() {
        bool[] buf = NewCanvas(true);
        DrawHalf(buf, 0, true, false, "CPU", "42%", "62", 92, 24, 50, null, false, 8, 152, 16, 80, 120);
        DrawHalf(buf, 160, true, false, "GPU", "91%", "84", 92, 24, 50, "78°C", false, 176, 304, 18, 240, 112);
        DrawRamBand(buf, 64, false, true, false, 8, 192, 239, 112, 123, 205);
        DrawCheckerFrame(buf, 160, 0, 319, 191, 12, false, true);
        return buf;
    }

    static bool[] Frame04Critical() {
        bool[] buf = NewCanvas(false);
        DrawHalf(buf, 0, false, true, "CPU", "98%", "96", 80, 21, 44, null, false, 16, 144, 44, 80, 132);
        DrawHalf(buf, 160, true, false, "GPU", "91%", "84", 80, 21, 44, null, false, 176, 304, 44, 240, 132);
        FillRect(buf, 0, 0, 319, 31, false);
        DrawText(buf, 160, 20, "!! CPU CRIT >=85°C", 19, true, 1, 1);
        DrawRamBand(buf, 64, true, false, false, 16, 192, 239, 112, 123, 205);
        DrawCheckerFrame(buf, 0, 0, 319, 239, 8, true, false);
        return buf;
    }

    static bool[] Frame05Calibration() {
        bool[] buf = NewCanvas(true);
        StrokeRect(buf, 0, 0, 319, 239, 2, false);
        // Corner overscan ticks
        FillRect(buf, 0, 0, 24, 3, false); FillRect(buf, 0, 0, 3, 24, false);
        FillRect(buf, 295, 0, 319, 3, false); FillRect(buf, 316, 0, 319, 24, false);
        FillRect(buf, 0, 236, 24, 239, false); FillRect(buf, 0, 215, 3, 239, false);
        FillRect(buf, 295, 236, 319, 239, false); FillRect(buf, 316, 215, 319, 239, false);

        DrawText(buf, 16, 7, "16PX CPU 42% 62°C", 16, false, 0, 0);
        DrawText(buf, 16, 25, "22PX GPU 38% 54°C", 22, false, 0, 0);

        // Full 56x24 interiors (multiples of 4) inside 60x28 boxes at y=48..75 — zero bottom gap
        string[] labels = { "12.5 FIELD", "25 STALE", "25 STALE/B", "50 CAL" };
        int[] counts = { TONE_12, TONE_25, TONE_25, TONE_50 };
        bool[] onBlack = { false, false, true, false };
        for (int i = 0; i < 4; i++) {
            int x = 16 + i * 76;
            if (onBlack[i]) {
                FillRect(buf, x, 48, x + 59, 75, false);
                DrawDither(buf, x + 2, 50, 56, 24, true, counts[i]);
            } else {
                StrokeRect(buf, x, 48, x + 59, 75, 2, false);
                DrawDither(buf, x + 2, 50, 56, 24, false, counts[i]);
            }
            DrawText(buf, x + 30, 80, labels[i], 16, false, 1, 0);
        }

        int[] widths = { 1, 2, 4 };
        for (int i = 0; i < 3; i++) {
            int cy = 106 + i * 15;
            DrawText(buf, 16, cy, string.Format("{0}PX", widths[i]), 16, false, 0, 1);
            int yTop = cy - widths[i] / 2;
            FillRect(buf, 64, yTop, 303, yTop + widths[i] - 1, false);
        }

        DrawCheckerBox(buf, 16, 148, 159, 179);
        StrokeRect(buf, 16, 148, 159, 179, 2, false);
        DrawText(buf, 172, 149, "ALARM", 16, false, 0, 0);
        DrawText(buf, 172, 167, "CHECKER 4PX", 16, false, 0, 0);

        // Inset RAM band sample (identical 20x22 segment geometry, 8 px edge margin)
        FillRect(buf, 8, 188, 311, 235, false);
        DrawLetterspaced(buf, 16, 211, "RAM", 20, true, 5, 1);
        DrawText(buf, 120, 211, "64%", 20, true, 2, 1);
        DrawSegments(buf, 123, 201, true, 5, false, 20, 22, 24);
        return buf;
    }

    static bool[] Frame06Stale() {
        bool[] buf = NewCanvas(true);
        // Centers shifted outward (76 / 244) so even 3-digit temps clear the 16 px spine
        DrawHalf(buf, 0, true, false, "CPU", "42%", "62", 92, 24, 50, null, true, 8, 144, 16, 76, 120);
        DrawHalf(buf, 160, false, true, "GPU", "38%", "54", 92, 24, 50, null, true, 176, 312, 16, 244, 120);
        DrawRamBand(buf, 64, false, true, true, 8, 192, 239, 112, 123, 205);
        FillRect(buf, 152, 0, 167, 191, false);
        Mask2D spine = RasterizeTextMask("STALE 00:42", 16, true);
        BlitMaskRotatedCCW(buf, spine, 160, 96, true);
        return buf;
    }

    static bool[] Frame07Edge() {
        // 100 C uses natural-aspect 76 px Condensed Bold glyphs in 38 px slots — no horizontal squish
        bool[] buf = NewCanvas(true);
        DrawHalf(buf, 0, true, false, "CPU", "100%", "100", 76, 22, 38, null, false, 8, 152, 16, 80, 120);
        DrawHalf(buf, 160, false, true, "GPU", "100%", "100", 76, 22, 38, null, false, 168, 312, 16, 240, 120);
        DrawRamBand(buf, 98, false, true, false, 8, 192, 239, 112, 123, 205);
        return buf;
    }

    static bool[] Frame08NoSignalPartial() {
        // Independent degradation: CPU & RAM stay live while GPU shows calm missing state
        bool[] buf = NewCanvas(true);
        DrawHalf(buf, 0, true, false, "CPU", "42%", "62", 92, 24, 50, null, false, 8, 152, 16, 80, 120);
        FillRect(buf, 160, 0, 319, 191, false);
        DrawLetterspaced(buf, 168, 16, "GPU", 22, true, 5, 0);
        DrawText(buf, 312, 16, "--%", 22, true, 2, 0);
        // Tabular calm double-dash in temp zone
        FillRect(buf, 208, 115, 234, 125, true);
        FillRect(buf, 246, 115, 272, 125, true);
        DrawText(buf, 240, 168, "NO SIGNAL", 16, true, 1, 1);
        DrawRamBand(buf, 64, false, true, false, 8, 192, 239, 112, 123, 205);
        return buf;
    }

    static bool[] Frame09NoSignalFull() {
        // Calm total-loss screen: canonical Kelvin Aperture + NO SIGNAL + next action
        bool[] buf = NewCanvas(false);
        DrawCanonicalMark(buf, 160, 70, 48, true);
        DrawText(buf, 160, 118, "NO SIGNAL", 22, true, 1, 0);
        DrawText(buf, 160, 156, "SENSORS UNAVAILABLE", 16, true, 1, 0);
        DrawText(buf, 160, 180, "CHECK DRIVER / ADMIN", 16, true, 1, 0);
        return buf;
    }

    static int TempToGraphY(int c) {
        if (c < 30) c = 30;
        if (c > 100) c = 100;
        double frac = (c - 30) / 70.0;
        return (int)Math.Round(204.0 - frac * 156.0);
    }

    static void DrawDashedHLine(bool[] buf, int x0, int x1, int y, int thick, int dashOn, int dashGap, bool fg) {
        int step = dashOn + dashGap;
        for (int x = x0; x <= x1; x++) {
            if (((x - x0) % step) < dashOn) {
                FillRect(buf, x, y, x, y + thick - 1, fg);
            }
        }
    }

    static bool[] Frame10Graph() {
        // Polished Graph: white panel, split legend chips, 40/60/80 gridlines, dashed THR 80,
        // crossing-halo dashed GPU trace, and distinct endpoint shapes (disc vs framed square)
        bool[] buf = NewCanvas(true);

        // Legend chips: CPU black-on-white outlined, GPU white-on-black solid
        StrokeRect(buf, 8, 8, 8 + 79 - 1, 8 + 27 - 1, 2, false);
        DrawText(buf, 8 + 39, 8 + 13, "CPU 62°", 16, false, 1, 1);

        FillRect(buf, 94, 8, 94 + 79 - 1, 8 + 27 - 1, false);
        DrawText(buf, 94 + 39, 8 + 13, "GPU 54°", 16, true, 1, 1);

        DrawText(buf, 304, 21, "-60S", 16, false, 2, 1);

        // Gridlines at 40, 60, 80 C
        int y40 = TempToGraphY(40);
        int y60 = TempToGraphY(60);
        int y80 = TempToGraphY(80);
        FillRect(buf, 48, y40, 303, y40, false);
        FillRect(buf, 48, y60, 303, y60, false);
        DrawDashedHLine(buf, 48, 303, y80, 2, 10, 6, false);

        DrawText(buf, 40, y40, "40", 16, false, 2, 1);
        DrawText(buf, 40, y60, "60", 16, false, 2, 1);
        DrawText(buf, 40, y80, "80", 16, false, 2, 1);
        DrawText(buf, 303, y80 - 6, "THR 80°", 16, false, 2, 2);

        // 30 C baseline (y=204, 2 px) + axis labels
        FillRect(buf, 48, 204, 303, 205, false);
        DrawText(buf, 48, 214, "60S AGO", 16, false, 0, 0);
        DrawText(buf, 303, 214, "NOW", 16, false, 2, 0);

        // 12 samples (5s apart -> x = 48 + i*23, ending at x=301). Intentional crossing to test halo.
        int[] cpu = { 48, 52, 56, 61, 66, 64, 58, 57, 63, 68, 65, 62 };
        int[] gpu = { 44, 46, 51, 58, 62, 67, 65, 61, 59, 56, 55, 54 };

        // CPU: 4 px solid line
        for (int i = 0; i < 11; i++) {
            DrawLineThick(buf, 48 + i * 23, TempToGraphY(cpu[i]), 48 + (i + 1) * 23, TempToGraphY(cpu[i + 1]), 4.0, false);
        }

        // GPU: 4 px dashed line with 1 px white crossing halo around active dashes
        for (int i = 0; i < 11; i++) {
            double xA = 48 + i * 23;
            double yA = TempToGraphY(gpu[i]);
            double xB = 48 + (i + 1) * 23;
            double yB = TempToGraphY(gpu[i + 1]);
            double segLen = Math.Sqrt((xB - xA) * (xB - xA) + (yB - yA) * (yB - yA));
            double dashPeriod = 14.0;
            for (double d = 0.0; d < segLen; d += dashPeriod) {
                double dEnd = Math.Min(segLen, d + 8.0);
                double t0 = d / segLen;
                double t1 = dEnd / segLen;
                double sx = xA + (xB - xA) * t0;
                double sy = yA + (yB - yA) * t0;
                double ex = xA + (xB - xA) * t1;
                double ey = yA + (yB - yA) * t1;
                DrawLineThick(buf, sx, sy, ex, ey, 6.0, true);  // 1 px white halo
                DrawLineThick(buf, sx, sy, ex, ey, 4.0, false); // 4 px black dash
            }
        }

        // Distinct endpoint markers at NOW (x = 301)
        int endX = 48 + 11 * 23;
        int cpuEndY = TempToGraphY(cpu[11]);
        FillCircle(buf, endX, cpuEndY, 7, true);
        FillCircle(buf, endX, cpuEndY, 6, false);
        FillCircle(buf, endX, cpuEndY, 2, true);

        int gpuEndY = TempToGraphY(gpu[11]);
        FillRect(buf, endX - 6, gpuEndY - 6, endX + 6, gpuEndY + 6, true);
        FillRect(buf, endX - 5, gpuEndY - 5, endX + 5, gpuEndY + 5, false);
        FillRect(buf, endX - 2, gpuEndY - 2, endX + 2, gpuEndY + 2, true);

        return buf;
    }

    // -------------------------------------------------------------------------
    // Export & Byte-Exact Verification
    // -------------------------------------------------------------------------

    static string Sha256Hex(string path) {
        using (var sha = SHA256.Create())
        using (var fs = File.OpenRead(path)) {
            byte[] hash = sha.ComputeHash(fs);
            var sb = new StringBuilder(hash.Length * 2);
            foreach (byte b in hash) sb.Append(b.ToString("x2"));
            return sb.ToString();
        }
    }

    static Bitmap BufferToRgbBitmap(bool[] buf) {
        var bmp = new Bitmap(W, H, System.Drawing.Imaging.PixelFormat.Format24bppRgb);
        var rect = new Rectangle(0, 0, W, H);
        BitmapData data = bmp.LockBits(rect, ImageLockMode.WriteOnly, System.Drawing.Imaging.PixelFormat.Format24bppRgb);
        int stride = data.Stride;
        byte[] bytes = new byte[stride * H];
        for (int y = 0; y < H; y++) {
            for (int x = 0; x < W; x++) {
                byte v = buf[y * W + x] ? (byte)255 : (byte)0;
                int idx = y * stride + x * 3;
                bytes[idx] = v;
                bytes[idx + 1] = v;
                bytes[idx + 2] = v;
            }
        }
        System.Runtime.InteropServices.Marshal.Copy(bytes, 0, data.Scan0, bytes.Length);
        bmp.UnlockBits(data);
        return bmp;
    }

    static void SaveFrameBundle(string framesDir, string name, bool[] buf) {
        string pngPath = Path.Combine(framesDir, name + ".png");
        string rgbPath = Path.Combine(framesDir, name + ".rgb565");
        string bitPath = Path.Combine(framesDir, name + ".1bit");

        // 1-bit indexed PNG
        using (var bmp = new Bitmap(W, H, System.Drawing.Imaging.PixelFormat.Format1bppIndexed)) {
            ColorPalette pal = bmp.Palette;
            pal.Entries[0] = System.Drawing.Color.FromArgb(255, 0, 0, 0);
            pal.Entries[1] = System.Drawing.Color.FromArgb(255, 255, 255, 255);
            bmp.Palette = pal;

            var rect = new Rectangle(0, 0, W, H);
            BitmapData data = bmp.LockBits(rect, ImageLockMode.WriteOnly, System.Drawing.Imaging.PixelFormat.Format1bppIndexed);
            int stride = data.Stride;
            byte[] rowBytes = new byte[stride * H];
            for (int y = 0; y < H; y++) {
                for (int x = 0; x < W; x++) {
                    if (buf[y * W + x]) {
                        rowBytes[y * stride + (x >> 3)] |= (byte)(0x80 >> (x & 7));
                    }
                }
            }
            System.Runtime.InteropServices.Marshal.Copy(rowBytes, 0, data.Scan0, rowBytes.Length);
            bmp.UnlockBits(data);
            bmp.Save(pngPath, ImageFormat.Png);
        }

        // Raw 320x240 RGB565 LE (153,600 bytes: 0xFFFF / 0x0000)
        byte[] rgb = new byte[W * H * 2];
        for (int i = 0; i < buf.Length; i++) {
            byte v = buf[i] ? (byte)0xFF : (byte)0x00;
            rgb[i * 2] = v;
            rgb[i * 2 + 1] = v;
        }
        File.WriteAllBytes(rgbPath, rgb);

        // Packed 1-bit MSB first (9,600 bytes)
        byte[] packed = new byte[(W * H) / 8];
        for (int i = 0; i < buf.Length; i += 8) {
            byte b = 0;
            for (int j = 0; j < 8; j++) {
                if (buf[i + j]) b |= (byte)(1 << (7 - j));
            }
            packed[i >> 3] = b;
        }
        File.WriteAllBytes(bitPath, packed);
    }

    public static void GenerateFrames(string framesDir) {
        var specs = new List<KeyValuePair<string, KeyValuePair<string, bool[]>>> {
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("00-splash", new KeyValuePair<string, bool[]>("00 SPLASH BOOT-HOLD (5/8)", Frame00Splash(5))),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("01-main", new KeyValuePair<string, bool[]>("01 MAIN F 92PX", Frame01Main())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("02-minimal", new KeyValuePair<string, bool[]>("02 MINIMAL PURE 112PX", Frame02Minimal())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("03-warning-gpu", new KeyValuePair<string, bool[]>("03 WARNING GPU 78C", Frame03WarningGpu())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("04-critical", new KeyValuePair<string, bool[]>("04 CRITICAL CPU >=85C", Frame04Critical())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("05-calibration", new KeyValuePair<string, bool[]>("05 CALIBRATION", Frame05Calibration())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("06-stale", new KeyValuePair<string, bool[]>("06 STALE HOLLOW+SPINE", Frame06Stale())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("07-edge", new KeyValuePair<string, bool[]>("07 EDGE 100C/100%/98%", Frame07Edge())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("08-no-signal-partial", new KeyValuePair<string, bool[]>("08 NO SIGNAL PARTIAL", Frame08NoSignalPartial())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("09-no-signal-full", new KeyValuePair<string, bool[]>("09 NO SIGNAL FULL", Frame09NoSignalFull())),
            new KeyValuePair<string, KeyValuePair<string, bool[]>>("10-graph", new KeyValuePair<string, bool[]>("10 GRAPH HALO+MARKERS", Frame10Graph())),
        };

        foreach (var item in specs) {
            SaveFrameBundle(framesDir, item.Key, item.Value.Value);
        }

        // Splash boot-hold sequence sheet: 0/8 through 8/8 (all 9 states at 1x)
        int sCols = 3;
        int sRows = 3;
        int sPad = 10;
        int sLabH = 26;
        int seqW = sCols * W + (sCols + 1) * sPad;
        int seqH = sRows * (H + sLabH) + (sRows + 1) * sPad;
        using (var seq = new Bitmap(seqW, seqH, System.Drawing.Imaging.PixelFormat.Format24bppRgb))
        using (var g = Graphics.FromImage(seq))
        using (var labFont = new Font("Bahnschrift", 14f, System.Drawing.FontStyle.Bold, GraphicsUnit.Pixel))
        using (var borderPen = new System.Drawing.Pen(System.Drawing.Color.Black, 2f)) {
            g.Clear(System.Drawing.Color.White);
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.NearestNeighbor;
            for (int step = 0; step <= 8; step++) {
                int col = step % sCols;
                int row = step / sCols;
                int x = sPad + col * (W + sPad);
                int y = sPad + row * (H + sLabH + sPad);
                using (var rawBmp = BufferToRgbBitmap(Frame00Splash(step))) {
                    g.DrawImage(rawBmp, new Rectangle(x, y, W, H));
                }
                g.DrawRectangle(borderPen, x, y, W, H);
                g.DrawString(string.Format("SPLASH STEP {0}/8 ({1} MS)", step, step * 300), labFont, System.Drawing.Brushes.Black, x + 2, y + H + 5);
            }
            seq.Save(Path.Combine(framesDir, "00-splash-sequence.png"), ImageFormat.Png);
        }

        // Contact sheet: 2 columns x 6 rows at 2x nearest-neighbor (11 frames + 8/8 splash completion card in slot 12)
        var sheetFrames = new List<KeyValuePair<string, bool[]>>();
        foreach (var item in specs) sheetFrames.Add(item.Value);
        sheetFrames.Add(new KeyValuePair<string, bool[]>("00B SPLASH COMPLETE (8/8)", Frame00Splash(8)));

        int cols = 2;
        int rows = 6;
        int cellW = 640;
        int cellH = 480;
        int pad = 12;
        int labelH = 38;
        int sheetW = cols * cellW + (cols + 1) * pad;
        int sheetH = rows * (cellH + labelH) + (rows + 1) * pad;

        using (var sheet = new Bitmap(sheetW, sheetH, System.Drawing.Imaging.PixelFormat.Format24bppRgb))
        using (var g = Graphics.FromImage(sheet))
        using (var labelFont = new Font("Bahnschrift", 18f, System.Drawing.FontStyle.Bold, GraphicsUnit.Pixel))
        using (var borderPen = new System.Drawing.Pen(System.Drawing.Color.Black, 2f)) {
            g.Clear(System.Drawing.Color.White);
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.NearestNeighbor;
            g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.Half;

            for (int i = 0; i < sheetFrames.Count; i++) {
                int col = i % cols;
                int row = i / cols;
                int x = pad + col * (cellW + pad);
                int y = pad + row * (cellH + labelH + pad);

                using (var rawBmp = BufferToRgbBitmap(sheetFrames[i].Value)) {
                    g.DrawImage(rawBmp, new Rectangle(x, y, cellW, cellH));
                }
                g.DrawRectangle(borderPen, x, y, cellW, cellH);
                g.DrawString(sheetFrames[i].Key, labelFont, System.Drawing.Brushes.Black, x + 2, y + cellH + 8);
            }
            sheet.Save(Path.Combine(framesDir, "contact-sheet.png"), ImageFormat.Png);
        }

        // Write SHA256SUMS for every generated file in frames/ except itself
        var files = new List<string>(Directory.GetFiles(framesDir));
        files.Sort(StringComparer.OrdinalIgnoreCase);
        var sums = new StringBuilder();
        foreach (string f in files) {
            string fname = Path.GetFileName(f);
            if (fname == "SHA256SUMS") continue;
            sums.AppendLine(string.Format("{0}  {1}", Sha256Hex(f), fname));
        }
        File.WriteAllText(Path.Combine(framesDir, "SHA256SUMS"), sums.ToString(), new UTF8Encoding(false));
    }
}
'@

Add-Type -TypeDefinition $csharp -ReferencedAssemblies PresentationCore, WindowsBase, System.Drawing

[KelvGenerator]::GenerateIcons($IconsDir)
[KelvGenerator]::GenerateFrames($FramesDir)

Write-Output "Generated icons in $IconsDir and frames in $FramesDir"
