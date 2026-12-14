//! Frozen cross-crate contract for `open-mahoyo`, a native Rust macOS engine
//! for Steam *Witch on the Holy Night* (App ID 2052410).
//!
//! Conventions frozen before parallel implementation:
//! - Logical canvas: `1920 x 1080`, origin `(0.0, 0.0)` at top-left, `+X` right, `+Y` down.
//! - Images: `RGBA8` in sRGB color space, straight (non-premultiplied) alpha.
//! - Layers are sorted ascending by `z` (larger `z` renders on top), tie-broken by `LayerId`.
//! - Time is injected by the host via `Engine::step(dt, events)`; the VM never reads wall-clock time.
//! - `SceneSnapshot` is idempotent visual state; `MediaCommand`s are one-shot edge triggers.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

pub const LOGICAL_WIDTH: u32 = 1920;
pub const LOGICAL_HEIGHT: u32 = 1080;

/// Supported Steam 1.1 languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Language {
    Ja,
    En,
    #[default]
    ZhHans,
    ZhHant,
}

impl Language {
    /// BCP-47 language tag.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ja => "ja",
            Self::En => "en",
            Self::ZhHans => "zh-Hans",
            Self::ZhHant => "zh-Hant",
        }
    }

    /// HuneX Steam 1.1 suffix (`ja`, `en`, `zc`, `zt`).
    pub const fn hunex_suffix(self) -> &'static str {
        match self {
            Self::Ja => "ja",
            Self::En => "en",
            Self::ZhHans => "zc",
            Self::ZhHant => "zt",
        }
    }

    pub const fn all() -> [Self; 4] {
        [Self::Ja, Self::En, Self::ZhHans, Self::ZhHant]
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Canonical virtual asset identifier (lowercase slash-separated, e.g. `"bg/mansion_night"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AssetId(pub String);

impl AssetId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Decoded RGBA8 sRGB image (straight alpha).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, AssetError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| AssetError::Decode("image dimensions overflow".into()))?;
        if pixels.len() != expected {
            return Err(AssetError::Decode(format!(
                "expected {expected} RGBA bytes for {width}x{height}, got {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels: Arc::from(pixels),
        })
    }
}

/// Glyph metrics in a bitmap font atlas (`.ccit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphEntry {
    pub codepoint: u32,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub advance: u16,
}

/// Decoded `.ccit` bitmap font atlas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontAtlasData {
    pub glyphs: Vec<GlyphEntry>,
    pub atlas: RgbaImage,
}

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("asset not found: {0}")]
    NotFound(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("invalid Steam game directory: {0}")]
    InvalidGameDir(String),
}

/// Byte-range location inside a host archive file for zero-copy streaming of large assets
/// (such as multi-hundred-MiB MP4 movies inside `.hfa` archives).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetSlice {
    pub path: PathBuf,
    pub offset: u64,
    pub len: u64,
}

/// Read-only asset provider shared by VM, renderer, and media layers.
pub trait AssetSource: Send + Sync {
    fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError>;
    fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError>;
    fn exists(&self, id: &AssetId) -> bool;

    /// Optional raw file slice for zero-copy streaming without buffering the full asset in memory.
    fn open_slice(&self, _id: &AssetId) -> Option<AssetSlice> {
        None
    }
}

