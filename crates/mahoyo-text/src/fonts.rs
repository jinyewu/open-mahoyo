//! macOS system font discovery + lazily loaded `fontdue` fallback stack.
//!
//! Han unification means the same codepoint looks different in JP / SC / TC fonts, so the
//! fallback order depends on the text's [`Language`]. Fonts are parsed lazily on first use
//! (big CJK collections are slow to parse) and glyph bitmaps are cached per pixel size.

use fontdue::{Font, FontSettings, Metrics};
use mahoyo_core::Language;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontRole {
    Japanese,
    SimplifiedChinese,
    TraditionalChinese,
    Latin,
    Universal,
}

impl FontRole {
    /// Fallback priority of roles for text in `lang`.
    pub fn priority(lang: Language) -> &'static [FontRole] {
        use FontRole::*;
        match lang {
            Language::Ja => &[Japanese, SimplifiedChinese, TraditionalChinese, Universal],
            Language::ZhHans => &[SimplifiedChinese, Japanese, TraditionalChinese, Universal],
            Language::ZhHant => &[TraditionalChinese, SimplifiedChinese, Japanese, Universal],
            Language::En => &[
                Latin,
                Japanese,
                SimplifiedChinese,
                TraditionalChinese,
                Universal,
            ],
        }
    }
}

/// Candidate system fonts in descending preference within each role.
#[cfg(target_os = "macos")]
pub const SYSTEM_FONT_CANDIDATES: &[(&str, u32, FontRole)] = &[
    (
        "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc",
        0,
        FontRole::Japanese,
    ),
    (
        "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
        0,
        FontRole::Japanese,
    ),
    (
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        "/System/Library/Fonts/PingFang.ttc",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        "/System/Library/Fonts/STHeiti Medium.ttc",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        "/System/Library/Fonts/STHeiti Light.ttc",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        "/System/Library/Fonts/PingFang.ttc",
        1,
        FontRole::TraditionalChinese,
    ),
    (
        "/System/Library/Fonts/STHeiti Medium.ttc",
        1,
        FontRole::TraditionalChinese,
    ),
    (
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        0,
        FontRole::TraditionalChinese,
    ),
    (
        "/System/Library/Fonts/Supplemental/Georgia.ttf",
        0,
        FontRole::Latin,
    ),
    (
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        0,
        FontRole::Universal,
    ),
    ("/Library/Fonts/Arial Unicode.ttf", 0, FontRole::Universal),
];

/// Candidate system fonts in descending preference within each role.
#[cfg(target_os = "windows")]
pub const SYSTEM_FONT_CANDIDATES: &[(&str, u32, FontRole)] = &[
    (r"C:\Windows\Fonts\YuGothM.ttc", 0, FontRole::Japanese),
    (r"C:\Windows\Fonts\meiryo.ttc", 0, FontRole::Japanese),
    (r"C:\Windows\Fonts\msyh.ttc", 0, FontRole::SimplifiedChinese),
    (
        r"C:\Windows\Fonts\simhei.ttf",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        r"C:\Windows\Fonts\msjh.ttc",
        0,
        FontRole::TraditionalChinese,
    ),
    (r"C:\Windows\Fonts\georgia.ttf", 0, FontRole::Latin),
    (r"C:\Windows\Fonts\segoeui.ttf", 0, FontRole::Universal),
];

/// Candidate system fonts in descending preference within each role.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const SYSTEM_FONT_CANDIDATES: &[(&str, u32, FontRole)] = &[
    (
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        0,
        FontRole::Japanese,
    ),
    (
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        0,
        FontRole::Japanese,
    ),
    (
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        2,
        FontRole::SimplifiedChinese,
    ),
    (
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        2,
        FontRole::SimplifiedChinese,
    ),
    (
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        0,
        FontRole::SimplifiedChinese,
    ),
    (
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        3,
        FontRole::TraditionalChinese,
    ),
    (
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        3,
        FontRole::TraditionalChinese,
    ),
    (
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
        0,
        FontRole::Latin,
    ),
    (
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        0,
        FontRole::Universal,
    ),
];

