//! Starry-night dialogue UI rasterized into a 1920x1080 straight-alpha RGBA overlay:
//! deep-navy translucent box with gold/silver hairlines, speaker nameplate, choice cards,
//! language/shortcut hint pill and toasts.
//!
//! The overlay is only re-rasterized when the visible UI state changes; the static
//! "chrome" (box, plate, cards) is cached separately from the typewriter text.

use crate::canvas::{Canvas, Rect, Rgba8};
use crate::fonts::FontStack;
use crate::layout::{Line, wrap_lines};
use crate::strings::{backlog_empty, backlog_title, hint_text, language_label, movie_skip_hint};
use mahoyo_core::{Choice, Dialogue, LOGICAL_HEIGHT, LOGICAL_WIDTH, Language};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Recorded dialogue line shown in the scrollable backlog overlay.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BacklogEntry {
    pub speaker: Option<String>,
    pub text: String,
    pub language: Language,
}

/// View parameters for the scrollable backlog modal (`scroll = 0` shows the latest lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacklogView<'a> {
    pub entries: &'a [BacklogEntry],
    pub scroll: usize,
}

/// Normalizes common HuneX `.ctd` inline markup (`\r\n`, `%n`, `<base|ruby>`, inline `<tag>`).
pub fn sanitize_hunex_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\r' => {
                if chars.get(i + 1) == Some(&'\n') {
                    i += 1;
                }
                out.push('\n');
            }
            '\\' if matches!(chars.get(i + 1), Some('n' | 'r')) => {
                out.push('\n');
                i += 1;
            }
            '%' if matches!(chars.get(i + 1), Some('n' | 'N')) => {
                out.push('\n');
                i += 1;
            }
            '%' if matches!(chars.get(i + 1), Some('p' | 'P' | 'k' | 'K' | 'w' | 'W')) => {
                i += 1;
            }
            '<' => {
                if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '>') {
                    let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                    if let Some((base, _ruby)) = inner.split_once('|') {
                        out.push_str(base);
                    } else if let Some((base, _ruby)) = inner.split_once('/')
                        && !base.is_empty()
                        && !base.starts_with('/')
                    {
                        out.push_str(base);
                    }
                    // Otherwise strip pure control tags like `<c=...>` or `</c>`.
                    i += rel_end + 1;
                } else {
                    out.push('<');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

pub const DIALOGUE_BOX: Rect = Rect::new(150.0, 772.0, 1620.0, 268.0);
/// Text area inside the box; the right margin leaves room for hanging punctuation.
pub const TEXT_RECT: Rect = Rect::new(240.0, 828.0, 1440.0, 196.0);
const TEXT_SIZES: [f32; 3] = [38.0, 34.0, 30.0];
const BILINGUAL_SIZES: [(f32, f32); 3] = [(33.0, 26.0), (29.0, 23.0), (25.0, 20.0)];
const LINE_SPACING: f32 = 1.6;
const BILINGUAL_LINE_SPACING: f32 = 1.42;
const BILINGUAL_GAP: f32 = 14.0;
const NAME_PX: f32 = 30.0;
const CHOICE_PX: f32 = 34.0;
const HINT_PX: f32 = 22.0;

const NAVY_TOP: Rgba8 = Rgba8::new(10, 12, 18, 210);
const NAVY_BOTTOM: Rgba8 = Rgba8::new(6, 8, 14, 226);
const GOLD: Rgba8 = Rgba8::new(210, 214, 224, 255);
const SILVER: Rgba8 = Rgba8::new(178, 184, 198, 255);
const TEXT: Rgba8 = Rgba8::new(242, 244, 248, 255);
const SECONDARY_TEXT: Rgba8 = Rgba8::new(178, 184, 198, 235);
const NAME: Rgba8 = Rgba8::new(240, 242, 248, 255);
const SHADOW: Rgba8 = Rgba8::new(0, 0, 0, 150);
const DISABLED: Rgba8 = Rgba8::new(124, 128, 140, 255);

/// Everything the overlay needs for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiFrame<'a> {
    pub dialogue: Option<&'a Dialogue>,
    pub choices: &'a [Choice],
    /// Position in `choices` currently under the cursor.
    pub hovered_choice: Option<usize>,
    /// Language for UI chrome (hint pill / toast).
    pub ui_language: Language,
    pub toast: Option<&'a str>,
    pub show_hint: bool,
    pub playing_movie: bool,
    pub hide_ui: bool,
    pub backlog: Option<BacklogView<'a>>,
    /// Active hold-to-skip speed tier (`0` = 1x .. `4` = MAX), drawn as a subtle top-center bar.
    pub skip_speed: Option<u8>,
}

/// Number of characters revealed for a `reveal_progress` in `[0, 1]`.
pub fn visible_chars(total: usize, progress: f32) -> usize {
    if progress >= 1.0 || progress.is_nan() {
        total
    } else {
        ((total as f32) * progress.max(0.0)).floor() as usize
    }
}

/// Choice card rects (logical coords), stacked and centered above the dialogue box.
pub fn choice_rects(count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let gap = 22.0;
    let n = count as f32;
    let h = ((640.0 - (n - 1.0) * gap) / n).clamp(40.0, 86.0);
    let w = 1040.0;
    let total = n * h + (n - 1.0) * gap;
    let top = (440.0 - total * 0.5).max(24.0);
    (0..count)
        .map(|i| Rect::new(960.0 - w * 0.5, top + i as f32 * (h + gap), w, h))
        .collect()
}

