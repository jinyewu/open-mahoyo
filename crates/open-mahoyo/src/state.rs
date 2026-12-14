//! Frozen GUI data contract shared between `storage.rs`, `gui.rs`, and `app.rs`.

use mahoyo_core::Language;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// Number of manual player save slots exposed in the GUI.
pub const NUM_SAVE_SLOTS: usize = 8;

/// Rebindable in-game keyboard actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindableAction {
    Advance,
    CycleLanguage,
    ToggleBilingual,
    Backlog,
    HideUi,
    ToggleHint,
    Auto,
    Skip,
    QuickSave,
    QuickLoad,
    Fullscreen,
}

impl BindableAction {
    pub const ALL: [Self; 11] = [
        Self::Advance,
        Self::CycleLanguage,
        Self::ToggleBilingual,
        Self::Backlog,
        Self::HideUi,
        Self::ToggleHint,
        Self::Auto,
        Self::Skip,
        Self::QuickSave,
        Self::QuickLoad,
        Self::Fullscreen,
    ];
}

/// Customizable keyboard bindings persisted in `config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyBindings {
    pub advance: String,
    pub cycle_language: String,
    pub bilingual: String,
    pub backlog: String,
    pub hide_ui: String,
    pub toggle_hint: String,
    pub auto: String,
    pub skip: String,
    pub quick_save: String,
    pub quick_load: String,
    pub fullscreen: String,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            advance: "Space".into(),
            cycle_language: "L".into(),
            bilingual: "D".into(),
            backlog: "B".into(),
            hide_ui: "V".into(),
            toggle_hint: "H".into(),
            auto: "A".into(),
            skip: "Ctrl".into(),
            quick_save: "F5".into(),
            quick_load: "F9".into(),
            fullscreen: "F".into(),
        }
    }
}

impl KeyBindings {
    pub fn get(&self, action: BindableAction) -> &str {
        match action {
            BindableAction::Advance => &self.advance,
            BindableAction::CycleLanguage => &self.cycle_language,
            BindableAction::ToggleBilingual => &self.bilingual,
            BindableAction::Backlog => &self.backlog,
            BindableAction::HideUi => &self.hide_ui,
            BindableAction::ToggleHint => &self.toggle_hint,
            BindableAction::Auto => &self.auto,
            BindableAction::Skip => &self.skip,
            BindableAction::QuickSave => &self.quick_save,
            BindableAction::QuickLoad => &self.quick_load,
            BindableAction::Fullscreen => &self.fullscreen,
        }
    }

    fn get_mut(&mut self, action: BindableAction) -> &mut String {
        match action {
            BindableAction::Advance => &mut self.advance,
            BindableAction::CycleLanguage => &mut self.cycle_language,
            BindableAction::ToggleBilingual => &mut self.bilingual,
            BindableAction::Backlog => &mut self.backlog,
            BindableAction::HideUi => &mut self.hide_ui,
            BindableAction::ToggleHint => &mut self.toggle_hint,
            BindableAction::Auto => &mut self.auto,
            BindableAction::Skip => &mut self.skip,
            BindableAction::QuickSave => &mut self.quick_save,
            BindableAction::QuickLoad => &mut self.quick_load,
            BindableAction::Fullscreen => &mut self.fullscreen,
        }
    }

    /// Assigns `key` to `action`, swapping with any other action that already used `key`.
    pub fn set(&mut self, action: BindableAction, key: String) {
        let prev = self.get(action).to_owned();
        if prev.eq_ignore_ascii_case(&key) {
            return;
        }
        if let Some(other) = BindableAction::ALL
            .into_iter()
            .find(|&a| a != action && self.get(a).eq_ignore_ascii_case(&key))
        {
            *self.get_mut(other) = prev;
        }
        *self.get_mut(action) = key;
    }

    pub fn action_for(&self, key: &str) -> Option<BindableAction> {
        BindableAction::ALL
            .into_iter()
            .find(|&a| self.get(a).eq_ignore_ascii_case(key))
    }
}

/// Persisted user preferences (`config.json` beside the `saves/` folder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub game_dir: Option<PathBuf>,
    pub language: Language,
    pub secondary_language: Option<Language>,
    pub bgm_volume: f32,
    pub se_volume: f32,
    pub voice_volume: f32,
    pub fullscreen: bool,
    pub steam_playtime: bool,
    pub steam_api_path: Option<PathBuf>,
    pub keybindings: KeyBindings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            game_dir: None,
            language: Language::ZhHans,
            secondary_language: None,
            bgm_volume: 0.85,
            se_volume: 0.90,
            voice_volume: 1.0,
            fullscreen: false,
            steam_playtime: true,
            steam_api_path: None,
            keybindings: KeyBindings::default(),
        }
    }
}

/// Persisted dialogue history entry (with optional voice replay ID and exact VM snapshot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogRecord {
    pub script_name: String,
    pub chapter_label: String,
    pub pc: usize,
    pub speaker: Option<String>,
    pub text: String,
    pub language: Language,
    #[serde(default)]
    pub secondary_text: Option<String>,
    #[serde(default)]
    pub secondary_language: Option<Language>,
    #[serde(default)]
    pub voice_id: Option<String>,
    /// UTF-8 serialized VM snapshot (`Engine::save_state()`) for jumping back to this exact line.
    #[serde(default)]
    pub snapshot: Option<String>,
}

/// Persisted chapter unlock progress (`progress.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgressData {
    pub unlocked_chapters: Vec<String>,
    /// Furthest dialogue `(script_name, pc)` reached per canonical chapter script.
    pub chapter_progress: BTreeMap<String, (String, usize)>,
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
    pub unlocked_chapters: &'a HashSet<String>,
    pub status_message: Option<&'a str>,
}

/// Read-only view passed from `app.rs` into `gui.rs` when rendering the interactive Backlog modal.
#[derive(Debug, Clone, Copy)]
pub struct BacklogModel<'a> {
    pub config: &'a AppConfig,
    pub entries: &'a [BacklogRecord],
    pub chapters: &'a [ChapterEntry],
    pub unlocked_chapters: &'a HashSet<String>,
    pub selected_chapter: Option<&'a str>,
}

/// Read-only view passed from `app.rs` into `gui.rs` when rendering the in-game `Esc` overlay.
#[derive(Debug, Clone, Copy)]
pub struct PauseModel<'a> {
    pub config: &'a AppConfig,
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
    SaveSlot(usize),
    LoadSlot(usize),
    DeleteSlot(usize),
    SetLanguage(Language),
    SetSecondaryLanguage(Option<Language>),
    SetVolumes { bgm: f32, se: f32, voice: f32 },
    SetFullscreen(bool),
    SetSteamPlaytime(bool),
    ResetKeyBindings,
    CloseBacklog,
    SelectBacklogChapter(String),
    ReplayBacklogVoice(usize),
    JumpToBacklog(usize),
    ResumeGame,
    ReturnToLauncher,
    Quit,
}