enum Slot {
    Pending(PathBuf, u32),
    Loaded(Box<Font>),
    Failed,
}

struct FontFace {
    role: FontRole,
    label: String,
    slot: Slot,
}

impl FontFace {
    fn font(&mut self) -> Option<&Font> {
        if let Slot::Pending(path, index) = &self.slot {
            let started = std::time::Instant::now();
            let loaded = std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    Font::from_bytes(
                        bytes,
                        FontSettings {
                            collection_index: *index,
                            ..FontSettings::default()
                        },
                    )
                    .map_err(str::to_owned)
                });
            self.slot = match loaded {
                Ok(font) => {
                    info!(font = %self.label, ms = started.elapsed().as_millis() as u64, "loaded font");
                    Slot::Loaded(Box::new(font))
                }
                Err(err) => {
                    warn!(font = %self.label, %err, "failed to load font");
                    Slot::Failed
                }
            };
        }
        match &self.slot {
            Slot::Loaded(f) => Some(f),
            _ => None,
        }
    }
}

/// Rasterized glyph coverage mask.
#[derive(Debug, Clone)]
pub struct Glyph {
    pub metrics: Metrics,
    pub coverage: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_height: f32,
}

/// Ordered, lazily loaded set of fonts with per-language fallback.
#[derive(Default)]
pub struct FontStack {
    faces: Vec<FontFace>,
    /// (language, char) → face index (None = no face has it).
    pick_cache: HashMap<(Language, char), Option<usize>>,
    glyph_cache: HashMap<(usize, char, u32), Glyph>,
}

impl FontStack {
    /// Registers all existing candidates from [`SYSTEM_FONT_CANDIDATES`] (not parsed yet).
    pub fn discover_system() -> Self {
        let mut stack = Self::default();
        for &(path, index, role) in SYSTEM_FONT_CANDIDATES {
            if Path::new(path).is_file() {
                stack.add_path(path, index, role);
            }
        }
        info!(fonts = stack.faces.len(), "discovered system fonts");
        stack
    }

    pub fn add_path(&mut self, path: impl Into<PathBuf>, index: u32, role: FontRole) {
        let path = path.into();
        let label = format!("{}#{index}", path.display());
        self.faces.push(FontFace {
            role,
            label,
            slot: Slot::Pending(path, index),
        });
        self.pick_cache.clear();
    }

    pub fn add_font(&mut self, font: Font, role: FontRole, label: &str) {
        self.faces.push(FontFace {
            role,
            label: label.to_owned(),
            slot: Slot::Loaded(Box::new(font)),
        });
        self.pick_cache.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// Face indices in fallback order for `lang` (role priority, then registration order).
    fn order(&self, lang: Language) -> impl Iterator<Item = usize> + '_ {
        FontRole::priority(lang).iter().flat_map(move |role| {
            self.faces
                .iter()
                .enumerate()
                .filter(move |(_, f)| f.role == *role)
                .map(|(i, _)| i)
        })
    }

    /// First face for `lang` that has a glyph for `c` (loading fonts lazily as needed).
    pub fn pick(&mut self, lang: Language, c: char) -> Option<usize> {
        if let Some(hit) = self.pick_cache.get(&(lang, c)) {
            return *hit;
        }
        let order: Vec<usize> = self.order(lang).collect();
        let mut first_loaded = None;
        let mut found = None;
        for i in order {
            if let Some(font) = self.faces[i].font() {
                first_loaded.get_or_insert(i);
                if font.lookup_glyph_index(c) != 0 {
                    found = Some(i);
                    break;
                }
            }
        }
        // Whitespace/controls may legitimately have no glyph: use the primary face for metrics.
        let hit = found.or(if c.is_whitespace() {
            first_loaded
        } else {
            None
        });
        if hit.is_none() {
            debug!(?c, "no font covers character");
        }
        self.pick_cache.insert((lang, c), hit);
        hit
    }

