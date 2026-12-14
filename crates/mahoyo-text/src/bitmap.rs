//! `.ccit` bitmap glyph atlas rendering (original HuneX fonts via [`FontAtlasData`]).

use crate::canvas::{Canvas, Rect, Rgba8};
use crate::layout::wrap_lines;
use mahoyo_core::{FontAtlasData, GlyphEntry, RgbaImage};
use std::collections::HashMap;
use tracing::warn;

/// Codepoint-indexed bitmap font backed by an RGBA atlas.
#[derive(Debug, Clone)]
pub struct BitmapFont {
    atlas: RgbaImage,
    glyphs: HashMap<u32, GlyphEntry>,
    line_height: u32,
    fallback: Option<GlyphEntry>,
}

impl BitmapFont {
    /// Indexes the atlas, dropping glyph entries whose rects fall outside the atlas.
    pub fn new(data: FontAtlasData) -> Self {
        let FontAtlasData { glyphs, atlas } = data;
        let mut map = HashMap::with_capacity(glyphs.len());
        let mut dropped = 0usize;
        for g in glyphs {
            let fits = g.x as u32 + g.width as u32 <= atlas.width
                && g.y as u32 + g.height as u32 <= atlas.height;
            if fits {
                map.insert(g.codepoint, g);
            } else {
                dropped += 1;
            }
        }
        if dropped > 0 {
            warn!(dropped, "ccit glyphs outside atlas bounds were ignored");
        }
        let line_height = map.values().map(|g| g.height as u32).max().unwrap_or(0);
        let fallback = ['？', '?', '□']
            .iter()
            .find_map(|c| map.get(&(*c as u32)).copied());
        Self {
            atlas,
            glyphs: map,
            line_height,
            fallback,
        }
    }

    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    pub fn line_height(&self) -> u32 {
        self.line_height
    }

    pub fn glyph(&self, c: char) -> Option<&GlyphEntry> {
        self.glyphs.get(&(c as u32))
    }

    pub fn has_glyph(&self, c: char) -> bool {
        self.glyphs.contains_key(&(c as u32))
    }

    /// Glyph for `c`, or the fallback glyph (`？`/`?`/`□`) for non-whitespace chars.
    fn resolve(&self, c: char) -> Option<GlyphEntry> {
        self.glyph(c).copied().or(if c.is_whitespace() {
            None
        } else {
            self.fallback
        })
    }

    pub fn advance(&self, c: char) -> f32 {
        match self.resolve(c) {
            Some(g) => g.advance as f32,
            None if c == '\u{3000}' => self.line_height as f32,
            None => (self.line_height / 2) as f32,
        }
    }

    pub fn measure(&self, text: &str) -> f32 {
        text.chars()
            .filter(|&c| c != '\n')
            .map(|c| self.advance(c))
            .sum()
    }

    /// Blits one glyph with its top-left at `(x, y)`; returns the advance.
    pub fn draw_glyph(&self, canvas: &mut Canvas, c: char, x: i32, y: i32, tint: Rgba8) -> f32 {
        if let Some(g) = self.resolve(c) {
            canvas.blit_rgba(
                &self.atlas,
                g.x as u32,
                g.y as u32,
                g.width as u32,
                g.height as u32,
                x,
                y,
                tint,
            );
        }
        self.advance(c)
    }

    /// Draws a single line of text; returns its width.
    pub fn draw_text(&self, canvas: &mut Canvas, text: &str, x: f32, y: f32, tint: Rgba8) -> f32 {
        let mut pen = x;
        for c in text.chars().filter(|&c| c != '\n') {
            pen += self.draw_glyph(canvas, c, pen.round() as i32, y.round() as i32, tint);
        }
        pen - x
    }

