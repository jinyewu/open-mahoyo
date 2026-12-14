//! Cross-platform `winit` application: unified Launcher + 60 Hz fixed-step VN runtime +
//! `egui` pause/settings overlay.

use crate::gui::{GuiLayer, NavKey};
use crate::input::{Action, confirm_action, key_action, key_to_binding, next_language};
use crate::state::{
    AppConfig, BacklogModel, BacklogRecord, BindableAction, ChapterEntry, GameDirStatus, GuiAction,
    KeyBindings, LauncherModel, PauseModel, SaveSlotInfo,
};
use crate::steam::SteamPresence;
use crate::storage::{self, ProgressState};
use mahoyo_assets::{SteamAssetSource, SyntheticAssetSource};
use mahoyo_core::{
    AssetId, AssetSource, BlendMode, ColorRgba, Engine, FrameOutput, InputEvent, Language, Layer,
    LayerId, MediaCommand, RgbaImage, RunStatus, SceneSnapshot, Transform2D,
};
use mahoyo_media::{Bus, MediaPlayer};
use mahoyo_render::{FrameStatus, Renderer};
use mahoyo_text::{DialogueRenderer, UiFrame, UiMessage, hit_test_choice, sanitize_hunex_text};
use mahoyo_vm::{DemoEngine, MahoyoRuntime};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

/// Fixed simulation step (60 Hz).
pub const STEP: Duration = Duration::from_nanos(16_666_667);
const MAX_STEPS_PER_FRAME: u32 = 8;
const TOAST_TIME: Duration = Duration::from_millis(1800);
const MAX_BACKLOG: usize = 300;
const LAUNCHER_CLEAR: ColorRgba = ColorRgba {
    r: 0.04,
    g: 0.045,
    b: 0.06,
    a: 1.0,
};

#[derive(Debug, Clone)]
pub enum LaunchMode {
    Launcher,
    Game {
        dir: PathBuf,
        script: Option<String>,
        resume: bool,
    },
    Demo,
}

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub lang_override: Option<Language>,
    pub smoke_frames: Option<u64>,
    pub fullscreen: bool,
    pub mute: bool,
    pub steam_api_path: Option<PathBuf>,
}

struct PlaySession {
    engine: Box<dyn Engine>,
    assets: Arc<dyn AssetSource>,
    steam_source: Option<Arc<SteamAssetSource>>,
    media: MediaPlayer,
    out: FrameOutput,
    pending: Vec<InputEvent>,
    last_tick: Option<Instant>,
    accumulator: Duration,
    hovered: Option<usize>,
    toast: Option<(String, Instant)>,
    halted: bool,
    show_hint: bool,
    hide_ui: bool,
    skip_held: bool,
    skip_speed: u8,
    backlog: Vec<BacklogRecord>,
    backlog_open: bool,
    backlog_view_chapter: Option<String>,
    backlog_view_entries: Vec<BacklogRecord>,
    scroll_accum: f32,
    last_logged_key: Option<(String, usize)>,
    last_unlocked_script: String,
    pause_open: bool,
    is_demo: bool,
    auto_save_dirty: bool,
    auto_saved: bool,
    save_path: PathBuf,
    auto_save_path: Option<PathBuf>,
    title_prefix: String,
}

struct App {
    config: AppConfig,
    opts: RunOptions,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gui: Option<GuiLayer>,
    ui: DialogueRenderer,
    dir_status: GameDirStatus,
    launcher_source: Option<Arc<SteamAssetSource>>,
    launcher_fallback: Arc<SyntheticAssetSource>,
    launcher_scene: SceneSnapshot,
    launcher_bg_img: Option<RgbaImage>,
    launcher_logo_img: Option<RgbaImage>,
    artwork_dirty: bool,
    chapters: Vec<ChapterEntry>,
    progress: ProgressState,
    progress_dirty: bool,
    last_secondary_language: Language,
    slots: Vec<Option<SaveSlotInfo>>,
    has_auto_save: bool,
    auto_save_hint: Option<SaveSlotInfo>,
    status_message: Option<String>,
    play: Option<PlaySession>,
    steam: Option<SteamPresence>,
    last_steam_tick: Instant,
    frames: u64,
    failure: Option<String>,
    last_title: String,
}