    fn loaded(&self, i: usize) -> Option<&Font> {
        match &self.faces.get(i)?.slot {
            Slot::Loaded(f) => Some(f),
            _ => None,
        }
    }

    /// Line metrics of the primary face for `lang`.
    pub fn line_metrics(&mut self, lang: Language, px: f32) -> LineMetrics {
        let probe = match lang {
            Language::Ja => 'あ',
            Language::ZhHans | Language::ZhHant => '国',
            Language::En => 'A',
        };
        let face = self.pick(lang, probe).or_else(|| self.pick(lang, 'A'));
        let lm = face
            .and_then(|i| self.loaded(i))
            .and_then(|f| f.horizontal_line_metrics(px));
        match lm {
            Some(lm) => LineMetrics {
                ascent: lm.ascent,
                descent: lm.descent,
                line_height: lm.new_line_size,
            },
            None => LineMetrics {
                ascent: px * 0.88,
                descent: -px * 0.12,
                line_height: px * 1.2,
            },
        }
    }

    pub fn advance(&mut self, lang: Language, c: char, px: f32) -> f32 {
        if c == '\u{3000}' {
            return px;
        }
        match self.pick(lang, c).and_then(|i| self.loaded(i)) {
            Some(font) => font.metrics(c, px).advance_width,
            None => px * 0.5,
        }
    }

    pub fn measure(&mut self, lang: Language, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.advance(lang, c, px)).sum()
    }

    /// Cached rasterized glyph for `c` at `px`.
    pub fn glyph(&mut self, lang: Language, c: char, px: f32) -> Option<&Glyph> {
        let face = self.pick(lang, c)?;
        let key = (face, c, px.to_bits());
        if !self.glyph_cache.contains_key(&key) {
            let font = self.loaded(face)?;
            let (metrics, coverage) = font.rasterize(c, px);
            self.glyph_cache.insert(key, Glyph { metrics, coverage });
        }
        self.glyph_cache.get(&key)
    }

    /// Drops cached glyph bitmaps (call if memory matters after big text changes).
    pub fn trim_cache(&mut self, max_glyphs: usize) {
        if self.glyph_cache.len() > max_glyphs {
            self.glyph_cache.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_priority_prefers_language_native_faces() {
        assert_eq!(FontRole::priority(Language::Ja)[0], FontRole::Japanese);
        assert_eq!(
            FontRole::priority(Language::ZhHans)[0],
            FontRole::SimplifiedChinese
        );
        assert_eq!(
            FontRole::priority(Language::ZhHant)[0],
            FontRole::TraditionalChinese
        );
        assert_eq!(FontRole::priority(Language::En)[0], FontRole::Latin);
        for lang in Language::all() {
            assert!(FontRole::priority(lang).contains(&FontRole::Universal));
        }
    }

    #[test]
    fn missing_font_files_fail_gracefully() {
        let mut stack = FontStack::default();
        stack.add_path("/nonexistent/open-mahoyo-font.ttc", 0, FontRole::Japanese);
        assert_eq!(stack.pick(Language::Ja, 'あ'), None);
        assert_eq!(stack.advance(Language::Ja, 'あ', 40.0), 20.0);
        assert!(stack.glyph(Language::Ja, 'あ', 40.0).is_none());
        let lm = stack.line_metrics(Language::Ja, 40.0);
        assert!(lm.line_height > 40.0);
    }

    #[test]
    fn system_fonts_rasterize_cjk_when_available() {
        let mut stack = FontStack::discover_system();
        if stack.is_empty() {
            eprintln!("no system CJK fonts; skipping");
            return;
        }
        for (lang, c) in [
            (Language::ZhHans, '魔'),
            (Language::Ja, 'の'),
            (Language::En, 'W'),
        ] {
            assert!(stack.pick(lang, c).is_some(), "{lang}: {c}");
            let g = stack.glyph(lang, c, 40.0).expect("glyph");
            assert!(g.metrics.width > 0 && g.coverage.iter().any(|&v| v > 128));
        }
        assert!(stack.advance(Language::Ja, 'あ', 40.0) > 30.0);
    }
}