/// Index into a `count`-long choice list hit by a logical point.
pub fn hit_test_choice(count: usize, x: f32, y: f32) -> Option<usize> {
    choice_rects(count).iter().position(|r| r.contains(x, y))
}

fn hash_of(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    f(&mut h);
    h.finish()
}

pub struct DialogueRenderer {
    fonts: FontStack,
    canvas: Canvas,
    chrome: Canvas,
    chrome_key: Option<u64>,
    frame_key: Option<u64>,
}

impl DialogueRenderer {
    pub fn new(fonts: FontStack) -> Self {
        Self {
            fonts,
            canvas: Canvas::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
            chrome: Canvas::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
            chrome_key: None,
            frame_key: None,
        }
    }

    pub fn with_system_fonts() -> Self {
        Self::new(FontStack::discover_system())
    }

    pub fn has_fonts(&self) -> bool {
        !self.fonts.is_empty()
    }

    pub fn fonts(&mut self) -> &mut FontStack {
        &mut self.fonts
    }

    /// Parses the primary faces for `lang` up front (avoids a first-frame stall).
    /// Other languages load lazily on first use.
    pub fn warm_up(&mut self, lang: Language) {
        let probe = match lang {
            Language::Ja => 'あ',
            Language::ZhHans | Language::ZhHant => '国',
            Language::En => 'A',
        };
        for c in [probe, 'A', '1', ' '] {
            self.fonts.pick(lang, c);
        }
    }

    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    /// Re-rasterizes the overlay if `ui` changed; returns `true` when the canvas was updated.
    pub fn render(&mut self, ui: &UiFrame) -> bool {
        let full_choice_screen = ui.choices.len() >= 11;
        let suppress_dialogue =
            ui.playing_movie || ui.hide_ui || ui.backlog.is_some() || full_choice_screen;
        let suppress_choices = ui.playing_movie || ui.hide_ui || ui.backlog.is_some();
        let cleaned = ui.dialogue.map(|d| sanitize_hunex_text(&d.text));
        let cleaned_sec = ui.dialogue.and_then(|d| {
            let lang = d.secondary_language.filter(|&l| l != d.language)?;
            let raw = d.secondary_text.as_deref()?;
            let s = sanitize_hunex_text(raw);
            (!s.trim().is_empty()).then_some((lang, s))
        });
        let total_chars = cleaned.as_ref().map(|s| s.chars().count()).unwrap_or(0);
        let visible = ui
            .dialogue
            .map(|d| visible_chars(total_chars, d.reveal_progress))
            .unwrap_or(0);
        let sec_total = cleaned_sec
            .as_ref()
            .map(|(_, s)| s.chars().count())
            .unwrap_or(0);
        let visible_sec = ui
            .dialogue
            .map(|d| visible_chars(sec_total, d.reveal_progress))
            .unwrap_or(0);
        let chrome_key = hash_of(|h| {
            if !suppress_dialogue && let Some(d) = ui.dialogue {
                (
                    &d.speaker,
                    cleaned.as_deref(),
                    d.language,
                    cleaned_sec.as_ref().map(|(l, s)| (*l, s.as_str())),
                )
                    .hash(h);
            }
            if !suppress_choices {
                for c in ui.choices {
                    (c.index, &c.label, c.enabled).hash(h);
                }
            }
            if let Some(bg) = ui.backlog {
                (bg.entries.len(), bg.scroll).hash(h);
                let end = bg.entries.len().saturating_sub(bg.scroll);
                let start = end.saturating_sub(10);
                for e in &bg.entries[start..end] {
                    e.hash(h);
                }
            }
            (
                ui.hovered_choice,
                ui.ui_language,
                ui.toast,
                ui.show_hint,
                ui.playing_movie,
                ui.hide_ui,
                ui.backlog.is_some(),
                ui.skip_speed,
                full_choice_screen,
            )
                .hash(h);
        });
        let frame_key = hash_of(|h| {
            (
                chrome_key,
                if suppress_dialogue { 0 } else { visible },
                if suppress_dialogue { 0 } else { visible_sec },
                ui.dialogue.map(|d| d.page_break),
                suppress_dialogue,
            )
                .hash(h);
        });
        if self.frame_key == Some(frame_key) {
            return false;
        }
        if self.chrome_key != Some(chrome_key) {
            self.chrome.clear();
            draw_chrome(&mut self.fonts, &mut self.chrome, ui);
            self.chrome_key = Some(chrome_key);
        }
        self.canvas.copy_from(&self.chrome);
        if !suppress_dialogue && let (Some(d), Some(text)) = (ui.dialogue, cleaned.as_deref()) {
            if let Some((sec_lang, sec_text)) = cleaned_sec.as_ref() {
                draw_bilingual_dialogue_text(
                    &mut self.fonts,
                    &mut self.canvas,
                    d.language,
                    text,
                    visible,
                    *sec_lang,
                    sec_text,
                    visible_sec,
                );
            } else {
                draw_dialogue_text(&mut self.fonts, &mut self.canvas, d.language, text, visible);
            }
            if visible >= total_chars && visible_sec >= sec_total && ui.choices.is_empty() {
                draw_continue_marker(&mut self.canvas, d.page_break);
            }
        }
        self.frame_key = Some(frame_key);
        self.fonts.trim_cache(4096);
        true
    }
}

