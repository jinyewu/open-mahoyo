//! Frozen GUI data contract shared between `storage.rs`, `gui.rs`, and `app.rs`.

use mahoyo_core::Language;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Number of manual player save slots exposed in the GUI.
pub const NUM_SAVE_SLOTS: usize = 8;

/// Visual style for the Launcher screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LauncherStyle {
    /// Full-bleed game title artwork with left-aligned typographic VN menu and slide-in drawers.
    #[default]
    Title,
    /// Minimal native macOS / Linear-style 2-pane sidebar desktop layout.
    Desktop,
}

/// Persisted user preferences (`config.json` beside the `saves/` folder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub game_dir: Option<PathBuf>,
    pub language: Language,
    pub bgm_volume: f32,
    pub se_volume: f32,
    pub voice_volume: f32,
    pub fullscreen: bool,
    pub launcher_style: LauncherStyle,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            game_dir: None,
            language: Language::ZhHans,
            bgm_volume: 0.85,
            se_volume: 0.90,
            voice_volume: 1.0,
            fullscreen: false,
            launcher_style: LauncherStyle::Title,
        }
    }
}

/// Validation result for the currently configured Steam 1.1 game directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameDirStatus {
    Unset,
    Valid {
        path: PathBuf,
        hfa_count: usize,
        chs_count: usize,
    },
    Invalid {
        path: PathBuf,
        reason: String,
    },
}

impl GameDirStatus {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }

    pub fn path(&self) -> Option<&PathBuf> {
        match self {
            Self::Unset => None,
            Self::Valid { path, .. } | Self::Invalid { path, .. } => Some(path),
        }
    }
}

/// Metadata stored alongside each manual save slot (`slot-01.meta.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSlotInfo {
    /// 1-based slot index (`1..=NUM_SAVE_SLOTS`).
    pub slot: usize,
    pub script_name: String,
    pub chapter_label: String,
    pub speaker: Option<String>,
    pub excerpt: String,
    pub language: Language,
    /// Seconds since Unix epoch when saved.
    pub saved_at_secs: u64,
}

/// Playable chapter entry point exposed in the Launcher's Chapter tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChapterEntry {
    pub script: &'static str,
    pub zh_hans: &'static str,
    pub zh_hant: &'static str,
    pub ja: &'static str,
    pub en: &'static str,
}

impl ChapterEntry {
    pub const fn label(self, lang: Language) -> &'static str {
        match lang {
            Language::ZhHans => self.zh_hans,
            Language::ZhHant => self.zh_hant,
            Language::Ja => self.ja,
            Language::En => self.en,
        }
    }
}

/// Read-only view passed from `app.rs` into `gui.rs` when rendering the Launcher.
#[derive(Debug, Clone, Copy)]
pub struct LauncherModel<'a> {
    pub config: &'a AppConfig,
    pub dir_status: &'a GameDirStatus,
    pub has_auto_save: bool,
    pub auto_save_hint: Option<&'a SaveSlotInfo>,
    pub slots: &'a [Option<SaveSlotInfo>],
    pub chapters: &'a [ChapterEntry],
    pub status_message: Option<&'a str>,
}

/// Read-only view passed from `app.rs` into `gui.rs` when rendering the in-game `Esc` overlay.
#[derive(Debug, Clone, Copy)]
pub struct PauseModel<'a> {
    pub config: &'a AppConfig,
    pub script_name: &'a str,
    pub is_demo: bool,
    pub slots: &'a [Option<SaveSlotInfo>],
    pub status_message: Option<&'a str>,
}

/// Actions emitted by `gui.rs` and executed by `app.rs`.
#[derive(Debug, Clone, PartialEq)]
pub enum GuiAction {
    PickGameDir,
    AutoDetectGameDir,
    ContinueAutoSave,
    StartNewGame,
    StartChapter(String),
    StartDemo,
    SaveSlot(usize),
    LoadSlot(usize),
    DeleteSlot(usize),
    SetLanguage(Language),
    SetVolumes { bgm: f32, se: f32, voice: f32 },
    SetFullscreen(bool),
    SetLauncherStyle(LauncherStyle),
    ResumeGame,
    ReturnToLauncher,
    Quit,
}
