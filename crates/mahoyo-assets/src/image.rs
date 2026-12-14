use super::decode_error;
use mahoyo_core::{AssetError, FontAtlasData, GlyphEntry, RgbaImage};

pub fn is_image(name: &str) -> bool {
    matches!(
        name.rsplit_once('.'),
        Some((_, "cbg" | "mzp" | "mzx" | "mzx0" | "hep"))
    )
}

pub fn decode(data: &[u8]) -> Result<RgbaImage, AssetError> {
    if data.starts_with(hunex_cbg::MAGIC) {
        let img = hunex_cbg::decode(data).map_err(decode_error)?;
        return RgbaImage::new(img.header.width as u32, img.header.height as u32, img.rgba);
    }
    if data.starts_with(hunex_mzp::MAGIC) {
        let container = hunex_mzp::parse(data).map_err(decode_error)?;
        return super::tiles::decode(&container.entries);
    }
    if hunex_mzx::is_mzx0(data) {
        return hep(&hunex_mzx::decompress(data).map_err(decode_error)?);
    }
    hep(data)
}

// A standalone HEP tile has no MZP layout. The indices precede the 256 RGBA entries.
fn hep(data: &[u8]) -> Result<RgbaImage, AssetError> {
    use hunex_image::{HEP_HEADER, MAX_CANVAS_PIXELS, PALETTE_BYTES};
    if !data.starts_with(b"HEP\0") || data.len() < HEP_HEADER + PALETTE_BYTES {
        return Err(decode_error("invalid image header"));
    }
    let word = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (w, h) = (word(20), word(24));
    let (indices, palette) = data[HEP_HEADER..].split_at(data.len() - HEP_HEADER - PALETTE_BYTES);
    if word(4) as usize != data.len()
        || indices.is_empty()
        || indices.len() > MAX_CANVAS_PIXELS
        || w as usize * h as usize != indices.len()
    {
        return Err(decode_error("invalid HEP dimensions or length"));
    }
    let mut rgba = Vec::with_capacity(indices.len() * 4);
    for &index in indices {
        let at = index as usize * 4;
        rgba.extend_from_slice(&palette[at..at + 3]);
        rgba.push(hunex_image::decode_alpha(palette[at + 3] & 127));
    }
    RgbaImage::new(w, h, rgba)
}

pub fn font_page(
    table: &hunex_ccit::Table,
    atlas: RgbaImage,
    page: u32,
) -> Result<FontAtlasData, AssetError> {
    let mut glyphs = Vec::new();
    for glyph in table.glyphs() {
        // Steam uses index cells even where the stored x coordinate disagrees.
        let cell = hunex_ccit::cell_of(glyph.record.index);
        if cell.page != page {
            continue;
        }
        let c = hunex_ccit::char_of(glyph.record.code)
            .ok_or_else(|| decode_error("invalid CCIT character"))?;
        let (w, h) = glyph
            .coord
            .map_or((hunex_ccit::CELL_SIZE, hunex_ccit::CELL_SIZE), |r| {
                (r.width, r.height)
            });
        if w > atlas.width.saturating_sub(cell.x) || h > atlas.height.saturating_sub(cell.y) {
            return Err(decode_error("glyph outside atlas"));
        }
        glyphs.push(GlyphEntry {
            codepoint: c as u32,
            x: cell.x as u16,
            y: cell.y as u16,
            width: w as u16,
            height: h as u16,
            advance: w as u16,
        });
    }
    Ok(FontAtlasData { glyphs, atlas })
}

// Native expression patches use nonzero alpha as a replacement key, not source-over.
pub fn apply_patch(base: &mut RgbaImage, patch: &RgbaImage) {
    let pixels = std::sync::Arc::make_mut(&mut base.pixels);
    for (dest, src) in pixels
        .chunks_mut(base.width as usize * 4)
        .zip(patch.pixels.chunks(patch.width as usize * 4))
    {
        for (to, from) in dest
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            if from[3] != 0 {
                *to = *from;
            }
        }
    }
}