/// Draws `text` with its baseline at `baseline`; returns the advance width.
#[allow(clippy::too_many_arguments)]
fn draw_text(
    fonts: &mut FontStack,
    canvas: &mut Canvas,
    lang: Language,
    text: impl IntoIterator<Item = char>,
    x: f32,
    baseline: f32,
    px: f32,
    color: Rgba8,
    shadow: bool,
) -> f32 {
    let mut pen = x;
    for c in text {
        let adv = fonts.advance(lang, c, px);
        if let Some(g) = fonts.glyph(lang, c, px) {
            let m = g.metrics;
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (baseline - (m.height as i32 + m.ymin) as f32).round() as i32;
            if shadow {
                canvas.draw_mask(&g.coverage, m.width, m.height, gx + 2, gy + 2, SHADOW);
            }
            canvas.draw_mask(&g.coverage, m.width, m.height, gx, gy, color);
        }
        pen += adv;
    }
    pen - x
}

/// Picks the largest text size whose wrapped lines fit in [`TEXT_RECT`].
fn fit_text(fonts: &mut FontStack, lang: Language, chars: &[char]) -> (f32, Vec<Line>) {
    let mut last = (TEXT_SIZES[0], Vec::new());
    for px in TEXT_SIZES {
        let lines = wrap_lines(chars, TEXT_RECT.w, |c| fonts.advance(lang, c, px));
        let max_lines = ((TEXT_RECT.h - px) / (px * LINE_SPACING)).floor() as usize + 1;
        let fits = lines.len() <= max_lines;
        last = (px, lines);
        if fits {
            break;
        }
    }
    last
}

