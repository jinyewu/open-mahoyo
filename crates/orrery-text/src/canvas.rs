//! Software RGBA8 canvas (straight alpha, sRGB) with anti-aliased UI primitives.

use orrery_core::RgbaImage;

/// 8-bit sRGB color with straight alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Self::new(
            l(self.r, other.r),
            l(self.g, other.g),
            l(self.b, other.b),
            l(self.a, other.a),
        )
    }
}

/// Axis-aligned rectangle in canvas (logical) pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn inset(&self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// Signed distance from `(px, py)` to a rounded rectangle (negative inside).
fn rounded_rect_sdf(r: &Rect, radius: f32, px: f32, py: f32) -> f32 {
    let (cx, cy) = r.center();
    let radius = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
    let qx = (px - cx).abs() - (r.w * 0.5 - radius);
    let qy = (py - cy).abs() - (r.h * 0.5 - radius);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) - radius
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8, row-major, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    pub fn copy_from(&mut self, other: &Canvas) {
        debug_assert_eq!((self.width, self.height), (other.width, other.height));
        self.pixels.copy_from_slice(&other.pixels);
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ]
    }

    pub fn to_image(&self) -> RgbaImage {
        RgbaImage::new(self.width, self.height, self.pixels.clone())
            .expect("canvas buffer always matches its dimensions")
    }

    /// Source-over blend of `color` with extra `coverage` in `[0, 1]` (straight alpha).
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: Rgba8, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let sa = color.a as f32 / 255.0 * coverage.clamp(0.0, 1.0);
        if sa <= 0.0 {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let p = &mut self.pixels[i..i + 4];
        let da = p[3] as f32 / 255.0;
        let oa = sa + da * (1.0 - sa);
        let mix = |s: u8, d: u8| {
            ((s as f32 * sa + d as f32 * da * (1.0 - sa)) / oa)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        p[0] = mix(color.r, p[0]);
        p[1] = mix(color.g, p[1]);
        p[2] = mix(color.b, p[2]);
        p[3] = (oa * 255.0).round() as u8;
    }

    /// Iterates integer pixels covering `r` expanded by `pad`, clipped to the canvas.
    fn bounds(&self, r: &Rect, pad: f32) -> (i32, i32, i32, i32) {
        let x0 = ((r.x - pad).floor() as i32).max(0);
        let y0 = ((r.y - pad).floor() as i32).max(0);
        let x1 = ((r.x + r.w + pad).ceil() as i32).min(self.width as i32);
        let y1 = ((r.y + r.h + pad).ceil() as i32).min(self.height as i32);
        (x0, y0, x1, y1)
    }

    pub fn fill_rect(&mut self, r: Rect, color: Rgba8) {
        let (x0, y0, x1, y1) = self.bounds(&r, 0.0);
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend(x, y, color, 1.0);
            }
        }
    }

    /// Anti-aliased rounded rectangle with a vertical gradient `top → bottom`.
    pub fn fill_rounded_rect(&mut self, r: Rect, radius: f32, top: Rgba8, bottom: Rgba8) {
        let (x0, y0, x1, y1) = self.bounds(&r, 1.0);
        for y in y0..y1 {
            let t = ((y as f32 + 0.5 - r.y) / r.h.max(1.0)).clamp(0.0, 1.0);
            let color = top.lerp(bottom, t);
            for x in x0..x1 {
                let d = rounded_rect_sdf(&r, radius, x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    /// Anti-aliased rounded-rectangle outline of `width` drawn just inside `r`.
    pub fn stroke_rounded_rect(&mut self, r: Rect, radius: f32, width: f32, color: Rgba8) {
        let (x0, y0, x1, y1) = self.bounds(&r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = rounded_rect_sdf(&r, radius, x as f32 + 0.5, y as f32 + 0.5);
                if d < -width - 1.0 {
                    continue;
                }
                let cov = (0.5 - d).clamp(0.0, 1.0) - (0.5 - (d + width)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    /// Soft glow / drop shadow around a rounded rect, fading out over `spread` pixels.
    pub fn soft_glow(&mut self, r: Rect, radius: f32, spread: f32, color: Rgba8) {
        let (x0, y0, x1, y1) = self.bounds(&r, spread + 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = rounded_rect_sdf(&r, radius, x as f32 + 0.5, y as f32 + 0.5);
                let t = (1.0 - d.max(0.0) / spread.max(1.0)).clamp(0.0, 1.0);
                if t > 0.0 {
                    self.blend(x, y, color, t * t);
                }
            }
        }
    }

    /// Filled anti-aliased diamond (rotated square) centered at `(cx, cy)`.
    pub fn fill_diamond(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba8) {
        let r = Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
        let (x0, y0, x1, y1) = self.bounds(&r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - cx).abs() + (y as f32 + 0.5 - cy).abs() - radius)
                    / std::f32::consts::SQRT_2;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    /// Four-point star sparkle: soft core plus thin fading cross arms.
    pub fn sparkle(&mut self, cx: f32, cy: f32, size: f32, color: Rgba8) {
        let r = Rect::new(cx - size, cy - size, size * 2.0, size * 2.0);
        let (x0, y0, x1, y1) = self.bounds(&r, 1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let dx = (x as f32 + 0.5 - cx).abs();
                let dy = (y as f32 + 0.5 - cy).abs();
                let core = (1.0 - dx.hypot(dy) / (size * 0.35)).max(0.0);
                let arm_h = (1.0 - dy / 1.3).max(0.0) * (1.0 - dx / size).max(0.0).powf(1.5);
                let arm_v = (1.0 - dx / 1.3).max(0.0) * (1.0 - dy / size).max(0.0).powf(1.5);
                let cov = core.max(arm_h).max(arm_v);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    /// Horizontal hairline that fades out toward both ends.
    pub fn fade_line(&mut self, x: f32, y: f32, w: f32, thickness: f32, color: Rgba8) {
        let r = Rect::new(x, y, w, thickness);
        let (x0, y0, x1, y1) = self.bounds(&r, 0.0);
        for py in y0..y1 {
            for px in x0..x1 {
                let t = ((px as f32 + 0.5 - x) / w).clamp(0.0, 1.0);
                let edge = (t.min(1.0 - t) * 4.0).min(1.0);
                self.blend(px, py, color, edge);
            }
        }
    }

    /// Blends an 8-bit coverage mask (e.g. a rasterized glyph) with `color` at `(x, y)`.
    pub fn draw_mask(&mut self, mask: &[u8], mw: usize, mh: usize, x: i32, y: i32, color: Rgba8) {
        for my in 0..mh {
            for mx in 0..mw {
                let c = mask[my * mw + mx];
                if c != 0 {
                    self.blend(x + mx as i32, y + my as i32, color, c as f32 / 255.0);
                }
            }
        }
    }

    /// Blends a sub-rectangle of an RGBA image at `(dx, dy)`, multiplying by `tint`.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgba(
        &mut self,
        src: &RgbaImage,
        sx: u32,
        sy: u32,
        sw: u32,
        sh: u32,
        dx: i32,
        dy: i32,
        tint: Rgba8,
    ) {
        let sw = sw.min(src.width.saturating_sub(sx));
        let sh = sh.min(src.height.saturating_sub(sy));
        let m = |a: u8, b: u8| ((a as u16 * b as u16 + 127) / 255) as u8;
        for y in 0..sh {
            for x in 0..sw {
                let i = (((sy + y) * src.width + sx + x) * 4) as usize;
                let p = &src.pixels[i..i + 4];
                if p[3] == 0 {
                    continue;
                }
                let c = Rgba8::new(
                    m(p[0], tint.r),
                    m(p[1], tint.g),
                    m(p[2], tint.b),
                    m(p[3], tint.a),
                );
                self.blend(dx + x as i32, dy + y as i32, c, 1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_over_transparent_keeps_straight_color() {
        let mut c = Canvas::new(2, 1);
        c.blend(0, 0, Rgba8::new(200, 100, 50, 128), 1.0);
        assert_eq!(c.pixel(0, 0), [200, 100, 50, 128]);
        // Out-of-bounds writes are ignored.
        c.blend(-1, 0, Rgba8::WHITE, 1.0);
        c.blend(5, 5, Rgba8::WHITE, 1.0);
    }

    #[test]
    fn blend_half_white_over_opaque_black() {
        let mut c = Canvas::new(1, 1);
        c.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Rgba8::new(0, 0, 0, 255));
        c.blend(0, 0, Rgba8::WHITE, 0.5);
        let p = c.pixel(0, 0);
        assert!((127..=129).contains(&p[0]) && p[3] == 255);
    }

    #[test]
    fn rounded_rect_fills_inside_and_rounds_corners() {
        let mut c = Canvas::new(40, 40);
        let r = Rect::new(0.0, 0.0, 40.0, 40.0);
        c.fill_rounded_rect(r, 12.0, Rgba8::WHITE, Rgba8::WHITE);
        assert_eq!(c.pixel(20, 20)[3], 255);
        assert_eq!(c.pixel(0, 0)[3], 0, "corner is cut by the radius");
        assert_eq!(c.pixel(20, 0)[3], 255, "edge midpoint is filled");
    }

    #[test]
    fn stroke_only_touches_border_band() {
        let mut c = Canvas::new(40, 40);
        c.stroke_rounded_rect(Rect::new(0.0, 0.0, 40.0, 40.0), 4.0, 2.0, Rgba8::WHITE);
        assert!(c.pixel(20, 0)[3] > 200);
        assert_eq!(c.pixel(20, 20)[3], 0);
    }

    #[test]
    fn gradient_interpolates_top_to_bottom() {
        let mut c = Canvas::new(4, 100);
        c.fill_rounded_rect(
            Rect::new(0.0, 0.0, 4.0, 100.0),
            0.0,
            Rgba8::new(0, 0, 0, 255),
            Rgba8::new(200, 200, 200, 255),
        );
        assert!(c.pixel(1, 2)[0] < 20);
        assert!(c.pixel(1, 97)[0] > 180);
    }
}