    /// Wraps (with kinsoku) into `rect` and draws at most `visible_chars` characters.
    /// Returns the number of lines laid out.
    pub fn draw_wrapped(
        &self,
        canvas: &mut Canvas,
        text: &str,
        rect: Rect,
        line_spacing: f32,
        visible_chars: usize,
        tint: Rgba8,
    ) -> usize {
        let chars: Vec<char> = text.chars().collect();
        let lines = wrap_lines(&chars, rect.w, |c| self.advance(c));
        let step = self.line_height as f32 * line_spacing;
        for (n, line) in lines.iter().enumerate() {
            let y = rect.y + n as f32 * step;
            if y + self.line_height as f32 > rect.y + rect.h {
                break;
            }
            let mut pen = rect.x;
            let end = line.end.min(visible_chars).max(line.start);
            for &c in &chars[line.start..end] {
                pen += self.draw_glyph(canvas, c, pen.round() as i32, y.round() as i32, tint);
            }
        }
        lines.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12x4 atlas: 'A' opaque white (0..4), 'B' half-alpha red (4..8), '?' opaque green (8..12).
    fn font() -> BitmapFont {
        let mut px = Vec::new();
        for _y in 0..4 {
            for x in 0..12 {
                px.extend_from_slice(match x {
                    0..4 => &[255, 255, 255, 255],
                    4..8 => &[255, 0, 0, 128],
                    _ => &[0, 255, 0, 255],
                });
            }
        }
        let g = |c: char, x| GlyphEntry {
            codepoint: c as u32,
            x,
            y: 0,
            width: 4,
            height: 4,
            advance: 5,
        };
        let bad = GlyphEntry {
            codepoint: 'Z' as u32,
            x: 10,
            y: 0,
            width: 4,
            height: 4,
            advance: 5,
        };
        BitmapFont::new(FontAtlasData {
            glyphs: vec![g('A', 0), g('B', 4), g('?', 8), bad],
            atlas: RgbaImage::new(12, 4, px).unwrap(),
        })
    }

    #[test]
    fn indexes_glyphs_and_rejects_out_of_bounds() {
        let f = font();
        assert_eq!(f.len(), 3);
        assert!(f.has_glyph('A') && f.has_glyph('B'));
        assert!(!f.has_glyph('Z'), "rect exceeds atlas width");
        assert_eq!(f.line_height(), 4);
        assert_eq!(f.glyph('B').unwrap().x, 4);
    }

    #[test]
    fn blits_glyph_pixels_with_tint() {
        let f = font();
        let mut c = Canvas::new(16, 8);
        let adv = f.draw_glyph(&mut c, 'A', 2, 1, Rgba8::new(255, 128, 0, 255));
        assert_eq!(adv, 5.0);
        assert_eq!(c.pixel(2, 1), [255, 128, 0, 255]);
        assert_eq!(c.pixel(5, 4), [255, 128, 0, 255]);
        assert_eq!(c.pixel(6, 1)[3], 0, "outside glyph untouched");
        assert_eq!(c.pixel(2, 5)[3], 0);
        f.draw_glyph(&mut c, 'B', 8, 0, Rgba8::WHITE);
        assert_eq!(c.pixel(9, 1), [255, 0, 0, 128]);
    }

    #[test]
    fn missing_glyph_uses_fallback_and_space_advances() {
        let f = font();
        let mut c = Canvas::new(32, 4);
        let w = f.draw_text(&mut c, "A Q", 0.0, 0.0, Rgba8::WHITE);
        assert_eq!(w, 5.0 + 2.0 + 5.0);
        assert_eq!(
            c.pixel(7, 0),
            [0, 255, 0, 255],
            "'Q' rendered with '?' fallback"
        );
        assert_eq!(f.measure("AB"), 10.0);
    }

    #[test]
    fn clips_at_canvas_edges() {
        let f = font();
        let mut c = Canvas::new(3, 3);
        f.draw_glyph(&mut c, 'A', -2, -2, Rgba8::WHITE);
        f.draw_glyph(&mut c, 'A', 2, 2, Rgba8::WHITE);
        assert_eq!(c.pixel(0, 0)[3], 255);
        assert_eq!(c.pixel(2, 2)[3], 255);
    }

    #[test]
    fn wrapped_text_respects_reveal_count() {
        let f = font();
        let mut c = Canvas::new(20, 20);
        let lines = f.draw_wrapped(
            &mut c,
            "AAAAAA",
            Rect::new(0.0, 0.0, 10.0, 20.0),
            1.0,
            3,
            Rgba8::WHITE,
        );
        assert_eq!(lines, 3, "two glyphs (advance 5) per 10px line");
        assert_eq!(c.pixel(0, 4)[3], 255, "third glyph on second line drawn");
        assert_eq!(c.pixel(5, 4)[3], 0, "fourth glyph hidden by reveal");
    }
}
