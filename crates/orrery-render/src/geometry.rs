//! Pure, GPU-free geometry: 16:9 letterbox viewport, window→logical mapping,
//! layer quad transforms and draw ordering. Fully unit tested.

use orrery_core::{LOGICAL_HEIGHT, LOGICAL_WIDTH, Layer, Transform2D};

pub const LOGICAL_W: f32 = LOGICAL_WIDTH as f32;
pub const LOGICAL_H: f32 = LOGICAL_HEIGHT as f32;

/// Letterboxed/pillarboxed region of the window (physical pixels) that shows the
/// 1920x1080 logical canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Viewport {
    /// Largest centered 16:9 rect that fits in a `win_w x win_h` physical surface.
    pub fn letterbox(win_w: u32, win_h: u32) -> Self {
        let (ww, wh) = (win_w.max(1) as f32, win_h.max(1) as f32);
        let scale = (ww / LOGICAL_W).min(wh / LOGICAL_H);
        let width = (LOGICAL_W * scale).round().clamp(1.0, ww);
        let height = (LOGICAL_H * scale).round().clamp(1.0, wh);
        Self {
            x: ((ww - width) * 0.5).floor(),
            y: ((wh - height) * 0.5).floor(),
            width,
            height,
        }
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.width / LOGICAL_W
    }

    /// Maps a physical window point to logical canvas coords; `None` if it lies in the bars.
    pub fn window_to_logical(&self, px: f64, py: f64) -> Option<(f32, f32)> {
        let (lx, ly) = self.window_to_logical_unclamped(px, py);
        ((0.0..LOGICAL_W).contains(&lx) && (0.0..LOGICAL_H).contains(&ly)).then_some((lx, ly))
    }

    pub fn window_to_logical_unclamped(&self, px: f64, py: f64) -> (f32, f32) {
        let lx = (px as f32 - self.x) / self.width * LOGICAL_W;
        let ly = (py as f32 - self.y) / self.height * LOGICAL_H;
        (lx, ly)
    }

    pub fn logical_to_window(&self, lx: f32, ly: f32) -> (f32, f32) {
        (
            self.x + lx / LOGICAL_W * self.width,
            self.y + ly / LOGICAL_H * self.height,
        )
    }

    /// Integer scissor rect `(x, y, w, h)` clamped to the surface.
    pub fn scissor(&self, win_w: u32, win_h: u32) -> (u32, u32, u32, u32) {
        let x = (self.x.max(0.0) as u32).min(win_w.saturating_sub(1));
        let y = (self.y.max(0.0) as u32).min(win_h.saturating_sub(1));
        let w = (self.width as u32).clamp(1, win_w.saturating_sub(x).max(1));
        let h = (self.height as u32).clamp(1, win_h.saturating_sub(y).max(1));
        (x, y, w, h)
    }
}

/// Corners (TL, TR, BR, BL) in logical pixels of a `tex_w x tex_h` image placed by `t`.
///
/// The anchor point (normalized within the image) is placed at `(t.x, t.y)`; scaling and
/// rotation (clockwise for positive angles, since +Y is down) happen around the anchor.
pub fn quad_corners(t: &Transform2D, tex_w: f32, tex_h: f32) -> [[f32; 2]; 4] {
    let (sin, cos) = t.rotation_rad.sin_cos();
    let local = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    local.map(|[u, v]| {
        let lx = (u - t.anchor_x) * tex_w * t.scale_x;
        let ly = (v - t.anchor_y) * tex_h * t.scale_y;
        [t.x + lx * cos - ly * sin, t.y + lx * sin + ly * cos]
    })
}

/// Visible layers sorted by ascending `z`, ties broken by `LayerId`.
pub fn draw_order(layers: &[Layer]) -> Vec<&Layer> {
    let mut v: Vec<&Layer> = layers
        .iter()
        .filter(|l| l.visible && l.opacity > 0.0)
        .collect();
    v.sort_by_key(|l| (l.z, l.id));
    v
}

