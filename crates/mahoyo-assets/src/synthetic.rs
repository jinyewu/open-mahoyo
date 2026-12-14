use mahoyo_core::{AssetError, AssetId, AssetSource, RgbaImage};
use std::sync::{Arc, OnceLock};

const IDS: [&str; 4] = [
    "bg/starry_mansion",
    "bg/moonlit_hill",
    "char/aoko_01",
    "char/alice_01",
];

#[derive(Debug, Default)]
pub struct SyntheticAssetSource {
    textures: [OnceLock<RgbaImage>; 4],
}

impl SyntheticAssetSource {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AssetSource for SyntheticAssetSource {
    fn exists(&self, id: &AssetId) -> bool {
        IDS.contains(&id.as_str())
    }
    fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
        Ok(self.load_image(id)?.pixels)
    }
    fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
        let i = IDS
            .iter()
            .position(|&name| name == id.as_str())
            .ok_or_else(|| AssetError::NotFound(id.0.clone()))?;
        Ok(self.textures[i]
            .get_or_init(|| match i {
                0 | 1 => landscape(i == 1),
                _ => portrait(i == 2),
            })
            .clone())
    }
}

type Color = [u8; 3];
struct Canvas {
    w: i32,
    h: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self {
            w,
            h,
            pixels: vec![0; (4 * w * h) as usize],
        }
    }
    fn finish(self) -> RgbaImage {
        RgbaImage::new(self.w as u32, self.h as u32, self.pixels).unwrap()
    }
    fn span(&mut self, y: i32, left: i32, right: i32, [r, g, b]: Color) {
        if !(0..self.h).contains(&y) {
            return;
        }
        let row = y * self.w;
        let start = (row + left.clamp(0, self.w)) * 4;
        let end = (row + right.clamp(0, self.w)) * 4;
        if start < end {
            self.pixels[start as usize..end as usize]
                .as_chunks_mut::<4>()
                .0
                .fill([r, g, b, 255]);
        }
    }
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        if w == 1 && (0..self.w).contains(&x) {
            let [r, g, b] = c;
            let pixels = self.pixels.as_chunks_mut::<4>().0;
            for j in y.max(0)..(y + h).min(self.h) {
                pixels[(j * self.w + x) as usize] = [r, g, b, 255];
            }
        } else {
            for j in y..y + h {
                self.span(j, x, x + w, c);
            }
        }
    }
    fn oval(&mut self, x: i32, y: i32, rx: i32, ry: i32, c: Color) {
        for j in -ry..=ry {
            let d = (rx as f32 * (1. - (j as f32 / ry as f32).powi(2)).sqrt()) as i32;
            self.span(y + j, x - d, x + d + 1, c);
        }
    }
    fn polygon(&mut self, points: &[(i32, i32)], c: Color) {
        let mut crossings = Vec::new();
        let top = points.iter().map(|p| p.1).min().unwrap();
        let bottom = points.iter().map(|p| p.1).max().unwrap();
        for y in top..bottom {
            crossings.clear();
            let mut prev = *points.last().unwrap();
            for &(x1, y1) in points {
                let (x0, y0) = prev;
                if (y0 > y) != (y1 > y) {
                    crossings.push(x0 + (x1 - x0) * (y - y0) / (y1 - y0));
                }
                prev = (x1, y1);
            }
            crossings.sort_unstable();
            for pair in crossings.as_chunks::<2>().0 {
                self.span(y, pair[0], pair[1], c);
            }
        }
    }
    fn star(&mut self, x: i32, y: i32, r: i32, c: Color) {
        self.polygon(
            &[
                (x, y - 2 * r),
                (x + 1, y - 1),
                (x + r, y),
                (x + 1, y + 1),
                (x, y + 2 * r),
                (x - 1, y + 1),
                (x - r, y),
                (x - 1, y - 1),
            ],
            c,
        );
    }
}

