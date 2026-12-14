//! MZP storage tiles overlap at their edges. Compact the decoded storage
//! canvas in place, and handle the Steam modes outside hunex_image's atlas path.
use super::decode_error;
use mahoyo_core::{AssetError, RgbaImage};

pub struct Grid {
    width: usize,
    height: usize,
    tw: usize,
    th: usize,
    nx: usize,
    ny: usize,
    border: usize,
}
impl Grid {
    pub fn parse(header: &[u8]) -> Result<Self, AssetError> {
        if header.len() < 16 {
            return Err(decode_error("short MZP descriptor"));
        }
        let [width, height, tw, th, nx, ny] =
            [0, 2, 4, 6, 8, 10].map(|i| u16::from_le_bytes([header[i], header[i + 1]]) as usize);
        let border = header[15] as usize;
        if nx == 0
            || ny == 0
            || tw.min(th) <= 2 * border
            || width <= tw * (nx - 1) + if nx > 1 { border } else { 0 }
            || height <= th * (ny - 1) + if ny > 1 { border } else { 0 }
            || width > tw * nx
            || height > th * ny
            || width * height > hunex_image::MAX_CANVAS_PIXELS
        {
            return Err(decode_error("invalid MZP grid"));
        }
        Ok(Self {
            width,
            height,
            tw,
            th,
            nx,
            ny,
            border,
        })
    }
    pub fn canvas(&self) -> [u32; 2] {
        [
            (self.width - 2 * self.border * (self.nx - 1)) as u32,
            (self.height - 2 * self.border * (self.ny - 1)) as u32,
        ]
    }
    fn compact(&self, mut rgba: Vec<u8>) -> Result<RgbaImage, AssetError> {
        let [w, h] = self.canvas();
        if self.border != 0 {
            let mut dst = 0;
            for y in 0..self.height {
                if (y >= self.th && y % self.th < self.border)
                    || (y / self.th + 1 < self.ny && y % self.th >= self.th - self.border)
                {
                    continue;
                }
                for x in 0..self.nx {
                    let left = x * self.tw + if x == 0 { 0 } else { self.border };
                    let right = if x + 1 == self.nx {
                        self.width
                    } else {
                        (x + 1) * self.tw - self.border
                    };
                    let from = (y * self.width + left) * 4;
                    let count = (right - left) * 4;
                    rgba.copy_within(from..from + count, dst);
                    dst += count;
                }
            }
            rgba.truncate(dst);
        }
        RgbaImage::new(w, h, rgba)
    }
}

pub fn decode(entries: &[&[u8]]) -> Result<RgbaImage, AssetError> {
    let (header, tiles) = entries
        .split_first()
        .ok_or_else(|| decode_error("empty MZP"))?;
    let grid = Grid::parse(header)?;
    let Grid {
        width,
        height,
        tw,
        th,
        nx,
        ny,
        ..
    } = grid;
    if tiles.len() != nx * ny {
        return Err(decode_error("MZP tile count"));
    }
    let kind = header[12];
    if kind == hunex_image::BITMAP_TYPE
        || (kind == 1 && tiles.len() == 1 && tw == width && th == height)
    {
        let img = hunex_image::decode(entries).map_err(decode_error)?;
        return grid.compact(img.rgba);
    }
    let indexed = match (kind, header[14]) {
        (1, 1 | 0x11 | 0x91) if header.len() >= 1040 => true,
        (0x0b, 0x14) => false,
        _ => return Err(decode_error("unsupported MZP color mode")),
    };
    let count = tw * th;
    let size = count * if indexed { 1 } else { 4 };
    let mut rgba = vec![0; 4 * width * height];
    for (i, stream) in tiles.iter().enumerate() {
        let raw = hunex_mzx::decompress_within(stream, size.min(hunex_mzx::MAX_DECOMPRESSED))
            .map_err(decode_error)?;
        if raw.len() != size {
            return Err(decode_error("invalid MZP tile length"));
        }
        let (x, y) = (i % nx * tw, i / nx * th);
        for row in 0..th.min(height - y) {
            for col in 0..tw.min(width - x) {
                let p = row * tw + col;
                let color = if indexed {
                    let mut slot = raw[p] as usize;
                    if header[14] != 1 {
                        slot = (slot & 0xe7) | ((slot & 8) << 1) | ((slot & 16) >> 1);
                    }
                    let k = 16 + slot * 4;
                    [
                        header[k],
                        header[k + 1],
                        header[k + 2],
                        hunex_image::decode_alpha(header[k + 3]),
                    ]
                } else {
                    // RGB565 high bits, a separate plane of low bits, then alpha.
                    let [lo, hi] = [raw[p * 2], raw[p * 2 + 1]];
                    let fine = raw[2 * count + p];
                    [
                        (hi & 0xf8) | (fine >> 5),
                        ((hi << 5) | (lo >> 3)) & 0xfc | ((fine >> 3) & 3),
                        (lo << 3) | (fine & 7),
                        raw[3 * count + p],
                    ]
                };
                let at = ((y + row) * width + x + col) * 4;
                rgba[at..at + 4].copy_from_slice(&color);
            }
        }
    }
    grid.compact(rgba)
}