fn draw_dialogue_text(
    fonts: &mut FontStack,
    canvas: &mut Canvas,
    lang: Language,
    text: &str,
    visible: usize,
) {
    let chars: Vec<char> = text.chars().collect();
    let (px, lines) = fit_text(fonts, lang, &chars);
    let ascent = fonts.line_metrics(lang, px).ascent;
    let step = px * LINE_SPACING;
    for (n, line) in lines.iter().enumerate() {
        let baseline = TEXT_RECT.y + ascent + n as f32 * step;
        if baseline > DIALOGUE_BOX.y + DIALOGUE_BOX.h - 12.0 || line.start >= visible {
            break;
        }
        let end = line.end.min(visible);
        draw_text(
            fonts,
            canvas,
            lang,
            chars[line.start..end].iter().copied(),
            TEXT_RECT.x,
            baseline,
            px,
            TEXT,
            true,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bilingual_dialogue_text(
    fonts: &mut FontStack,
    canvas: &mut Canvas,
    primary_lang: Language,
    primary_text: &str,
    primary_visible: usize,
    secondary_lang: Language,
    secondary_text: &str,
    secondary_visible: usize,
) {
    let p_chars: Vec<char> = primary_text.chars().collect();
    let s_chars: Vec<char> = secondary_text.chars().collect();
    let top_y = TEXT_RECT.y - 8.0;
    let max_bottom = DIALOGUE_BOX.y + DIALOGUE_BOX.h - 14.0;
    let avail_h = max_bottom - top_y;

    let mut chosen = (BILINGUAL_SIZES[0], Vec::new(), Vec::new());
    for &(p_px, s_px) in &BILINGUAL_SIZES {
        let p_lines = wrap_lines(&p_chars, TEXT_RECT.w, |c| {
            fonts.advance(primary_lang, c, p_px)
        });
        let s_lines = wrap_lines(&s_chars, TEXT_RECT.w, |c| {
            fonts.advance(secondary_lang, c, s_px)
        });
        let p_h = if p_lines.is_empty() {
            0.0
        } else {
            p_px + (p_lines.len() - 1) as f32 * p_px * BILINGUAL_LINE_SPACING
        };
        let s_h = if s_lines.is_empty() {
            0.0
        } else {
            s_px + (s_lines.len() - 1) as f32 * s_px * BILINGUAL_LINE_SPACING
        };
        let fits = p_h + BILINGUAL_GAP + s_h <= avail_h;
        chosen = ((p_px, s_px), p_lines, s_lines);
        if fits {
            break;
        }
    }

    let ((p_px, s_px), p_lines, s_lines) = chosen;
    let p_ascent = fonts.line_metrics(primary_lang, p_px).ascent;
    let p_step = p_px * BILINGUAL_LINE_SPACING;
    for (n, line) in p_lines.iter().enumerate() {
        let baseline = top_y + p_ascent + n as f32 * p_step;
        if baseline > max_bottom || line.start >= primary_visible {
            break;
        }
        let end = line.end.min(primary_visible);
        draw_text(
            fonts,
            canvas,
            primary_lang,
            p_chars[line.start..end].iter().copied(),
            TEXT_RECT.x,
            baseline,
            p_px,
            TEXT,
            true,
        );
    }

    let sec_top = if p_lines.is_empty() {
        top_y
    } else {
        top_y + p_px + (p_lines.len() - 1) as f32 * p_step + BILINGUAL_GAP
    };
    let s_ascent = fonts.line_metrics(secondary_lang, s_px).ascent;
    let s_step = s_px * BILINGUAL_LINE_SPACING;
    for (n, line) in s_lines.iter().enumerate() {
        let baseline = sec_top + s_ascent + n as f32 * s_step;
        if baseline > max_bottom || line.start >= secondary_visible {
            break;
        }
        let end = line.end.min(secondary_visible);
        draw_text(
            fonts,
            canvas,
            secondary_lang,
            s_chars[line.start..end].iter().copied(),
            TEXT_RECT.x,
            baseline,
            s_px,
            SECONDARY_TEXT,
            true,
        );
    }
}

fn draw_continue_marker(canvas: &mut Canvas, page_break: bool) {
    let cx = DIALOGUE_BOX.x + DIALOGUE_BOX.w - 48.0;
    let cy = DIALOGUE_BOX.y + DIALOGUE_BOX.h - 38.0;
    canvas.fill_diamond(cx, cy, 5.5, SILVER.with_alpha(200));
    if page_break {
        canvas.fill_diamond(cx, cy + 13.0, 3.5, SILVER.with_alpha(150));
    }
}

fn draw_chrome(fonts: &mut FontStack, canvas: &mut Canvas, ui: &UiFrame) {
    if ui.playing_movie {
        draw_movie_skip_pill(fonts, canvas, ui.ui_language);
        return;
    }
    if ui.hide_ui {
        return;
    }
    if let Some(bg) = ui.backlog {
        draw_backlog(fonts, canvas, ui.ui_language, bg);
        return;
    }
    let full_choice_screen = ui.choices.len() >= 11;
    if !ui.choices.is_empty() {
        canvas.fill_rect(
            Rect::new(0.0, 0.0, LOGICAL_WIDTH as f32, LOGICAL_HEIGHT as f32),
            Rgba8::new(2, 4, 16, 96),
        );
    }
    if !full_choice_screen && let Some(d) = ui.dialogue {
        draw_box(canvas);
        if let Some(name) = d.speaker.as_deref().filter(|s| !s.trim().is_empty()) {
            draw_nameplate(fonts, canvas, d.language, name);
        }
    }
    let choice_lang = ui.dialogue.map(|d| d.language).unwrap_or(ui.ui_language);
    for (i, (choice, rect)) in ui
        .choices
        .iter()
        .zip(choice_rects(ui.choices.len()))
        .enumerate()
    {
        draw_choice(
            fonts,
            canvas,
            choice_lang,
            choice,
            rect,
            ui.hovered_choice == Some(i),
            i,
        );
    }
    if full_choice_screen {
        return;
    }
    if let Some(speed) = ui.skip_speed {
        draw_skip_speed_hud(fonts, canvas, ui.ui_language, speed);
    }
    let mut y = 24.0;
    if ui.show_hint {
        let text = format!(
            "{}  ·  {}",
            language_label(ui.ui_language),
            hint_text(ui.ui_language)
        );
        draw_pill(
            fonts,
            canvas,
            ui.ui_language,
            &text,
            y,
            SILVER.with_alpha(235),
            SILVER.with_alpha(80),
        );
        y += 54.0;
    }
    if let Some(toast) = ui.toast {
        draw_pill(
            fonts,
            canvas,
            ui.ui_language,
            toast,
            y,
            NAME,
            GOLD.with_alpha(170),
        );
    }
}

fn draw_box(canvas: &mut Canvas) {
    let b = DIALOGUE_BOX;
    canvas.fill_rounded_rect(b, 14.0, NAVY_TOP, NAVY_BOTTOM);
    canvas.stroke_rounded_rect(b, 14.0, 1.0, Rgba8::new(255, 255, 255, 30));
}

fn draw_skip_speed_hud(fonts: &mut FontStack, canvas: &mut Canvas, lang: Language, speed: u8) {
    const LABELS: [&str; 5] = ["1x", "2x", "4x", "8x", "MAX"];
    let active = (speed as usize).min(LABELS.len() - 1);
    let slot_w = 76.0;
    let pad_x = 10.0;
    let h = 44.0;
    let w = LABELS.len() as f32 * slot_w + pad_x * 2.0;
    let rect = Rect::new(960.0 - w * 0.5, 24.0, w, h);
    canvas.fill_rounded_rect(
        rect,
        22.0,
        Rgba8::new(12, 14, 20, 198),
        Rgba8::new(10, 12, 18, 212),
    );
    canvas.stroke_rounded_rect(rect, 22.0, 1.0, Rgba8::new(255, 255, 255, 36));

    let px = 22.0;
    let lm = fonts.line_metrics(lang, px);
    let baseline = rect.y + rect.h * 0.5 + (lm.ascent + lm.descent) * 0.5;
    for (i, label) in LABELS.iter().enumerate() {
        let sx = rect.x + pad_x + i as f32 * slot_w;
        if i == active {
            let pill = Rect::new(sx + 3.0, rect.y + 5.0, slot_w - 6.0, h - 10.0);
            canvas.fill_rounded_rect(
                pill,
                17.0,
                Rgba8::new(236, 238, 242, 230),
                Rgba8::new(224, 228, 236, 230),
            );
        }
        let tw = fonts.measure(lang, label, px);
        let tx = sx + (slot_w - tw) * 0.5;
        let color = if i == active {
            Rgba8::new(16, 18, 24, 255)
        } else {
            Rgba8::new(164, 170, 184, 215)
        };
        draw_text(
            fonts,
            canvas,
            lang,
            label.chars(),
            tx,
            baseline,
            px,
            color,
            false,
        );
    }
}

fn draw_nameplate(fonts: &mut FontStack, canvas: &mut Canvas, lang: Language, name: &str) {
    let tw = fonts.measure(lang, name, NAME_PX);
    let plate = Rect::new(
        DIALOGUE_BOX.x + 36.0,
        DIALOGUE_BOX.y - 28.0,
        tw + 56.0,
        52.0,
    );
    canvas.fill_rounded_rect(
        plate,
        10.0,
        Rgba8::new(16, 18, 26, 236),
        Rgba8::new(10, 12, 18, 240),
    );
    canvas.stroke_rounded_rect(plate, 10.0, 1.0, Rgba8::new(255, 255, 255, 36));
    let cy = plate.y + plate.h * 0.5;
    let lm = fonts.line_metrics(lang, NAME_PX);
    let baseline = cy + (lm.ascent + lm.descent) * 0.5;
    draw_text(
        fonts,
        canvas,
        lang,
        name.chars(),
        plate.x + 28.0,
        baseline,
        NAME_PX,
        NAME,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_choice(
    fonts: &mut FontStack,
    canvas: &mut Canvas,
    lang: Language,
    choice: &Choice,
    r: Rect,
    hovered: bool,
    position: usize,
) {
    let hot = hovered && choice.enabled;
    let radius = 10.0;
    if hot {
        canvas.fill_rounded_rect(
            r,
            radius,
            Rgba8::new(34, 38, 52, 238),
            Rgba8::new(24, 28, 40, 242),
        );
        canvas.stroke_rounded_rect(r, radius, 1.4, Rgba8::new(255, 255, 255, 110));
    } else {
        canvas.fill_rounded_rect(
            r,
            radius,
            Rgba8::new(14, 16, 24, 224),
            Rgba8::new(10, 12, 18, 230),
        );
        canvas.stroke_rounded_rect(
            r,
            radius,
            1.0,
            Rgba8::new(255, 255, 255, if choice.enabled { 36 } else { 18 }),
        );
    }
    let (_, cy) = r.center();
    // Number badge (keyboard shortcut 1-9).
    let bd = (r.h - 30.0).clamp(28.0, 46.0);
    let badge = Rect::new(r.x + 22.0, cy - bd * 0.5, bd, bd);
    let accent = if hot {
        GOLD
    } else if choice.enabled {
        SILVER
    } else {
        DISABLED
    };
    canvas.fill_rounded_rect(
        badge,
        bd * 0.5,
        Rgba8::new(8, 12, 32, 230),
        Rgba8::new(8, 12, 32, 230),
    );
    canvas.stroke_rounded_rect(badge, bd * 0.5, 1.4, accent.with_alpha(220));
    if position < 9 {
        let digit = char::from(b'1' + position as u8).to_string();
        // CJK faces have lining figures (Georgia's old-style digits sit low in the badge).
        let digit_lang = if lang == Language::En {
            Language::Ja
        } else {
            lang
        };
        let px = bd * 0.55;
        let dw = fonts.measure(digit_lang, &digit, px);
        let lm = fonts.line_metrics(digit_lang, px);
        let baseline = cy + (lm.ascent + lm.descent) * 0.5;
        draw_text(
            fonts,
            canvas,
            digit_lang,
            digit.chars(),
            badge.x + (bd - dw) * 0.5,
            baseline,
            px,
            accent,
            false,
        );
    }
    // Centered label, shrunk to fit if needed.
    let avail = r.w - 2.0 * (bd + 44.0);
    let mut px = CHOICE_PX.min(r.h * 0.48);
    let mut tw = fonts.measure(lang, &choice.label, px);
    if tw > avail && tw > 0.0 {
        px = (px * avail / tw).max(20.0);
        tw = fonts.measure(lang, &choice.label, px);
    }
    let lm = fonts.line_metrics(lang, px);
    let baseline = cy + (lm.ascent + lm.descent) * 0.5;
    let color = if hot {
        NAME
    } else if choice.enabled {
        TEXT
    } else {
        DISABLED
    };
    let x = (r.x + (r.w - tw) * 0.5).max(r.x + bd + 40.0);
    draw_text(
        fonts,
        canvas,
        lang,
        choice.label.chars(),
        x,
        baseline,
        px,
        color,
        true,
    );
}

/// Right-aligned rounded info pill at the top-right corner.
fn draw_pill(
    fonts: &mut FontStack,
    canvas: &mut Canvas,
    lang: Language,
    text: &str,
    y: f32,
    color: Rgba8,
    border: Rgba8,
) {
    let tw = fonts.measure(lang, text, HINT_PX);
    let h = 42.0;
    let w = tw + 48.0;
    let r = Rect::new(LOGICAL_WIDTH as f32 - 28.0 - w, y, w, h);
    canvas.fill_rounded_rect(
        r,
        h * 0.5,
        Rgba8::new(10, 16, 40, 168),
        Rgba8::new(6, 10, 28, 178),
    );
    canvas.stroke_rounded_rect(r, h * 0.5, 1.0, border);
    let lm = fonts.line_metrics(lang, HINT_PX);
    let baseline = y + h * 0.5 + (lm.ascent + lm.descent) * 0.5;
    draw_text(
        fonts,
        canvas,
        lang,
        text.chars(),
        r.x + 24.0,
        baseline,
        HINT_PX,
        color,
        false,
    );
}

/// High-contrast bottom-right skip pill readable on both pure-white logos and dark openings.
fn draw_movie_skip_pill(fonts: &mut FontStack, canvas: &mut Canvas, lang: Language) {
    let text = movie_skip_hint(lang);
    let tw = fonts.measure(lang, text, HINT_PX);
    let h = 42.0;
    let w = tw + 48.0;
    let y = LOGICAL_HEIGHT as f32 - 66.0;
    let r = Rect::new(LOGICAL_WIDTH as f32 - 28.0 - w, y, w, h);
    canvas.fill_rounded_rect(
        r,
        h * 0.5,
        Rgba8::new(12, 14, 20, 224),
        Rgba8::new(8, 10, 16, 232),
    );
    canvas.stroke_rounded_rect(r, h * 0.5, 1.0, Rgba8::new(255, 255, 255, 42));
    let lm = fonts.line_metrics(lang, HINT_PX);
    let baseline = y + h * 0.5 + (lm.ascent + lm.descent) * 0.5;
    draw_text(
        fonts,
        canvas,
        lang,
        text.chars(),
        r.x + 24.0,
        baseline,
        HINT_PX,
        TEXT,
        true,
    );
}

/// Clean scrollable backlog modal.
fn draw_backlog(fonts: &mut FontStack, canvas: &mut Canvas, lang: Language, bg: BacklogView) {
    canvas.fill_rect(
        Rect::new(0.0, 0.0, LOGICAL_WIDTH as f32, LOGICAL_HEIGHT as f32),
        Rgba8::new(0, 0, 0, 180),
    );
    let panel = Rect::new(200.0, 80.0, 1520.0, 920.0);
    canvas.fill_rounded_rect(
        panel,
        14.0,
        Rgba8::new(16, 18, 24, 244),
        Rgba8::new(12, 14, 20, 248),
    );
    canvas.stroke_rounded_rect(panel, 14.0, 1.0, Rgba8::new(255, 255, 255, 32));

    let header_y = panel.y + 46.0;
    let title = backlog_title(lang);
    let h_lm = fonts.line_metrics(lang, 26.0);
    draw_text(
        fonts,
        canvas,
        lang,
        title.chars(),
        panel.x + 48.0,
        header_y + h_lm.ascent * 0.5,
        26.0,
        TEXT,
        false,
    );
    canvas.fill_rect(
        Rect::new(panel.x + 44.0, panel.y + 82.0, panel.w - 88.0, 1.0),
        Rgba8::new(255, 255, 255, 24),
    );

    if bg.entries.is_empty() {
        let empty = backlog_empty(lang);
        let tw = fonts.measure(lang, empty, 32.0);
        let lm = fonts.line_metrics(lang, 32.0);
        draw_text(
            fonts,
            canvas,
            lang,
            empty.chars(),
            panel.x + (panel.w - tw) * 0.5,
            panel.y + panel.h * 0.5 + lm.ascent * 0.5,
            32.0,
            SILVER.with_alpha(180),
            false,
        );
        return;
    }

    let content_x = panel.x + 56.0;
    let content_w = panel.w - 136.0;
    let top_y = panel.y + 106.0;
    let mut cursor_y = panel.y + panel.h - 44.0;
    let body_px = 30.0;
    let speaker_px = 24.0;
    let line_step = body_px * 1.45;
    let end = bg.entries.len().saturating_sub(bg.scroll);
    let mut drawn_any = false;

    for entry in bg.entries[..end].iter().rev() {
        let cleaned = sanitize_hunex_text(&entry.text);
        let chars: Vec<char> = cleaned.chars().collect();
        let lines = wrap_lines(&chars, content_w, |c| {
            fonts.advance(entry.language, c, body_px)
        });
        let speaker_h = if entry
            .speaker
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            34.0
        } else {
            0.0
        };
        let block_h = speaker_h + (lines.len().max(1) as f32) * line_step + 26.0;
        let mut block_top = cursor_y - block_h;
        let oversized_first = block_top < top_y && !drawn_any;
        if block_top < top_y {
            if drawn_any {
                break;
            }
            block_top = top_y;
        }
        let mut y = block_top;
        if let Some(name) = entry.speaker.as_deref().filter(|s| !s.trim().is_empty()) {
            let lm = fonts.line_metrics(entry.language, speaker_px);
            draw_text(
                fonts,
                canvas,
                entry.language,
                name.chars(),
                content_x,
                y + lm.ascent,
                speaker_px,
                NAME,
                true,
            );
            y += speaker_h;
        }
        let b_lm = fonts.line_metrics(entry.language, body_px);
        let bottom_limit = cursor_y - 16.0;
        for (i, line) in lines.iter().enumerate() {
            let baseline = y + b_lm.ascent + i as f32 * line_step;
            if baseline > bottom_limit {
                break;
            }
            draw_text(
                fonts,
                canvas,
                entry.language,
                chars[line.start..line.end].iter().copied(),
                content_x,
                baseline,
                body_px,
                TEXT,
                true,
            );
        }
        canvas.fade_line(
            content_x,
            cursor_y - 10.0,
            content_w,
            1.0,
            SILVER.with_alpha(48),
        );
        drawn_any = true;
        if oversized_first {
            break;
        }
        cursor_y = block_top - 8.0;
    }

    let track = Rect::new(panel.x + panel.w - 30.0, top_y, 6.0, panel.h - 150.0);
    canvas.fill_rounded_rect(
        track,
        3.0,
        Rgba8::new(255, 255, 255, 28),
        Rgba8::new(255, 255, 255, 28),
    );
    let max_scroll = bg.entries.len().saturating_sub(1).max(1) as f32;
    let frac = 1.0 - (bg.scroll.min(bg.entries.len()) as f32 / max_scroll).clamp(0.0, 1.0);
    let thumb_h = (track.h * 0.18).max(36.0);
    let thumb_y = track.y + (track.h - thumb_h) * frac;
    canvas.fill_rounded_rect(
        Rect::new(track.x, thumb_y, track.w, thumb_h),
        3.0,
        GOLD.with_alpha(200),
        GOLD.with_alpha(150),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialogue(text: &str, progress: f32) -> Dialogue {
        Dialogue {
            speaker: Some("蒼崎青子".into()),
            text: text.into(),
            language: Language::ZhHans,
            secondary_text: None,
            secondary_language: None,
            page_break: true,
            voice_id: None,
            reveal_progress: progress,
        }
    }

    #[test]
    fn sanitize_hunex_text_normalizes_markup_and_ruby() {
        assert_eq!(
            sanitize_hunex_text("line1\r\nline2%nline3"),
            "line1\nline2\nline3"
        );
        assert_eq!(sanitize_hunex_text("<魔法|まほう>と<夜/よる>"), "魔法と夜");
        assert_eq!(
            sanitize_hunex_text("<c=ff0000>赤</c>%p「正常」"),
            "赤「正常」"
        );
        assert_eq!(sanitize_hunex_text("a < b"), "a < b");
    }

    #[test]
    fn playing_movie_hides_dialogue_box_and_draws_skip_pill() {
        let mut ui_r = DialogueRenderer::new(FontStack::default());
        let d = dialogue("不应显示", 1.0);
        ui_r.render(&UiFrame {
            dialogue: Some(&d),
            choices: &[],
            hovered_choice: None,
            ui_language: Language::ZhHans,
            toast: None,
            show_hint: true,
            playing_movie: true,
            hide_ui: false,
            backlog: None,
            skip_speed: None,
        });
        let c = ui_r.canvas();
        let (bx, by) = DIALOGUE_BOX.center();
        assert_eq!(
            c.pixel(bx as u32, by as u32)[3],
            0,
            "dialogue box hidden during movie"
        );
        assert!(
            c.pixel(LOGICAL_WIDTH - 40, LOGICAL_HEIGHT - 45)[3] > 180,
            "high-contrast skip pill drawn near bottom-right"
        );
    }

    #[test]
    fn hide_ui_clears_entire_overlay_and_backlog_draws_modal() {
        let mut ui_r = DialogueRenderer::new(FontStack::default());
        let d = dialogue("对白", 1.0);
        ui_r.render(&UiFrame {
            dialogue: Some(&d),
            choices: &[],
            hovered_choice: None,
            ui_language: Language::ZhHans,
            toast: None,
            show_hint: true,
            playing_movie: false,
            hide_ui: true,
            backlog: None,
            skip_speed: None,
        });
        let (bx, by) = DIALOGUE_BOX.center();
        assert_eq!(ui_r.canvas().pixel(bx as u32, by as u32)[3], 0);
        let entries = vec![BacklogEntry {
            speaker: Some("苍崎青子".into()),
            text: "历史测试".into(),
            language: Language::ZhHans,
        }];
        ui_r.render(&UiFrame {
            dialogue: Some(&d),
            choices: &[],
            hovered_choice: None,
            ui_language: Language::ZhHans,
            toast: None,
            show_hint: true,
            playing_movie: false,
            hide_ui: false,
            backlog: Some(BacklogView {
                entries: &entries,
                scroll: 0,
            }),
            skip_speed: None,
        });
        assert!(
            ui_r.canvas().pixel(960, 540)[3] > 200,
            "backlog modal fills center"
        );
    }

    #[test]
    fn reveal_progress_truncates_characters() {
        assert_eq!(visible_chars(10, 0.0), 0);
        assert_eq!(visible_chars(10, 0.55), 5);
        assert_eq!(visible_chars(10, 1.0), 10);
        assert_eq!(visible_chars(10, 7.0), 10);
        assert_eq!(visible_chars(10, -1.0), 0);
    }

    #[test]
    fn choice_layout_is_stacked_centered_and_hit_testable() {
        let rects = choice_rects(3);
        assert_eq!(rects.len(), 3);
        for w in rects.windows(2) {
            assert!(w[1].y > w[0].y + w[0].h, "no overlap");
        }
        for r in &rects {
            assert!((r.center().0 - 960.0).abs() < 0.01);
            assert!(
                r.y + r.h < DIALOGUE_BOX.y,
                "cards sit above the dialogue box"
            );
        }
        let (cx, cy) = rects[1].center();
        assert_eq!(hit_test_choice(3, cx, cy), Some(1));
        assert_eq!(hit_test_choice(3, 5.0, 5.0), None);
        // Nine choices still fit on screen.
        let nine = choice_rects(9);
        assert!(nine.last().map(|r| r.y + r.h).unwrap() < DIALOGUE_BOX.y);
        assert!(choice_rects(0).is_empty());
    }

    #[test]
    fn renders_box_and_only_redraws_on_change() {
        // No fonts: chrome still renders (text silently skipped) and caching works.
        let mut ui_r = DialogueRenderer::new(FontStack::default());
        let d = dialogue("魔法使之夜", 0.5);
        let frame = UiFrame {
            dialogue: Some(&d),
            choices: &[],
            hovered_choice: None,
            ui_language: Language::ZhHans,
            toast: None,
            show_hint: true,
            playing_movie: false,
            hide_ui: false,
            backlog: None,
            skip_speed: None,
        };
        assert!(ui_r.render(&frame));
        let c = ui_r.canvas();
        let (bx, by) = DIALOGUE_BOX.center();
        let p = c.pixel(bx as u32, by as u32);
        assert!(p[3] > 180 && p[2] > p[0], "translucent navy box: {p:?}");
        assert_eq!(c.pixel(960, 300)[3], 0, "scene area stays transparent");
        let corner = c.pixel(DIALOGUE_BOX.x as u32 + 2, DIALOGUE_BOX.y as u32 + 1);
        assert!(
            corner[3] < 120,
            "rounded corner only catches the soft shadow: {corner:?}"
        );
        assert!(!ui_r.render(&frame), "identical frame is not re-rasterized");
        let d2 = dialogue("魔法使之夜", 0.9);
        assert!(ui_r.render(&UiFrame {
            dialogue: Some(&d2),
            ..frame
        }));
    }

    #[test]
    fn choices_scrim_and_hover_highlight() {
        let mut ui_r = DialogueRenderer::new(FontStack::default());
        let choices = vec![
            Choice {
                index: 0,
                label: "A".into(),
                enabled: true,
            },
            Choice {
                index: 1,
                label: "B".into(),
                enabled: true,
            },
        ];
        let base = UiFrame {
            dialogue: None,
            choices: &choices,
            hovered_choice: None,
            ui_language: Language::Ja,
            toast: None,
            show_hint: false,
            playing_movie: false,
            hide_ui: false,
            backlog: None,
            skip_speed: None,
        };
        ui_r.render(&base);
        let rects = choice_rects(2);
        let edge = (rects[0].center().0 as u32, rects[0].y as u32);
        let plain = ui_r.canvas().pixel(edge.0, edge.1);
        assert!(
            ui_r.canvas().pixel(10, 10)[3] > 0,
            "dim scrim behind choices"
        );
        ui_r.render(&UiFrame {
            hovered_choice: Some(0),
            ..base
        });
        let hot = ui_r.canvas().pixel(edge.0, edge.1);
        assert!(
            hot[0] > plain[0],
            "hovered card has a gold border: {plain:?} → {hot:?}"
        );
    }

    /// Minimal uncompressed (stored-deflate) PNG writer for visual previews.
    fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) {
        fn crc(data: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let mut raw = Vec::new();
        for row in rgba.chunks(w as usize * 4) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        let mut z = vec![0x78, 0x01];
        let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
        for (i, c) in chunks.iter().enumerate() {
            z.push((i + 1 == chunks.len()) as u8);
            z.extend_from_slice(&(c.len() as u16).to_le_bytes());
            z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
            z.extend_from_slice(c);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            png.extend_from_slice(&body);
            png.extend_from_slice(&crc(&body).to_be_bytes());
        };
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &z);
        chunk(b"IEND", &[]);
        std::fs::write(path, png).unwrap();
    }

    /// `cargo test -p mahoyo-text preview -- --ignored` → `target/ui-preview.png`.
    #[test]
    #[ignore = "writes a visual preview PNG"]
    fn preview_ui_png() {
        let mut ui_r = DialogueRenderer::with_system_fonts();
        let d = Dialogue {
            speaker: Some("蒼崎青子".into()),
            text: "「今夜は星が綺麗ね。」と、彼女は坂の上の洋館を見上げながら呟いた。三咲町に降る雪は、まだ止む気配がない。".into(),
            language: Language::Ja,
            secondary_text: None,
            secondary_language: None,
            page_break: true,
            voice_id: None,
            reveal_progress: 1.0,
        };
        let choices = vec![
            Choice {
                index: 0,
                label: "洋館へ向かう".into(),
                enabled: true,
            },
            Choice {
                index: 1,
                label: "坂を下りて帰る".into(),
                enabled: true,
            },
            Choice {
                index: 2,
                label: "（まだ選べない）".into(),
                enabled: false,
            },
        ];
        ui_r.render(&UiFrame {
            dialogue: Some(&d),
            choices: &choices,
            hovered_choice: Some(0),
            ui_language: Language::Ja,
            toast: Some("クイックセーブしました"),
            show_hint: true,
            playing_movie: false,
            hide_ui: false,
            backlog: None,
            skip_speed: None,
        });
        // Composite over a night-sky gradient stand-in for the scene.
        let mut bg = Canvas::new(LOGICAL_WIDTH, LOGICAL_HEIGHT);
        bg.fill_rounded_rect(
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            0.0,
            Rgba8::new(40, 60, 110, 255),
            Rgba8::new(120, 90, 110, 255),
        );
        let c = ui_r.canvas();
        for y in 0..c.height as i32 {
            for x in 0..c.width as i32 {
                let p = c.pixel(x as u32, y as u32);
                bg.blend(x, y, Rgba8::new(p[0], p[1], p[2], p[3]), 1.0);
            }
        }
        let out =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-preview.png");
        write_png(&out, bg.width, bg.height, &bg.pixels);
        eprintln!("wrote {}", out.display());
    }

    #[test]
    fn system_font_text_lands_inside_text_rect() {
        let mut ui_r = DialogueRenderer::with_system_fonts();
        if !ui_r.has_fonts() {
            eprintln!("no system fonts; skipping");
            return;
        }
        let d = dialogue("「今夜は、星が綺麗ね。」", 1.0);
        let d = Dialogue {
            language: Language::Ja,
            ..d
        };
        let frame = UiFrame {
            dialogue: Some(&d),
            choices: &[],
            hovered_choice: None,
            ui_language: Language::Ja,
            toast: Some("クイックセーブしました"),
            show_hint: true,
            playing_movie: false,
            hide_ui: false,
            backlog: None,
            skip_speed: None,
        };
        ui_r.render(&frame);
        let c = ui_r.canvas();
        let bright = (TEXT_RECT.y as u32..(TEXT_RECT.y + 60.0) as u32)
            .flat_map(|y| (TEXT_RECT.x as u32..(TEXT_RECT.x + 500.0) as u32).map(move |x| (x, y)))
            .filter(|&(x, y)| c.pixel(x, y)[0] > 200 && c.pixel(x, y)[3] > 200)
            .count();
        assert!(
            bright > 200,
            "glyph pixels rendered in first line ({bright})"
        );
        // Hint pill in the top-right corner.
        assert!(c.pixel(1880, 45)[3] > 100);
    }
}