fn landscape(hill: bool) -> RgbaImage {
    let mut sky = Canvas::new(1920, 1080);
    let (mx, my, r) = if hill {
        (1450, 305, 117)
    } else {
        (505, 268, 77)
    };
    // Horizon light and two concentric lunar halos.
    for (y, row) in sky
        .pixels
        .as_chunks_mut::<{ 1920 * 4 }>()
        .0
        .iter_mut()
        .enumerate()
    {
        let t = (y as f32 / 760.).min(1.);
        let [red, green, blue] = if hill {
            [9. + 58. * t, 18. + 114. * t, 51. + 118. * t]
        } else {
            [9. + 107. * t * t, 13. + 83. * t, 43. + 119. * t]
        };
        let dy = y as f32 - my as f32;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let dx = x as f32 - mx as f32;
            let d = (dx * dx + dy * dy) / (r * r) as f32;
            let glow = 65. / (1. + d * 0.21) + 31. / (1. + d * 0.03);
            *pixel = [
                (red + glow) as u8,
                (green + glow) as u8,
                (blue + glow) as u8,
                255,
            ];
        }
    }
    let mut seed = 2917u32;
    let mut rand = |max: i32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as i32 % max
    };
    for _ in 0..1480 {
        let (x, y) = (rand(1920), rand(700));
        let b = rand(135) as u8;
        sky.rect(x, y, 2, 2, [68 + b, 90 + b, 120 + b]);
        if b > 130 {
            sky.star(x, y, rand(5) + 2, [225, 242, 255]);
        }
    }
    sky.oval(mx, my, r, r, [237, 248, 251]);
    for _ in 0..38 {
        let (x, y) = (rand(2 * r) - r, rand(2 * r) - r);
        if x * x + y * y < (r - 20) * (r - 20) {
            sky.oval(mx + x, my + y, rand(14) + 3, rand(9) + 3, [221, 238, 247]);
        }
    }
    for (i, c) in [[59, 78, 132], [39, 55, 102], [20, 33, 68]]
        .into_iter()
        .enumerate()
    {
        let mut y = 590 + i as i32 * 70;
        for x in 0..1920 {
            let wave = (x as f32 * 0.005 + i as f32 * 4.).sin();
            let top = y + (wave * 52.) as i32;
            sky.rect(x, top, 1, 860 - top, c);
            y = (y + rand(5) - 2).clamp(570 + i as i32 * 63, 640 + i as i32 * 63);
        }
    }
    let ink = [10, 16, 39];
    if hill {
        // A distant town and its reflection below the ridge.
        for _ in 0..270 {
            let x = rand(1920);
            let y = 705 + rand(68);
            sky.rect(x, y, rand(6) + 1, 2, [255, 212, 149]);
        }
        for j in 0..120 {
            sky.span(780 + j, 0, 1920, [34, 61, 99]);
            for _ in 0..4 {
                let x = mx + rand(246) - 123;
                sky.span(780 + j, x, x + rand(60), [120, 180, 202]);
            }
        }
    } else {
        let slate = [22, 26, 59];
        for (x, w, y, peak) in [
            (1040, 600, 562, 478),
            (1020, 146, 510, 336),
            (1490, 147, 481, 291),
            (1220, 208, 538, 406),
        ] {
            sky.rect(x, y, w, 264, ink);
            sky.polygon(&[(x - 18, y), (x + w / 2, peak), (x + w + 18, y)], slate);
            sky.rect(x + w / 2, peak - 36, 3, 39, ink);
            sky.rect(x - 8, y, w + 16, 8, [55, 57, 97]);
            for j in 0..3 {
                for k in 0..w / 47 {
                    let left = x + 17 + k * 47;
                    let top = y + 26 + j * 67;
                    let light = if rand(5) == 0 {
                        [252, 192, 123]
                    } else {
                        [45, 51, 88]
                    };
                    sky.oval(left + 9, top, 9, 12, light);
                    sky.rect(left, top, 19, 29, light);
                    sky.rect(left + 8, top - 12, 3, 42, ink);
                    sky.rect(left, top + 5, 19, 3, ink);
                }
            }
        }
    }
    let ridge = |x: i32| if hill { 720 + x / 8 } else { 827 - x / 13 };
    for x in 0..1920 {
        sky.rect(x, ridge(x) - rand(5), 1, 500, ink);
    }
    for _ in 0..65 {
        let x = if rand(2) == 1 {
            rand(415)
        } else {
            1920 - rand(287)
        };
        let y = ridge(x);
        let h = rand(300) + 80;
        for j in 0..5 {
            let top = y - h + j * h / 7;
            let w = (4 + j) * h / 48;
            sky.polygon(
                &[(x, top), (x - w, top + h / 2), (x + w, top + h / 2)],
                [7, 12, 30],
            );
        }
    }
    for _ in 0..145 {
        let x = rand(1920);
        sky.star(x, ridge(x) + rand(260) - 105, rand(3) + 1, [242, 187, 122]);
    }
    sky.finish()
}