/// Stable identifier for a visual layer on the 1920x1080 logical stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LayerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform2D {
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotation_rad: f32,
    /// Normalized anchor in `[0.0, 1.0]` (`0.0` = top/left, `0.5` = center).
    pub anchor_x: f32,
    pub anchor_y: f32,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_rad: 0.0,
            anchor_x: 0.0,
            anchor_y: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorRgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorRgba {
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::WHITE
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    pub texture: AssetId,
    pub z: i32,
    pub transform: Transform2D,
    pub opacity: f32,
    pub tint: ColorRgba,
    pub blend: BlendMode,
    pub visible: bool,
    /// Optional normalized UV crop `[u0, v0, u1, v1]` in `[0.0, 1.0]` (`None` = full texture).
    #[serde(default)]
    pub uv_rect: Option<[f32; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dialogue {
    pub speaker: Option<String>,
    pub text: String,
    pub language: Language,
    #[serde(default)]
    pub secondary_text: Option<String>,
    #[serde(default)]
    pub secondary_language: Option<Language>,
    pub page_break: bool,
    pub voice_id: Option<AssetId>,
    /// Text reveal fraction in `[0.0, 1.0]`.
    pub reveal_progress: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub index: usize,
    pub label: String,
    pub enabled: bool,
}

/// Complete idempotent visual state for a single frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub script_name: String,
    pub pc: usize,
    pub clear_color: ColorRgba,
    pub layers: Vec<Layer>,
    pub dialogue: Option<Dialogue>,
    pub choices: Vec<Choice>,
    pub fade_overlay: ColorRgba,
    pub active_movie: Option<AssetId>,
}

impl Default for SceneSnapshot {
    fn default() -> Self {
        Self {
            script_name: String::new(),
            pc: 0,
            clear_color: ColorRgba::BLACK,
            layers: Vec::new(),
            dialogue: None,
            choices: Vec::new(),
            fade_overlay: ColorRgba::TRANSPARENT,
            active_movie: None,
        }
    }
}

/// One-shot media commands emitted during `Engine::step`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MediaCommand {
    PlayBgm {
        asset: AssetId,
        loop_audio: bool,
        volume: f32,
        fade_ms: u32,
    },
    StopBgm {
        fade_ms: u32,
    },
    PlaySe {
        channel: u8,
        asset: AssetId,
        volume: f32,
    },
    StopSe {
        channel: Option<u8>,
    },
    PlayVoice {
        asset: AssetId,
        volume: f32,
    },
    StopVoice,
    PlayMovie {
        asset: AssetId,
    },
    StopMovie,
}

/// Host input and media completion events fed into `Engine::step`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    Advance,
    SelectChoice(usize),
    SetLanguage(Language),
    SetSecondaryLanguage(Option<Language>),
    SkipHeld(bool),
    /// Adjusts hold-to-skip speed tier (`0` = 1x .. `4` = MAX).
    SetSkipSpeed(u8),
    ToggleAuto,
    QuickSave(u32),
    QuickLoad(u32),
    MovieFinished(AssetId),
    VoiceFinished(AssetId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    Running,
    WaitingForInput,
    WaitingForChoice,
    PlayingMovie,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameOutput {
    pub scene: SceneSnapshot,
    pub media: Vec<MediaCommand>,
    pub status: RunStatus,
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("asset error: {0}")]
    Asset(#[from] AssetError),
    #[error("script error in {script} at pc {pc}: {message}")]
    Script {
        script: String,
        pc: usize,
        message: String,
    },
    #[error("unimplemented opcode 0x{opcode:04X} in {script} at pc {pc}")]
    UnimplementedOpcode {
        script: String,
        pc: usize,
        opcode: u16,
    },
    #[error("save/load error: {0}")]
    Save(String),
}

/// Core game engine contract implemented by `mahoyo-vm` and consumed by `open-mahoyo`.
pub trait Engine {
    fn step(&mut self, dt: Duration, events: &[InputEvent]) -> Result<FrameOutput, EngineError>;
    fn current_snapshot(&self) -> SceneSnapshot;
    fn save_state(&self) -> Result<Vec<u8>, EngineError>;
    fn load_state(&mut self, bytes: &[u8]) -> Result<(), EngineError>;

    /// Current script display language, if tracked by the engine.
    fn language(&self) -> Option<Language> {
        None
    }
}

/// Summary produced by `--inspect <game_dir>` without loading full archive payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionReport {
    pub game_root: String,
    pub exe_found: bool,
    pub exe_sha256: Option<String>,
    pub exe_matches_steam11: bool,
    pub hfa_count: usize,
    pub total_entries: usize,
    pub chs_parsed: usize,
    pub chs_failed: usize,
    pub languages_detected: Vec<Language>,
    pub sample_entries: Vec<String>,
    pub notes: Vec<String>,
}
