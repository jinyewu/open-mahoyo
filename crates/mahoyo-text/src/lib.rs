//! Bitmap (.ccit) and CJK/JP/EN font layout and dialogue box rasterizer.
//! Owned by Claude.
//!
//! - [`fonts`]: macOS system CJK font discovery + lazy `fontdue` fallback stack.
//! - [`layout`]: line wrapping with kinsoku (禁則) rules.
//! - [`bitmap`]: `.ccit` [`mahoyo_core::FontAtlasData`] glyph lookup and blitting.
//! - [`dialogue`]: starry-night dialogue/choice UI rendered into a 1920x1080 RGBA overlay.

pub mod bitmap;
pub mod canvas;
pub mod dialogue;
pub mod fonts;
pub mod layout;
pub mod strings;

pub use bitmap::BitmapFont;
pub use canvas::{Canvas, Rect, Rgba8};
pub use dialogue::{
    BacklogEntry, BacklogView, DialogueRenderer, UiFrame, choice_rects, hit_test_choice,
    sanitize_hunex_text, visible_chars,
};
pub use fonts::{FontRole, FontStack};
pub use layout::{Line, wrap_lines};
pub use strings::{
    UiMessage, backlog_empty, backlog_title, hint_text, language_label, movie_skip_hint,
};