// Two original masked night couriers. The resource names are host-facing aliases.
fn portrait(ember: bool) -> RgbaImage {
    let mut p = Canvas::new(680, 960);
    let ink = [12, 15, 35];
    let (rim, mid, dark) = if ember {
        ([255, 166, 106], [177, 57, 61], [75, 28, 50])
    } else {
        ([142, 219, 247], [59, 93, 162], [27, 39, 87])
    };
    if ember {
        p.polygon(
            &[
                (350, 118),
                (218, 124),
                (184, 251),
                (134, 335),
                (20, 369),
                (112, 388),
                (8, 492),
                (190, 428),
                (98, 557),
                (259, 479),
            ],
            mid,
        );
        p.polygon(
            &[
                (288, 137),
                (194, 337),
                (68, 374),
                (218, 355),
                (101, 468),
                (309, 359),
            ],
            dark,
        );
    }
    p.oval(334, 187, 119, 137, rim);
    p.oval(330, 192, 118, 136, dark);
    p.polygon(
        &[
            (319, 135),
            (419, 148),
            (437, 210),
            (470, 238),
            (445, 245),
            (429, 293),
            (385, 305),
            (399, 386),
            (273, 363),
            (289, 270),
        ],
        ink,
    );
    p.polygon(
        &[(328, 182), (436, 178), (463, 222), (402, 210), (358, 236)],
        rim,
    );
    p.polygon(&[(390, 201), (430, 190), (414, 204)], ink);
    if !ember {
        p.polygon(
            &[
                (81, 185),
                (206, 123),
                (251, 15),
                (408, 43),
                (456, 112),
                (594, 141),
                (430, 175),
                (208, 208),
            ],
            mid,
        );
        p.polygon(
            &[
                (89, 185),
                (212, 123),
                (253, 20),
                (399, 46),
                (439, 110),
                (262, 155),
                (543, 143),
                (370, 173),
            ],
            ink,
        );
        p.polygon(&[(211, 122), (439, 94), (448, 110), (206, 145)], rim);
    } else {
        p.polygon(
            &[
                (213, 180),
                (224, 96),
                (309, 46),
                (422, 77),
                (477, 160),
                (416, 128),
                (432, 170),
                (356, 137),
                (286, 236),
            ],
            mid,
        );
        p.polygon(
            &[(229, 142), (260, 80), (322, 48), (390, 64), (310, 66)],
            rim,
        );
    }
    p.polygon(
        &[
            (270, 308),
            (404, 318),
            (521, 390),
            (545, 546),
            (488, 652),
            (622, 960),
            (65, 960),
            (194, 646),
            (144, 515),
            (163, 393),
        ],
        rim,
    );
    p.polygon(
        &[
            (270, 308),
            (402, 320),
            (514, 394),
            (540, 546),
            (483, 652),
            (614, 960),
            (65, 960),
            (194, 646),
            (144, 515),
            (163, 393),
        ],
        ink,
    );
    p.polygon(
        &[(245, 361), (198, 609), (100, 960), (342, 960), (371, 478)],
        dark,
    );
    p.polygon(
        &[(379, 373), (504, 400), (529, 547), (473, 643), (450, 550)],
        dark,
    );
    p.polygon(
        &[
            (254, 332),
            (151, 379),
            (96, 557),
            (32, 748),
            (217, 623),
            (353, 407),
        ],
        mid,
    );
    p.polygon(
        &[
            (244, 359),
            (160, 385),
            (117, 573),
            (41, 734),
            (227, 557),
            (352, 400),
        ],
        dark,
    );
    p.polygon(
        &[
            (229, 281),
            (398, 335),
            (460, 297),
            (420, 416),
            (359, 453),
            (245, 376),
        ],
        mid,
    );
    p.polygon(&[(230, 285), (393, 354), (453, 308), (390, 383)], rim);
    p.polygon(&[(352, 438), (363, 472), (351, 496), (339, 469)], rim);
    p.rect(349, 489, 2, 168, rim);
    p.oval(350, 663, 34, 34, rim);
    p.oval(350, 663, 30, 30, ink);
    p.star(350, 663, 14, rim);
    for j in 0..6 {
        p.star(162 + j * 17, 550 - j * 28, 4, rim);
    }
    if !ember {
        // The couriers face each other when placed side by side.
        for row in p.pixels.as_chunks_mut::<{ 680 * 4 }>().0 {
            row.as_chunks_mut::<4>().0.reverse();
        }
    }
    p.finish()
}