/// sRGB-encoded channel → linear (for colors fed to an sRGB render target).
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_core::{AssetId, BlendMode, ColorRgba, LayerId};

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn letterbox_exact_16_9() {
        let v = Viewport::letterbox(3840, 2160);
        assert_eq!(
            v,
            Viewport {
                x: 0.0,
                y: 0.0,
                width: 3840.0,
                height: 2160.0
            }
        );
        assert!(approx(v.scale(), 2.0));
    }

    #[test]
    fn letterbox_wide_window_pillarboxes() {
        // 21:9-ish window → bars left/right.
        let v = Viewport::letterbox(2560, 1080);
        assert_eq!(v.height, 1080.0);
        assert_eq!(v.width, 1920.0);
        assert_eq!(v.x, 320.0);
        assert_eq!(v.y, 0.0);
    }

    #[test]
    fn letterbox_tall_window_letterboxes() {
        // 4:3 Retina window (MacBook-ish) → bars top/bottom.
        let v = Viewport::letterbox(2048, 1536);
        assert_eq!(v.width, 2048.0);
        assert_eq!(v.height, 1152.0);
        assert_eq!(v.x, 0.0);
        assert_eq!(v.y, 192.0);
    }

    #[test]
    fn letterbox_degenerate_sizes_do_not_panic() {
        let v = Viewport::letterbox(0, 0);
        assert!(v.width >= 1.0 && v.height >= 1.0);
        let (_, _, w, h) = v.scissor(0, 0);
        assert!(w >= 1 && h >= 1);
    }

    #[test]
    fn window_point_maps_to_logical_and_back() {
        let v = Viewport::letterbox(2560, 1600); // 16:10 Retina
        // Center of window → center of canvas.
        let (lx, ly) = v.window_to_logical(1280.0, 800.0).unwrap();
        assert!(approx(lx, 960.0) && approx(ly, 540.0));
        // Viewport corners.
        let (lx, ly) = v.window_to_logical(v.x as f64, v.y as f64).unwrap();
        assert!(approx(lx, 0.0) && approx(ly, 0.0));
        let (wx, wy) = v.logical_to_window(1920.0, 1080.0);
        assert!(approx(wx, v.x + v.width) && approx(wy, v.y + v.height));
        // Round trip.
        let (wx, wy) = v.logical_to_window(123.0, 456.0);
        let (lx, ly) = v.window_to_logical(wx as f64, wy as f64).unwrap();
        assert!(approx(lx, 123.0) && approx(ly, 456.0));
    }

    #[test]
    fn clicks_in_bars_are_rejected() {
        let v = Viewport::letterbox(2560, 1600); // bars at top/bottom (y < 80)
        assert!(v.y > 0.0);
        assert!(v.window_to_logical(100.0, 10.0).is_none());
        assert!(v.window_to_logical(100.0, 1599.0).is_none());
        let v = Viewport::letterbox(3000, 1080); // pillarbox
        assert!(v.window_to_logical(5.0, 500.0).is_none());
        assert!(v.window_to_logical(1500.0, 500.0).is_some());
    }

    #[test]
    fn quad_identity_transform() {
        let c = quad_corners(&Transform2D::default(), 100.0, 50.0);
        assert_eq!(c, [[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]]);
    }

    #[test]
    fn quad_anchor_scale_rotation() {
        let t = Transform2D {
            x: 960.0,
            y: 540.0,
            scale_x: 2.0,
            scale_y: 2.0,
            rotation_rad: std::f32::consts::FRAC_PI_2,
            anchor_x: 0.5,
            anchor_y: 0.5,
        };
        let c = quad_corners(&t, 100.0, 50.0);
        // TL local (-100, -50) rotated 90° clockwise (y-down) → (50, -100).
        assert!(approx(c[0][0], 1010.0) && approx(c[0][1], 440.0));
        // Center stays at anchor position.
        let cx = c.iter().map(|p| p[0]).sum::<f32>() / 4.0;
        let cy = c.iter().map(|p| p[1]).sum::<f32>() / 4.0;
        assert!(approx(cx, 960.0) && approx(cy, 540.0));
    }

    #[test]
    fn draw_order_sorts_by_z_then_id_and_skips_hidden() {
        let mk = |id, z, visible| Layer {
            id: LayerId(id),
            texture: AssetId::new("x"),
            z,
            transform: Transform2D::default(),
            opacity: 1.0,
            tint: ColorRgba::WHITE,
            blend: BlendMode::Normal,
            visible,
            uv_rect: None,
        };
        let layers = vec![
            mk(5, 10, true),
            mk(2, 0, true),
            mk(1, 10, true),
            mk(9, -3, false),
        ];
        let ids: Vec<u32> = draw_order(&layers).iter().map(|l| l.id.0).collect();
        assert_eq!(ids, vec![2, 1, 5]);
    }

    #[test]
    fn srgb_linear_endpoints() {
        assert!(approx(srgb_to_linear(0.0), 0.0));
        assert!(approx(srgb_to_linear(1.0), 1.0));
        assert!(approx(srgb_to_linear(0.5), 0.214));
    }
}