pub fn run(mode: LaunchMode, opts: RunOptions) -> Result<(), String> {
    let mut config = storage::load_config();
    if let Some(lang) = opts.lang_override {
        config.language = lang;
    }
    if opts.fullscreen {
        config.fullscreen = true;
    }

    let mut ui = DialogueRenderer::with_system_fonts();
    if ui.has_fonts() {
        ui.warm_up(config.language);
        if let Some(sec) = config.secondary_language {
            ui.warm_up(sec);
        }
    } else {
        warn!("no system CJK fonts found; dialogue text will not be drawn");
    }

    let last_secondary_language = config.secondary_language.unwrap_or(Language::Ja);
    let progress = storage::load_progress_state();
    let mut app = App {
        config,
        opts,
        window: None,
        renderer: None,
        gui: None,
        ui,
        dir_status: GameDirStatus::Unset,
        launcher_source: None,
        launcher_fallback: Arc::new(SyntheticAssetSource::new()),
        launcher_scene: fallback_launcher_scene(),
        launcher_bg_img: None,
        launcher_logo_img: None,
        artwork_dirty: true,
        chapters: Vec::new(),
        progress,
        progress_dirty: false,
        last_secondary_language,
        slots: Vec::new(),
        has_auto_save: false,
        auto_save_hint: None,
        status_message: None,
        play: None,
        steam: None,
        last_steam_tick: Instant::now(),
        frames: 0,
        failure: None,
        last_title: String::new(),
    };
    app.refresh_saves();

    match mode {
        LaunchMode::Launcher => {
            if let Some(dir) = app.config.game_dir.clone() {
                app.set_game_dir(dir, false);
            } else if let Some(dir) = storage::detect_steam_game_dir() {
                app.set_game_dir(dir, true);
            }
        }
        LaunchMode::Game {
            dir,
            script,
            resume,
        } => {
            app.set_game_dir(dir, true);
            app.start_steam_session(script.as_deref(), resume, None)?;
        }
        LaunchMode::Demo => {
            app.start_demo_session();
        }
    }

    let event_loop = EventLoop::new().map_err(|e| format!("event loop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("event loop: {e}"))?;
    app.auto_save_on_exit();
    match app.failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

impl App {
    fn refresh_saves(&mut self) {
        self.slots = storage::list_save_slots();
        self.has_auto_save = storage::save_path("game-auto").is_file();
        self.auto_save_hint = if self.has_auto_save {
            storage::load_auto_save_meta()
        } else {
            None
        };
    }

    fn save_config_quiet(&self) {
        if let Err(err) = storage::save_config(&self.config) {
            warn!(%err, "failed to save config.json");
        }
    }

    fn set_game_dir(&mut self, path: PathBuf, persist: bool) {
        let status = storage::validate_game_dir(&path);
        if status.is_valid()
            && let Ok(src) = SteamAssetSource::open(&path)
        {
            let src = Arc::new(src);
            self.chapters = storage::available_chapters(&src);
            self.launcher_source = Some(src);
            self.reload_launcher_artwork();
            self.config.game_dir = Some(path);
            if persist {
                self.save_config_quiet();
            }
        } else {
            self.chapters = Vec::new();
            self.launcher_source = None;
            self.reload_launcher_artwork();
        }
        self.dir_status = status;
    }

    fn reload_launcher_artwork(&mut self) {
        if let Some(src) = &self.launcher_source {
            let bg_id = ["title_bg1.cbg", "title_bg2.cbg"]
                .into_iter()
                .map(AssetId::new)
                .find(|id| src.exists(id));
            if let Some(bg_id) = bg_id {
                self.launcher_bg_img = src.load_image(&bg_id).ok();
                self.launcher_scene = scene_for_bg(bg_id);
            } else {
                self.launcher_bg_img = self
                    .launcher_fallback
                    .load_image(&AssetId::new("bg/starry_mansion"))
                    .ok();
                self.launcher_scene = fallback_launcher_scene();
            }
            let suffix = self.config.language.hunex_suffix();
            let logo_candidates = [
                format!("title_titlelogo_{suffix}.cbg"),
                "title_titlelogo_ja.cbg".to_string(),
            ];
            self.launcher_logo_img = logo_candidates
                .into_iter()
                .map(AssetId::new)
                .find_map(|id| src.load_image(&id).ok());
        } else {
            self.launcher_bg_img = self
                .launcher_fallback
                .load_image(&AssetId::new("bg/starry_mansion"))
                .ok();
            self.launcher_logo_img = None;
            self.launcher_scene = fallback_launcher_scene();
        }
        self.artwork_dirty = true;
    }

    fn apply_volumes_to(&self, media: &MediaPlayer) {
        media
            .audio()
            .set_bus_volume(Bus::Bgm, self.config.bgm_volume);
        media.audio().set_bus_volume(Bus::Se, self.config.se_volume);
        media
            .audio()
            .set_bus_volume(Bus::Voice, self.config.voice_volume);
    }

    fn new_media(&self, assets: Arc<dyn AssetSource>) -> MediaPlayer {
        let media = if self.opts.mute {
            MediaPlayer::disabled(assets)
        } else {
            MediaPlayer::new(assets)
        };
        self.apply_volumes_to(&media);
        media
    }

    fn start_steam_session(
        &mut self,
        script: Option<&str>,
        resume_auto: bool,
        load_slot: Option<usize>,
    ) -> Result<(), String> {
        let dir = self
            .dir_status
            .path()
            .cloned()
            .or_else(|| self.config.game_dir.clone())
            .ok_or_else(|| "Steam game directory is not configured".to_string())?;
        let source = Arc::new(
            SteamAssetSource::open(&dir)
                .map_err(|e| format!("cannot open {}: {e}", dir.display()))?,
        );
        self.chapters = storage::available_chapters(&source);
        let mut engine =
            MahoyoRuntime::from_steam_script(Arc::clone(&source), self.config.language, script)
                .map_err(|e| format!("failed to start runtime: {e}"))?;

        let auto_path = storage::save_path("game-auto");
        let mut auto_save_dirty = !auto_path.exists();
        let mut initial_toast = None;
        let mut restored_backlog: Vec<BacklogRecord> = Vec::new();

        if let Some(slot) = load_slot {
            let bytes = storage::read_slot_save(slot)?;
            engine
                .load_state(&bytes)
                .map_err(|e| format!("failed to load slot {slot}: {e}"))?;
            restored_backlog = storage::load_backlog(&storage::slot_save_path(slot));
            auto_save_dirty = true;
            initial_toast = Some(UiMessage::QuickLoaded);
        } else if resume_auto && let Ok(bytes) = std::fs::read(&auto_path) {
            match engine.load_state(&bytes) {
                Ok(()) => {
                    restored_backlog = storage::load_backlog(&auto_path);
                    auto_save_dirty = true;
                    initial_toast = Some(UiMessage::AutoResumed);
                    info!(path = %auto_path.display(), "resumed from auto-save");
                }
                Err(err) => warn!(%err, "failed to load auto-save; starting fresh"),
            }
        }

        let lang = engine.language();
        if lang != self.config.language {
            self.config.language = lang;
            self.ui.warm_up(lang);
            if let Some(gui) = &mut self.gui {
                gui.set_language(lang);
            }
        }

        let scene = engine.current_snapshot();
        storage::unlock_chapter_for_script(&mut self.progress, &scene.script_name);
        let initial_script = scene.script_name.clone();
        let last_logged_key = dialogue_pos_from(&scene, &restored_backlog);
        if let Some((script, pc)) = last_logged_key.as_ref()
            && storage::record_chapter_progress(&mut self.progress, script, *pc)
        {
            self.progress_dirty = true;
        }
        let steam_source = Arc::clone(&source);
        let assets: Arc<dyn AssetSource> = source;
        let media = self.new_media(Arc::clone(&assets));
        let mut play = PlaySession {
            engine: Box::new(engine),
            assets,
            steam_source: Some(steam_source),
            media,
            out: FrameOutput {
                scene,
                media: Vec::new(),
                status: RunStatus::Running,
            },
            pending: vec![InputEvent::SetSecondaryLanguage(
                self.config.secondary_language,
            )],
            last_tick: None,
            accumulator: Duration::ZERO,
            hovered: None,
            toast: None,
            halted: false,
            show_hint: false,
            hide_ui: false,
            skip_held: false,
            skip_speed: 0,
            backlog: restored_backlog,
            backlog_open: false,
            backlog_view_chapter: None,
            backlog_view_entries: Vec::new(),
            scroll_accum: 0.0,
            last_logged_key,
            last_unlocked_script: initial_script,
            pause_open: false,
            is_demo: false,
            auto_save_dirty,
            auto_saved: false,
            save_path: storage::save_path("game-quick"),
            auto_save_path: Some(auto_path),
            title_prefix: "open-mahoyo · 魔法使いの夜".into(),
        };
        if let Some(msg) = initial_toast {
            play.toast = Some((
                msg.text(self.config.language).to_owned(),
                Instant::now() + TOAST_TIME,
            ));
        }
        if let Some(r) = &mut self.renderer {
            r.clear_video_frame();
        }
        self.status_message = None;
        self.play = Some(play);
        self.sync_steam_presence();
        Ok(())
    }

    fn start_demo_session(&mut self) {
        let engine = DemoEngine::new(self.config.language);
        let scene = engine.current_snapshot();
        let assets: Arc<dyn AssetSource> = Arc::new(SyntheticAssetSource::new());
        let media = self.new_media(Arc::clone(&assets));
        if let Some(r) = &mut self.renderer {
            r.clear_video_frame();
        }
        self.status_message = None;
        self.play = Some(PlaySession {
            engine: Box::new(engine),
            assets,
            steam_source: None,
            media,
            out: FrameOutput {
                scene,
                media: Vec::new(),
                status: RunStatus::Running,
            },
            pending: vec![InputEvent::SetSecondaryLanguage(
                self.config.secondary_language,
            )],
            last_tick: None,
            accumulator: Duration::ZERO,
            hovered: None,
            toast: None,
            halted: false,
            show_hint: false,
            hide_ui: false,
            skip_held: false,
            skip_speed: 0,
            backlog: Vec::new(),
            backlog_open: false,
            backlog_view_chapter: None,
            backlog_view_entries: Vec::new(),
            scroll_accum: 0.0,
            last_logged_key: None,
            last_unlocked_script: String::new(),
            pause_open: false,
            is_demo: true,
            auto_save_dirty: false,
            auto_saved: false,
            save_path: storage::save_path("demo-quick"),
            auto_save_path: None,
            title_prefix: "open-mahoyo · demo".into(),
        });
    }

    fn flush_progress_if_dirty(&mut self) {
        if self.progress_dirty {
            if let Err(err) = storage::save_progress_state(&self.progress) {
                warn!(%err, "failed to save progress.json");
            }
            self.progress_dirty = false;
        }
    }

    fn auto_save_on_exit(&mut self) {
        self.flush_progress_if_dirty();
        let Some(play) = self.play.as_mut() else {
            return;
        };
        if play.auto_saved
            || self.opts.smoke_frames.is_some()
            || play.halted
            || self.frames == 0
            || !play.auto_save_dirty
            || play.out.status == RunStatus::Finished
        {
            return;
        }
        let Some(path) = &play.auto_save_path else {
            return;
        };
        play.auto_saved = true;
        if let Ok(bytes) = play.engine.save_state()
            && storage::write_file_atomic(path, &bytes).is_ok()
        {
            let info = storage::build_slot_info(0, &play.out.scene, self.config.language);
            let _ = storage::write_auto_save_meta(&info);
            if let Err(err) = storage::write_backlog(path, &play.backlog) {
                warn!(%err, path = %path.display(), "failed to write auto-save backlog");
            }
            info!(path = %path.display(), "auto-saved on exit");
        }
    }

    fn sync_steam_presence(&mut self) {
        let should_connect = self.config.steam_playtime
            && self.opts.smoke_frames.is_none()
            && self.play.as_ref().is_some_and(|p| !p.is_demo);
        if should_connect {
            if self.steam.is_none() {
                let explicit = self
                    .opts
                    .steam_api_path
                    .as_deref()
                    .or(self.config.steam_api_path.as_deref());
                let game_dir = self
                    .dir_status
                    .path()
                    .map(PathBuf::as_path)
                    .or(self.config.game_dir.as_deref());
                self.steam = SteamPresence::connect(explicit, game_dir);
                self.last_steam_tick = Instant::now();
            }
        } else {
            self.steam = None;
        }
    }

    fn return_to_launcher(&mut self) {
        self.steam = None;
        self.auto_save_on_exit();
        if let Some(mut play) = self.play.take() {
            play.media.stop_movie();
            play.media.apply(&[
                MediaCommand::StopBgm { fade_ms: 0 },
                MediaCommand::StopVoice,
                MediaCommand::StopSe { channel: None },
            ]);
        }
        if let Some(r) = &mut self.renderer {
            r.clear_video_frame();
        }
        self.refresh_saves();
        if self.launcher_source.is_none()
            && let Some(dir) = self.config.game_dir.clone()
        {
            self.set_game_dir(dir, false);
        }
        self.status_message = None;
        self.update_window_title("open-mahoyo");
    }

    fn update_window_title(&mut self, title: &str) {
        if title != self.last_title {
            self.last_title = title.to_owned();
            if let Some(w) = &self.window {
                w.set_title(title);
            }
        }
    }

    fn apply_fullscreen(&mut self, fullscreen: bool) {
        self.config.fullscreen = fullscreen;
        if let Some(w) = &self.window {
            let mode = fullscreen.then_some(Fullscreen::Borderless(None));
            w.set_fullscreen(mode);
        }
        self.save_config_quiet();
    }

    fn set_language(&mut self, lang: Language) {
        self.config.language = lang;
        self.ui.warm_up(lang);
        if let Some(gui) = &mut self.gui {
            gui.set_language(lang);
        }
        if self.play.is_none() {
            self.reload_launcher_artwork();
        }
        if let Some(play) = self.play.as_mut() {
            play.auto_save_dirty = true;
            if play.pause_open {
                let _ = play
                    .engine
                    .step(Duration::ZERO, &[InputEvent::SetLanguage(lang)]);
                play.out.scene = play.engine.current_snapshot();
                play.record_backlog(lang);
            } else {
                play.pending.push(InputEvent::SetLanguage(lang));
            }
        }
        self.save_config_quiet();
    }

    fn set_secondary_language(&mut self, sec: Option<Language>) {
        self.config.secondary_language = sec;
        if let Some(lang) = sec {
            self.last_secondary_language = lang;
            self.ui.warm_up(lang);
        }
        if let Some(play) = self.play.as_mut() {
            if play.pause_open {
                let _ = play
                    .engine
                    .step(Duration::ZERO, &[InputEvent::SetSecondaryLanguage(sec)]);
                play.out.scene = play.engine.current_snapshot();
                play.record_backlog(self.config.language);
            } else {
                play.pending.push(InputEvent::SetSecondaryLanguage(sec));
            }
        }
        self.save_config_quiet();
    }

    fn handle_gui_actions(&mut self, actions: Vec<GuiAction>, event_loop: &ActiveEventLoop) {
        for action in actions {
            match action {
                GuiAction::PickGameDir => {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.set_game_dir(folder, true);
                        self.status_message = None;
                    }
                }
                GuiAction::AutoDetectGameDir => {
                    if let Some(folder) = storage::detect_steam_game_dir() {
                        self.set_game_dir(folder, true);
                        self.status_message = None;
                    } else {
                        self.status_message = Some(
                            "Could not auto-detect Steam install (App ID 2052410). Use Browse…"
                                .into(),
                        );
                    }
                }
                GuiAction::ContinueAutoSave => {
                    if let Err(err) = self.start_steam_session(None, true, None) {
                        self.status_message = Some(err);
                    }
                }
                GuiAction::StartNewGame => {
                    if let Err(err) = self.start_steam_session(None, false, None) {
                        self.status_message = Some(err);
                    }
                }
                GuiAction::StartChapter(script) => {
                    if let Err(err) = self.start_steam_session(Some(&script), false, None) {
                        self.status_message = Some(err);
                    }
                }
                GuiAction::SaveSlot(slot) => {
                    let result = if let Some(play) = self.play.as_ref() {
                        if play.is_demo {
                            Err("Save slots are disabled in demo mode".into())
                        } else {
                            play.engine
                                .save_state()
                                .map_err(|e| e.to_string())
                                .and_then(|bytes| {
                                    let info = storage::build_slot_info(
                                        slot,
                                        &play.out.scene,
                                        self.config.language,
                                    );
                                    storage::write_slot_save(slot, &bytes, &info)?;
                                    if let Err(err) = storage::write_backlog(
                                        &storage::slot_save_path(slot),
                                        &play.backlog,
                                    ) {
                                        warn!(%err, slot, "failed to write slot backlog");
                                    }
                                    Ok(())
                                })
                        }
                    } else {
                        Err("No active game".into())
                    };
                    match result {
                        Ok(()) => {
                            self.flush_progress_if_dirty();
                            self.refresh_saves();
                            self.status_message = Some(format!("Saved to slot {slot:02}"));
                        }
                        Err(err) => self.status_message = Some(err),
                    }
                }
                GuiAction::LoadSlot(slot) => {
                    if self.play.is_some() {
                        self.load_slot_into_active(slot);
                    } else if let Err(err) = self.start_steam_session(None, false, Some(slot)) {
                        self.status_message = Some(err);
                    }
                }
                GuiAction::DeleteSlot(slot) => match storage::delete_slot_save(slot) {
                    Ok(()) => {
                        self.refresh_saves();
                        self.status_message = Some(format!("Deleted slot {slot:02}"));
                    }
                    Err(err) => self.status_message = Some(err),
                },
                GuiAction::SetLanguage(lang) => self.set_language(lang),
                GuiAction::SetSecondaryLanguage(sec) => self.set_secondary_language(sec),
                GuiAction::SetVolumes { bgm, se, voice } => {
                    self.config.bgm_volume = bgm.clamp(0.0, 1.0);
                    self.config.se_volume = se.clamp(0.0, 1.0);
                    self.config.voice_volume = voice.clamp(0.0, 1.0);
                    if let Some(play) = &self.play {
                        self.apply_volumes_to(&play.media);
                    }
                    self.save_config_quiet();
                }
                GuiAction::SetFullscreen(fs) => self.apply_fullscreen(fs),
                GuiAction::SetSteamPlaytime(enabled) => {
                    self.config.steam_playtime = enabled;
                    self.save_config_quiet();
                    self.sync_steam_presence();
                }
                GuiAction::ResetKeyBindings => {
                    self.config.keybindings = KeyBindings::default();
                    self.save_config_quiet();
                }
                GuiAction::CloseBacklog => {
                    if let Some(play) = self.play.as_mut() {
                        play.backlog_open = false;
                        play.scroll_accum = 0.0;
                        play.last_tick = Some(Instant::now());
                        play.accumulator = Duration::ZERO;
                    }
                }
                GuiAction::SelectBacklogChapter(chapter) => {
                    self.load_backlog_view_chapter(&chapter);
                }
                GuiAction::ReplayBacklogVoice(idx) => {
                    if let Some(play) = self.play.as_mut()
                        && let Some(voice) = play
                            .backlog_view_entries
                            .get(idx)
                            .and_then(|e| e.voice_id.as_ref())
                            .cloned()
                    {
                        play.media.apply(&[MediaCommand::PlayVoice {
                            asset: AssetId::new(voice),
                            volume: 1.0,
                        }]);
                    }
                }
                GuiAction::JumpToBacklog(idx) => self.jump_to_backlog(idx),
                GuiAction::ResumeGame => {
                    if let Some(play) = self.play.as_mut() {
                        play.pause_open = false;
                        play.last_tick = Some(Instant::now());
                        play.accumulator = Duration::ZERO;
                    }
                    self.status_message = None;
                }
                GuiAction::ReturnToLauncher => self.return_to_launcher(),
                GuiAction::Quit => {
                    self.steam = None;
                    self.auto_save_on_exit();
                    event_loop.exit();
                }
            }
        }
    }

    fn load_slot_into_active(&mut self, slot: usize) {
        let bytes = match storage::read_slot_save(slot) {
            Ok(b) => b,
            Err(err) => {
                self.status_message = Some(err);
                return;
            }
        };
        let Some(play) = self.play.as_mut() else {
            return;
        };
        if play.is_demo {
            self.status_message = Some("Cannot load game slots in demo mode".into());
            return;
        }
        match play.engine.load_state(&bytes) {
            Ok(()) => {
                play.media.apply(&[
                    MediaCommand::StopVoice,
                    MediaCommand::StopSe { channel: None },
                ]);
                play.media.stop_movie();
                if let Some(r) = &mut self.renderer {
                    r.clear_video_frame();
                }
                if let Some(lang) = play.engine.language()
                    && lang != self.config.language
                {
                    self.config.language = lang;
                    self.ui.warm_up(lang);
                    if let Some(gui) = &mut self.gui {
                        gui.set_language(lang);
                    }
                }
                let restored = storage::load_backlog(&storage::slot_save_path(slot));
                play.out.scene = play.engine.current_snapshot();
                play.last_logged_key = dialogue_pos_from(&play.out.scene, &restored);
                play.backlog = restored;
                play.last_unlocked_script = play.out.scene.script_name.clone();
                storage::unlock_chapter_for_script(&mut self.progress, &play.out.scene.script_name);
                if let Some((script, pc)) = play.last_logged_key.as_ref()
                    && storage::record_chapter_progress(&mut self.progress, script, *pc)
                {
                    self.progress_dirty = true;
                }
                play.pending.push(InputEvent::SetSecondaryLanguage(
                    self.config.secondary_language,
                ));
                play.auto_save_dirty = true;
                play.halted = false;
                play.hovered = None;
                play.pause_open = false;
                play.last_tick = Some(Instant::now());
                play.accumulator = Duration::ZERO;
                play.toast = Some((
                    UiMessage::QuickLoaded.text(self.config.language).to_owned(),
                    Instant::now() + TOAST_TIME,
                ));
                self.status_message = None;
            }
            Err(err) => {
                error!(%err, slot, "slot load failed");
                self.status_message = Some(format!("Load failed: {err}"));
            }
        }
    }

    fn open_backlog_view(&mut self) {
        self.flush_progress_if_dirty();
        let chapter = {
            let Some(play) = self.play.as_mut() else {
                return;
            };
            if play.out.status == RunStatus::PlayingMovie {
                return;
            }
            play.backlog_open = true;
            play.scroll_accum = 0.0;
            play.skip_held = false;
            play.pending.push(InputEvent::SkipHeld(false));

            storage::chapter_entry_for_script(&play.out.scene.script_name)
                .map(|c| c.script.to_owned())
        };
        if let Some(ch) = chapter {
            self.load_backlog_view_chapter(&ch);
        } else if let Some(play) = self.play.as_mut() {
            let entries = play.backlog.clone();
            let len = entries.len();
            play.backlog_view_chapter = None;
            play.backlog_view_entries = entries;
            if let Some(gui) = &mut self.gui {
                gui.open_backlog(len);
            }
        }
    }

    fn load_backlog_view_chapter(&mut self, chapter_script: &str) {
        let lang = self.config.language;
        let sec_lang = self.config.secondary_language;
        let Some(play) = self.play.as_mut() else {
            return;
        };

        let recorded_for_chapter = |backlog: &[BacklogRecord]| -> Vec<BacklogRecord> {
            backlog
                .iter()
                .filter(|e| storage::script_belongs_to_chapter(&e.script_name, chapter_script))
                .cloned()
                .collect()
        };

        let entries = if !play.is_demo
            && let Some(source) = play.steam_source.as_ref().map(Arc::clone)
        {
            let is_active_chapter =
                storage::script_belongs_to_chapter(&play.out.scene.script_name, chapter_script);
            let cutoff: Option<Option<(String, usize)>> = if is_active_chapter {
                let active_pos = play
                    .last_logged_key
                    .as_ref()
                    .filter(|(s, _)| storage::script_belongs_to_chapter(s, chapter_script))
                    .cloned()
                    .or_else(|| {
                        play.out
                            .scene
                            .dialogue
                            .as_ref()
                            .filter(|d| !sanitize_hunex_text(&d.text).trim().is_empty())
                            .map(|_| (play.out.scene.script_name.clone(), play.out.scene.pc))
                    })
                    .or_else(|| self.progress.chapter_progress.get(chapter_script).cloned());
                active_pos.map(Some)
            } else if storage::has_later_unlocked_chapter(&self.progress.unlocked, chapter_script) {
                Some(None)
            } else {
                self.progress
                    .chapter_progress
                    .get(chapter_script)
                    .cloned()
                    .map(Some)
            };

            if let Some(stop_at) = cutoff {
                let stop_ref = stop_at.as_ref().map(|(s, p)| (s.as_str(), *p));
                match MahoyoRuntime::collect_chapter_dialogue(
                    source,
                    chapter_script,
                    lang,
                    sec_lang,
                    |s| storage::script_belongs_to_chapter(s, chapter_script),
                    stop_ref,
                ) {
                    Ok((lines, reached_stop)) if reached_stop && !lines.is_empty() => {
                        let chapter_label = storage::chapter_label_for_script(chapter_script, lang);
                        lines
                            .into_iter()
                            .map(|line| {
                                let existing_snap = play
                                    .backlog
                                    .iter()
                                    .rev()
                                    .find(|b| {
                                        b.script_name.eq_ignore_ascii_case(&line.script_name)
                                            && b.pc == line.pc
                                    })
                                    .and_then(|b| b.snapshot.clone());
                                BacklogRecord {
                                    script_name: line.script_name,
                                    chapter_label: chapter_label.clone(),
                                    pc: line.pc,
                                    speaker: line.speaker,
                                    text: sanitize_hunex_text(&line.text),
                                    language: line.language,
                                    secondary_text: line
                                        .secondary_text
                                        .as_deref()
                                        .map(sanitize_hunex_text)
                                        .filter(|t| !t.trim().is_empty()),
                                    secondary_language: line.secondary_language,
                                    voice_id: line.voice_id.map(|v| v.as_str().to_owned()),
                                    snapshot: existing_snap,
                                }
                            })
                            .collect()
                    }
                    _ => recorded_for_chapter(&play.backlog),
                }
            } else {
                recorded_for_chapter(&play.backlog)
            }
        } else {
            play.backlog.clone()
        };

        let len = entries.len();
        play.backlog_view_chapter = Some(chapter_script.to_owned());
        play.backlog_view_entries = entries;
        if let Some(gui) = &mut self.gui {
            gui.open_backlog(len);
        }
    }

    fn jump_to_backlog(&mut self, idx: usize) {
        let lang = self.config.language;
        let sec_lang = self.config.secondary_language;
        let Some(play) = self.play.as_mut() else {
            return;
        };
        let Some(entry) = play.backlog_view_entries.get(idx).cloned() else {
            return;
        };
        let snapshot_bytes = if let Some(snap) = entry.snapshot.as_ref() {
            Ok(snap.as_bytes().to_vec())
        } else if let Some(source) = play.steam_source.as_ref().map(Arc::clone) {
            let start_script = storage::chapter_entry_for_script(&entry.script_name)
                .map(|c| c.script)
                .unwrap_or(entry.script_name.as_str());
            MahoyoRuntime::fast_forward_to(
                source,
                start_script,
                &entry.script_name,
                entry.pc,
                lang,
                sec_lang,
            )
            .map_err(|e| e.to_string())
        } else {
            Err("no snapshot available for this backlog entry".into())
        };
        let bytes = match snapshot_bytes {
            Ok(b) => b,
            Err(err) => {
                error!(%err, idx, "backlog jump failed");
                return;
            }
        };
        match play.engine.load_state(&bytes) {
            Ok(()) => {
                play.media.apply(&[
                    MediaCommand::StopVoice,
                    MediaCommand::StopSe { channel: None },
                ]);
                play.media.stop_movie();
                if let Some(r) = &mut self.renderer {
                    r.clear_video_frame();
                }
                if let Some(pos) = play.backlog.iter().rposition(|b| {
                    b.script_name.eq_ignore_ascii_case(&entry.script_name) && b.pc == entry.pc
                }) {
                    play.backlog.truncate(pos + 1);
                } else {
                    let start = (idx + 1).saturating_sub(MAX_BACKLOG);
                    play.backlog = play.backlog_view_entries[start..=idx].to_vec();
                }
                play.out.scene = play.engine.current_snapshot();
                play.last_logged_key = dialogue_pos_from(&play.out.scene, &play.backlog);
                play.last_unlocked_script = play.out.scene.script_name.clone();
                storage::unlock_chapter_for_script(&mut self.progress, &play.out.scene.script_name);
                play.pending.push(InputEvent::SetLanguage(lang));
                play.pending
                    .push(InputEvent::SetSecondaryLanguage(sec_lang));
                play.auto_save_dirty = true;
                play.halted = false;
                play.hovered = None;
                play.skip_held = false;
                play.backlog_open = false;
                play.scroll_accum = 0.0;
                play.last_tick = Some(Instant::now());
                play.accumulator = Duration::ZERO;
            }
            Err(err) => {
                error!(%err, idx, "backlog jump failed");
            }
        }
    }

    fn perform_game_action(&mut self, action: Action) {
        let lang = self.config.language;
        let Some(play) = self.play.as_mut() else {
            return;
        };
        // Never drop Ctrl/skip release behind a modal overlay.
        if matches!(action, Action::SkipHeld(false)) {
            play.skip_held = false;
            play.pending.push(InputEvent::SkipHeld(false));
            return;
        }
        if play.backlog_open {
            if matches!(
                action,
                Action::ToggleBacklog | Action::ToggleHideUi | Action::TogglePause
            ) {
                play.backlog_open = false;
                play.scroll_accum = 0.0;
                play.last_tick = Some(Instant::now());
                play.accumulator = Duration::ZERO;
            }
            return;
        }
        if play.hide_ui {
            match action {
                Action::Advance | Action::ToggleHideUi | Action::TogglePause => {
                    play.hide_ui = false;
                }
                Action::ToggleFullscreen => {
                    let fs = !self.config.fullscreen;
                    self.apply_fullscreen(fs);
                }
                _ => {}
            }
            return;
        }
        match action {
            Action::Advance => {
                play.auto_save_dirty = true;
                play.pending.push(InputEvent::Advance);
            }
            Action::Select(pos) => {
                if let Some(c) = play.out.scene.choices.get(pos) {
                    play.auto_save_dirty = true;
                    info!(choice = c.index, label = %c.label, "choice selected");
                    play.pending.push(InputEvent::SelectChoice(c.index));
                    play.hovered = None;
                }
            }
            Action::MoveChoice(delta) => {
                let choices = &play.out.scene.choices;
                let enabled: Vec<usize> = choices
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.enabled)
                    .map(|(i, _)| i)
                    .collect();
                if !enabled.is_empty() {
                    let next = match play
                        .hovered
                        .and_then(|h| enabled.iter().position(|&i| i == h))
                    {
                        Some(pos) => {
                            let idx = (pos as isize + delta).rem_euclid(enabled.len() as isize);
                            enabled[idx as usize]
                        }
                        None => {
                            if delta >= 0 {
                                enabled[0]
                            } else {
                                *enabled.last().unwrap()
                            }
                        }
                    };
                    play.hovered = Some(next);
                }
            }
            Action::SkipMovie => {
                play.auto_save_dirty = true;
                play.pending.extend(play.media.skip_movie());
            }
            Action::CycleLanguage => {
                let next = next_language(lang);
                self.set_language(next);
                if let Some(p) = self.play.as_mut() {
                    p.notify(next, UiMessage::LanguageChanged);
                }
                info!(lang = %next, "language switched");
            }
            Action::ToggleBilingual => {
                let next = if self.config.secondary_language.is_some() {
                    None
                } else if self.last_secondary_language != self.config.language {
                    Some(self.last_secondary_language)
                } else if self.config.language == Language::Ja {
                    Some(Language::ZhHans)
                } else {
                    Some(Language::Ja)
                };
                self.set_secondary_language(next);
            }
            Action::QuickSave => self.quick_save(),
            Action::QuickLoad => self.quick_load(),
            Action::ToggleAuto => {
                play.auto_save_dirty = true;
                play.pending.push(InputEvent::ToggleAuto);
                play.notify(lang, UiMessage::AutoToggled);
            }
            Action::SkipHeld(held) => {
                play.skip_held = held;
                if held {
                    play.skip_speed = 0;
                    play.auto_save_dirty = true;
                }
                play.pending.push(InputEvent::SkipHeld(held));
            }
            Action::AdjustSkipSpeed(delta) => {
                if play.skip_held {
                    let next = (play.skip_speed as isize + delta).clamp(0, 4) as u8;
                    if next != play.skip_speed {
                        play.skip_speed = next;
                        play.pending.push(InputEvent::SetSkipSpeed(next));
                    }
                }
            }
            Action::ToggleFullscreen => {
                let fs = !self.config.fullscreen;
                self.apply_fullscreen(fs);
            }
            Action::ToggleHint => play.show_hint = !play.show_hint,
            Action::ToggleHideUi => {
                if play.out.status != RunStatus::PlayingMovie {
                    play.hide_ui = true;
                    play.skip_held = false;
                    play.pending.push(InputEvent::SkipHeld(false));
                }
            }
            Action::ToggleBacklog => self.open_backlog_view(),
            Action::ScrollBacklog(delta) if delta > 0 => self.open_backlog_view(),
            Action::ScrollBacklog(_) => {}
            Action::TogglePause => {
                play.pause_open = true;
                play.skip_held = false;
                play.pending.push(InputEvent::SkipHeld(false));
                if let Some(gui) = &mut self.gui {
                    gui.reset_pause_tab();
                }
                self.refresh_saves();
                self.status_message = None;
            }
        }
    }

    fn quick_save(&mut self) {
        let lang = self.config.language;
        let Some(play) = self.play.as_mut() else {
            return;
        };
        let path = &play.save_path;
        let result = play
            .engine
            .save_state()
            .map_err(|e| e.to_string())
            .and_then(|bytes| storage::write_file_atomic(path, &bytes));
        match result {
            Ok(()) => {
                if let Err(err) = storage::write_backlog(path, &play.backlog) {
                    warn!(%err, path = %path.display(), "failed to write quick-save backlog");
                }
                info!(path = %path.display(), "quick saved");
                play.notify(lang, UiMessage::QuickSaved);
                self.flush_progress_if_dirty();
            }
            Err(err) => {
                error!(%err, "quick save failed");
                play.notify(lang, UiMessage::SaveFailed);
            }
        }
    }

    fn quick_load(&mut self) {
        let Some(play) = self.play.as_mut() else {
            return;
        };
        let path = play.save_path.clone();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => {
                let lang = self.config.language;
                play.notify(lang, UiMessage::NoQuickSave);
                return;
            }
        };
        match play.engine.load_state(&bytes) {
            Ok(()) => {
                info!(path = %path.display(), "quick loaded");
                play.media.apply(&[
                    MediaCommand::StopVoice,
                    MediaCommand::StopSe { channel: None },
                ]);
                play.media.stop_movie();
                if let Some(r) = &mut self.renderer {
                    r.clear_video_frame();
                }
                if let Some(lang) = play.engine.language()
                    && lang != self.config.language
                {
                    self.config.language = lang;
                    self.ui.warm_up(lang);
                    if let Some(gui) = &mut self.gui {
                        gui.set_language(lang);
                    }
                }
                let lang = self.config.language;
                let restored = storage::load_backlog(&path);
                play.out.scene = play.engine.current_snapshot();
                play.last_logged_key = dialogue_pos_from(&play.out.scene, &restored);
                play.backlog = restored;
                play.last_unlocked_script = play.out.scene.script_name.clone();
                storage::unlock_chapter_for_script(&mut self.progress, &play.out.scene.script_name);
                if let Some((script, pc)) = play.last_logged_key.as_ref()
                    && storage::record_chapter_progress(&mut self.progress, script, *pc)
                {
                    self.progress_dirty = true;
                }
                play.pending.push(InputEvent::SetSecondaryLanguage(
                    self.config.secondary_language,
                ));
                play.auto_save_dirty = true;
                play.halted = false;
                play.hovered = None;
                play.notify(lang, UiMessage::QuickLoaded);
            }
            Err(err) => {
                error!(%err, "quick load failed");
                let lang = self.config.language;
                play.notify(lang, UiMessage::LoadFailed);
            }
        }
    }

    fn gui_active(&self) -> bool {
        self.play
            .as_ref()
            .is_none_or(|p| p.pause_open || p.backlog_open)
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        if self.play.is_none() {
            self.redraw_launcher(event_loop);
        } else {
            self.redraw_playing(event_loop);
        }
    }

    fn redraw_launcher(&mut self, event_loop: &ActiveEventLoop) {
        self.update_window_title("open-mahoyo");
        let (Some(window), Some(gui)) = (self.window.clone(), self.gui.as_mut()) else {
            return;
        };
        if self.artwork_dirty {
            gui.set_artwork(
                self.launcher_bg_img.as_ref(),
                self.launcher_logo_img.as_ref(),
            );
            self.artwork_dirty = false;
        }
        let model = LauncherModel {
            config: &self.config,
            dir_status: &self.dir_status,
            has_auto_save: self.has_auto_save,
            auto_save_hint: self.auto_save_hint.as_ref(),
            slots: &self.slots,
            chapters: &self.chapters,
            unlocked_chapters: &self.progress.unlocked,
            status_message: self.status_message.as_deref(),
        };
        let (output, actions) = gui.run_launcher(&window, &model);
        let ppp = output.pixels_per_point;
        let wants_repaint = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay.is_zero());

        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        renderer.set_overlay_visible(false);
        let assets: &dyn AssetSource = match &self.launcher_source {
            Some(src) => src.as_ref(),
            None => self.launcher_fallback.as_ref(),
        };
        let status = renderer.render_with_overlay(
            &self.launcher_scene,
            assets,
            |device, queue, encoder, view, _fmt, w, h| {
                gui.render(device, queue, encoder, view, w, h, ppp, output);
            },
        );
        match status {
            Ok(FrameStatus::Presented | FrameStatus::Skipped) => self.frames += 1,
            Err(err) => {
                self.failure = Some(format!("render failed: {err}"));
                event_loop.exit();
                return;
            }
        }

        if let Some(limit) = self.opts.smoke_frames
            && self.frames >= limit
        {
            let info = renderer.adapter_info();
            println!(
                "smoke ok: {} frames on {} ({:?}), mode launcher",
                self.frames, info.name, info.backend
            );
            event_loop.exit();
            return;
        }

        let had_actions = !actions.is_empty();
        self.handle_gui_actions(actions, event_loop);
        // Always paint the first few startup frames so egui's initial font/area layout appears immediately.
        if self.frames < 4
            || wants_repaint
            || had_actions
            || self.play.is_some()
            || self.opts.smoke_frames.is_some()
        {
            window.request_redraw();
        }
    }

    fn redraw_playing(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let smoke = self.opts.smoke_frames.is_some();
        let lang = self.config.language;

        {
            let Some(play) = self.play.as_mut() else {
                return;
            };
            if play.backlog_open || play.pause_open {
                play.last_tick = Some(now);
                play.accumulator = Duration::ZERO;
            } else {
                let dt = play
                    .last_tick
                    .map_or(STEP, |t| now - t)
                    .min(Duration::from_millis(250));
                play.last_tick = Some(now);
                play.accumulator += dt;
                if smoke {
                    play.smoke_autopilot(self.frames);
                    play.accumulator = STEP;
                }
                let mut steps = 0;
                while play.accumulator >= STEP && steps < MAX_STEPS_PER_FRAME {
                    play.tick(lang);
                    play.accumulator -= STEP;
                    steps += 1;
                }
                if steps == MAX_STEPS_PER_FRAME {
                    play.accumulator = Duration::ZERO;
                }
                if !play.is_demo {
                    if let Some((script, pc)) = play.last_logged_key.as_ref()
                        && storage::record_chapter_progress(&mut self.progress, script, *pc)
                    {
                        self.progress_dirty = true;
                    }
                    if !play.out.scene.script_name.is_empty()
                        && play.out.scene.script_name != play.last_unlocked_script
                    {
                        play.last_unlocked_script = play.out.scene.script_name.clone();
                        let newly_unlocked = storage::unlock_chapter_for_script(
                            &mut self.progress,
                            &play.out.scene.script_name,
                        );
                        if !newly_unlocked && self.progress_dirty {
                            let _ = storage::save_progress_state(&self.progress);
                        }
                        self.progress_dirty = false;
                    }
                }
            }
            if play.toast.as_ref().is_some_and(|(_, until)| now >= *until) {
                play.toast = None;
            }
        }

        if let Some(steam) = &self.steam
            && now.duration_since(self.last_steam_tick) >= Duration::from_secs(1)
        {
            steam.run_callbacks();
            self.last_steam_tick = now;
        }

        let (title, pause_open, backlog_open, is_demo) = {
            let play = self.play.as_ref().expect("play active");
            let t = if play.out.scene.script_name.is_empty() {
                play.title_prefix.clone()
            } else {
                format!("{} [{}]", play.title_prefix, play.out.scene.script_name)
            };
            (t, play.pause_open, play.backlog_open, play.is_demo)
        };
        self.update_window_title(&title);

        let overlay_gui = if pause_open {
            let (Some(window), Some(gui)) = (self.window.clone(), self.gui.as_mut()) else {
                return;
            };
            let model = PauseModel {
                config: &self.config,
                is_demo,
                slots: &self.slots,
                status_message: self.status_message.as_deref(),
            };
            Some(gui.run_pause(&window, &model))
        } else if backlog_open {
            let (Some(window), Some(gui), Some(play)) =
                (self.window.clone(), self.gui.as_mut(), self.play.as_ref())
            else {
                return;
            };
            let model = BacklogModel {
                config: &self.config,
                entries: &play.backlog_view_entries,
                chapters: &self.chapters,
                unlocked_chapters: &self.progress.unlocked,
                selected_chapter: play.backlog_view_chapter.as_deref(),
            };
            Some(gui.run_backlog(&window, &model))
        } else {
            None
        };

        let Some(play) = self.play.as_mut() else {
            return;
        };
        let playing_movie =
            play.out.status == RunStatus::PlayingMovie || play.media.movie().is_playing();
        let toast = play.toast.as_ref().map(|(t, _)| t.as_str());
        let scene = &play.out.scene;
        let frame = UiFrame {
            dialogue: scene.dialogue.as_ref(),
            choices: if play.choices_active() {
                &scene.choices
            } else {
                &[]
            },
            hovered_choice: play.hovered,
            ui_language: self.config.language,
            toast,
            show_hint: play.show_hint,
            playing_movie,
            hide_ui: play.hide_ui,
            backlog: None,
            skip_speed: (play.skip_held && !play.pause_open && !play.backlog_open)
                .then_some(play.skip_speed),
        };

        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        renderer.set_overlay_visible(true);
        if playing_movie {
            if let Some(video_frame) = play.media.take_video_frame() {
                renderer.update_video_frame(&video_frame);
            }
        } else if renderer.has_video_frame() {
            renderer.clear_video_frame();
        }
        if self.ui.render(&frame) {
            let c = self.ui.canvas();
            renderer.set_overlay(c.width, c.height, &c.pixels);
        }

        let mut actions = Vec::new();
        let status = if let Some((output, gui_actions)) = overlay_gui {
            actions = gui_actions;
            let ppp = output.pixels_per_point;
            let gui = self.gui.as_mut().expect("gui ready");
            renderer.render_with_overlay(
                scene,
                play.assets.as_ref(),
                |device, queue, encoder, view, _fmt, w, h| {
                    gui.render(device, queue, encoder, view, w, h, ppp, output);
                },
            )
        } else {
            renderer.render(scene, play.assets.as_ref())
        };

        match status {
            Ok(FrameStatus::Presented | FrameStatus::Skipped) => self.frames += 1,
            Err(err) => {
                self.failure = Some(format!("render failed: {err}"));
                event_loop.exit();
                return;
            }
        }

        if let Some(limit) = self.opts.smoke_frames
            && self.frames >= limit
        {
            let info = renderer.adapter_info();
            println!(
                "smoke ok: {} frames on {} ({:?}), status {:?}, script `{}` pc {}",
                self.frames, info.name, info.backend, play.out.status, scene.script_name, scene.pc
            );
            event_loop.exit();
            return;
        }

        if !actions.is_empty() {
            self.handle_gui_actions(actions, event_loop);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn update_hover(&mut self, x: f64, y: f64) {
        let (Some(renderer), Some(play)) = (&self.renderer, self.play.as_mut()) else {
            return;
        };
        play.hovered = if play.choices_active() && !play.pause_open && !play.backlog_open {
            renderer
                .viewport()
                .window_to_logical(x, y)
                .and_then(|(lx, ly)| hit_test_choice(play.out.scene.choices.len(), lx, ly))
        } else {
            None
        };
    }
}

impl PlaySession {
    fn notify(&mut self, lang: Language, msg: UiMessage) {
        self.toast = Some((msg.text(lang).to_owned(), Instant::now() + TOAST_TIME));
    }

    fn choices_active(&self) -> bool {
        self.out.status == RunStatus::WaitingForChoice && !self.out.scene.choices.is_empty()
    }

    fn record_backlog(&mut self, ui_lang: Language) {
        let scene = &self.out.scene;
        let Some(d) = scene.dialogue.as_ref() else {
            return;
        };
        let text = sanitize_hunex_text(&d.text);
        if text.trim().is_empty() {
            return;
        }
        let secondary_text = d
            .secondary_text
            .as_deref()
            .map(sanitize_hunex_text)
            .filter(|t| !t.trim().is_empty());
        let key = (scene.script_name.clone(), scene.pc);
        // Only capture an inline jump snapshot at a stable `WaitingForInput` boundary; during
        // `MAX` skip (`delay_ms == 0`), the VM immediately sets `Wait::Ready` (`RunStatus::Running`),
        // and restoring a `Wait::Ready` snapshot would advance past the selected line.
        let stable_snapshot = self.out.status == RunStatus::WaitingForInput;
        if self.last_logged_key.as_ref() == Some(&key) {
            if let Some(last) = self.backlog.last_mut() {
                last.chapter_label = storage::chapter_label_for_script(&scene.script_name, ui_lang);
                last.speaker = d.speaker.clone();
                last.text = text;
                last.language = d.language;
                last.secondary_text = secondary_text;
                last.secondary_language = d.secondary_language;
                if last.voice_id.is_none() {
                    last.voice_id = d.voice_id.as_ref().map(|v| v.as_str().to_owned());
                }
                if last.snapshot.is_none() && stable_snapshot {
                    last.snapshot = self
                        .engine
                        .save_state()
                        .ok()
                        .and_then(|b| String::from_utf8(b).ok());
                }
            }
            return;
        }
        let snapshot = if stable_snapshot {
            self.engine
                .save_state()
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
        } else {
            None
        };
        let entry = BacklogRecord {
            script_name: scene.script_name.clone(),
            chapter_label: storage::chapter_label_for_script(&scene.script_name, ui_lang),
            pc: scene.pc,
            speaker: d.speaker.clone(),
            text,
            language: d.language,
            secondary_text,
            secondary_language: d.secondary_language,
            voice_id: d.voice_id.as_ref().map(|v| v.as_str().to_owned()),
            snapshot,
        };
        self.last_logged_key = Some(key);
        self.backlog.push(entry);
        if self.backlog.len() > MAX_BACKLOG {
            let excess = self.backlog.len() - MAX_BACKLOG;
            self.backlog.drain(..excess);
        }
    }

    fn tick(&mut self, lang: Language) {
        let mut events = std::mem::take(&mut self.pending);
        events.extend(self.media.update(STEP));
        if self.halted {
            return;
        }
        match self.engine.step(STEP, &events) {
            Ok(out) => {
                self.media.apply(&out.media);
                if out.status == RunStatus::PlayingMovie
                    && let Some(movie) = &out.scene.active_movie
                {
                    self.media.ensure_movie_playing(movie);
                } else if self.media.movie().is_playing() && out.status != RunStatus::PlayingMovie {
                    self.media.stop_movie();
                }
                if out.status != self.out.status {
                    tracing::debug!(status = ?out.status, pc = out.scene.pc, "engine status");
                }
                self.out = out;
                self.record_backlog(lang);
            }
            Err(err) => {
                error!(%err, "engine step failed; halting script (F9 to quick-load)");
                self.halted = true;
                self.notify(lang, UiMessage::EngineError);
            }
        }
    }

    fn smoke_autopilot(&mut self, frames: u64) {
        if frames % 20 != 10 {
            return;
        }
        match self.out.status {
            RunStatus::WaitingForChoice => {
                if let Some(pos) = self.out.scene.choices.iter().position(|c| c.enabled) {
                    self.pending
                        .push(InputEvent::SelectChoice(self.out.scene.choices[pos].index));
                }
            }
            RunStatus::PlayingMovie => self.pending.extend(self.media.skip_movie()),
            RunStatus::Finished => {}
            _ => self.pending.push(InputEvent::Advance),
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title("open-mahoyo")
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_min_inner_size(LogicalSize::new(640.0, 480.0));
        if self.config.fullscreen {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.failure = Some(format!("window creation failed: {err}"));
                return event_loop.exit();
            }
        };
        let size = window.inner_size();
        match pollster::block_on(Renderer::new(Arc::clone(&window), size.width, size.height)) {
            Ok(r) => {
                let info = r.adapter_info();
                info!(
                    gpu = %info.name,
                    backend = ?info.backend,
                    scale = window.scale_factor(),
                    width = size.width,
                    height = size.height,
                    "GPU renderer ready"
                );
                let gui = GuiLayer::new(
                    &window,
                    r.device(),
                    r.overlay_format(),
                    self.config.language,
                );
                self.gui = Some(gui);
                self.renderer = Some(r);
            }
            Err(err) => {
                self.failure = Some(format!("renderer init failed: {err}"));
                return event_loop.exit();
            }
        }
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested) {
            self.steam = None;
            self.auto_save_on_exit();
            event_loop.exit();
            return;
        }
        if let WindowEvent::Resized(size) = event {
            if let Some(r) = &mut self.renderer {
                r.resize(size.width, size.height);
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            self.redraw(event_loop);
            return;
        }
        if matches!(event, WindowEvent::Focused(false))
            && let Some(play) = self.play.as_mut()
        {
            play.skip_held = false;
            play.pending.push(InputEvent::SkipHeld(false));
        }

        if self.gui_active() {
            if let WindowEvent::KeyboardInput {
                event: ref key_ev, ..
            } = event
            {
                if let Some(gui) = self.gui.as_mut()
                    && gui.is_capturing_keybind()
                {
                    if key_ev.state == ElementState::Pressed && !key_ev.repeat {
                        if matches!(key_ev.logical_key, Key::Named(NamedKey::Escape)) {
                            gui.cancel_keybind_capture();
                        } else if let Some(binding) = key_to_binding(&key_ev.logical_key)
                            && let Some(action) = gui.take_capturing_keybind()
                        {
                            self.config.keybindings.set(action, binding);
                            self.save_config_quiet();
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
                let is_backlog_toggle = self.play.as_ref().is_some_and(|p| p.backlog_open)
                    && key_to_binding(&key_ev.logical_key)
                        .and_then(|n| self.config.keybindings.action_for(&n))
                        == Some(BindableAction::Backlog);
                if is_backlog_toggle {
                    if key_ev.state == ElementState::Pressed && !key_ev.repeat {
                        if let Some(gui) = self.gui.as_mut() {
                            gui.push_nav_key(NavKey::Back);
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
                if let Some((nav_key, allow_repeat)) = gui_nav_key(&key_ev.logical_key) {
                    if key_ev.state == ElementState::Pressed && (allow_repeat || !key_ev.repeat) {
                        if let Some(gui) = self.gui.as_mut() {
                            gui.push_nav_key(nav_key);
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    return;
                }
            }
            if let (Some(w), Some(gui)) = (&self.window, &mut self.gui) {
                let resp = gui.on_window_event(w, &event);
                if resp.repaint || matches!(event, WindowEvent::ScaleFactorChanged { .. }) {
                    w.request_redraw();
                }
            }
            return;
        }

        match event {
            WindowEvent::CursorMoved { position, .. } => self.update_hover(position.x, position.y),
            WindowEvent::CursorLeft { .. } => {
                if let Some(play) = self.play.as_mut() {
                    play.hovered = None;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let action = if let Some(play) = self.play.as_mut() {
                    if play.hide_ui {
                        play.hide_ui = false;
                        None
                    } else if !play.backlog_open {
                        confirm_action(play.out.status, &play.out.scene.choices, play.hovered)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(a) = action {
                    self.perform_game_action(a);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.perform_game_action(Action::ToggleHideUi);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y as f32) / 28.0,
                };
                let steps = if let Some(play) = self.play.as_mut() {
                    play.scroll_accum = (play.scroll_accum + y).clamp(-16.0, 16.0);
                    let s = play.scroll_accum.trunc() as isize;
                    play.scroll_accum -= s as f32;
                    s
                } else {
                    0
                };
                if steps != 0 {
                    self.perform_game_action(Action::ScrollBacklog(steps));
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let action = self.play.as_ref().and_then(|play| {
                    key_action(
                        &event.logical_key,
                        event.state == ElementState::Pressed,
                        event.repeat,
                        play.out.status,
                        &play.out.scene.choices,
                        play.hovered,
                        &self.config.keybindings,
                    )
                });
                if let Some(a) = action {
                    self.perform_game_action(a);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if !self.gui_active()
            && let Some(w) = &self.window
        {
            w.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // macOS Quit menu / Cmd+Q invokes `applicationWillTerminate:` and exits via `exiting()`,
        // never returning from `EventLoop::run_app`.
        self.steam = None;
        self.auto_save_on_exit();
    }
}

fn gui_nav_key(key: &Key) -> Option<(NavKey, bool)> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some((NavKey::Up, true)),
        Key::Named(NamedKey::ArrowDown) => Some((NavKey::Down, true)),
        Key::Named(NamedKey::ArrowLeft) => Some((NavKey::Left, true)),
        Key::Named(NamedKey::ArrowRight) => Some((NavKey::Right, true)),
        Key::Named(NamedKey::Enter) => Some((NavKey::Confirm, false)),
        Key::Named(NamedKey::Space) => Some((NavKey::Space, false)),
        Key::Named(NamedKey::Escape) => Some((NavKey::Back, false)),
        Key::Character(s) => match s.as_str() {
            "w" | "W" => Some((NavKey::Up, true)),
            "s" | "S" => Some((NavKey::Down, true)),
            "a" | "A" => Some((NavKey::Left, true)),
            "d" | "D" => Some((NavKey::Right, true)),
            _ => None,
        },
        _ => None,
    }
}

fn scene_for_bg(texture: AssetId) -> SceneSnapshot {
    SceneSnapshot {
        script_name: String::new(),
        pc: 0,
        clear_color: LAUNCHER_CLEAR,
        layers: vec![Layer {
            id: LayerId(0),
            texture,
            z: 0,
            transform: Transform2D::default(),
            opacity: 1.0,
            tint: ColorRgba::WHITE,
            blend: BlendMode::Normal,
            visible: true,
            uv_rect: None,
        }],
        dialogue: None,
        choices: Vec::new(),
        fade_overlay: ColorRgba::TRANSPARENT,
        active_movie: None,
    }
}

fn dialogue_pos_from(scene: &SceneSnapshot, backlog: &[BacklogRecord]) -> Option<(String, usize)> {
    if scene
        .dialogue
        .as_ref()
        .is_some_and(|d| !sanitize_hunex_text(&d.text).trim().is_empty())
    {
        Some((scene.script_name.clone(), scene.pc))
    } else {
        backlog.last().map(|e| (e.script_name.clone(), e.pc))
    }
}

fn fallback_launcher_scene() -> SceneSnapshot {
    scene_for_bg(AssetId::new("bg/starry_mansion"))
}

/// Platform-standard save path helper (re-exported for tests).
#[cfg(test)]
pub fn save_path(name: &str) -> PathBuf {
    storage::save_path(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_path_lives_in_app_support() {
        let p = save_path("demo-quick");
        assert!(
            p.ends_with("open-mahoyo/saves/demo-quick.sav"),
            "{}",
            p.display()
        );
    }

    #[test]
    fn fixed_step_is_60hz() {
        let hz = 1.0 / STEP.as_secs_f64();
        assert!((hz - 60.0).abs() < 0.01);
    }

    #[test]
    #[ignore = "requires local Steam 1.1 install"]
    fn decodes_real_steam_looping_bgm_hw_tracks() {
        let dir = storage::detect_steam_game_dir().expect("local Steam install");
        let src = SteamAssetSource::open(&dir).expect("open steam assets");
        for name in ["m19.hw", "m27.hw", "m04.hw", "m29.hw"] {
            let bytes = src.read_bytes(&AssetId::new(name)).expect(name);
            let decoded = mahoyo_media::decode::decode_ogg(&bytes).expect(name);
            assert_eq!(decoded.sample_rate, 48_000);
            assert_eq!(decoded.channels, 2);
            assert!(decoded.samples.len() > 48_000 * 10);
        }
    }
}
