//! winit application: Metal window, 60 Hz fixed-step engine loop, input, quick save/load.

use crate::input::{Action, confirm_action, key_action, next_language};
use mahoyo_core::{
    AssetSource, Engine, FrameOutput, InputEvent, Language, MediaCommand, RunStatus,
};
use mahoyo_media::MediaPlayer;
use mahoyo_render::{FrameStatus, Renderer};
use mahoyo_text::{
    BacklogEntry, BacklogView, DialogueRenderer, UiFrame, UiMessage, hit_test_choice,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Fullscreen, Window, WindowId};

/// Fixed simulation step (60 Hz).
pub const STEP: Duration = Duration::from_nanos(16_666_667);
const MAX_STEPS_PER_FRAME: u32 = 8;
const TOAST_TIME: Duration = Duration::from_millis(1800);
const MAX_BACKLOG: usize = 300;

pub struct Session {
    pub engine: Box<dyn Engine>,
    pub assets: Arc<dyn AssetSource>,
    pub language: Language,
    pub save_path: PathBuf,
    pub auto_save_path: Option<PathBuf>,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub smoke_frames: Option<u64>,
    pub fullscreen: bool,
    pub mute: bool,
    pub resume: bool,
}

struct App {
    session: Session,
    opts: RunOptions,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    ui: DialogueRenderer,
    media: MediaPlayer,
    out: FrameOutput,
    pending: Vec<InputEvent>,
    last_tick: Option<Instant>,
    accumulator: Duration,
    hovered: Option<usize>,
    toast: Option<(String, Instant)>,
    frames: u64,
    halted: bool,
    failure: Option<String>,
    last_title_script: String,
    show_hint: bool,
    hide_ui: bool,
    backlog: Vec<BacklogEntry>,
    backlog_open: bool,
    backlog_scroll: usize,
    scroll_accum: f32,
    last_logged_key: Option<(String, usize)>,
    auto_save_dirty: bool,
    auto_saved: bool,
}

pub fn run(session: Session, opts: RunOptions) -> Result<(), String> {
    let mut ui = DialogueRenderer::with_system_fonts();
    if ui.has_fonts() {
        ui.warm_up(session.language);
    } else {
        warn!("no system CJK fonts found; dialogue text will not be drawn");
    }
    let media = if opts.mute {
        MediaPlayer::disabled(Arc::clone(&session.assets))
    } else {
        MediaPlayer::new(Arc::clone(&session.assets))
    };
    let out = FrameOutput {
        scene: session.engine.current_snapshot(),
        media: Vec::new(),
        status: RunStatus::Running,
    };
    let mut app = App {
        session,
        opts,
        window: None,
        renderer: None,
        ui,
        media,
        out,
        pending: Vec::new(),
        last_tick: None,
        accumulator: Duration::ZERO,
        hovered: None,
        toast: None,
        frames: 0,
        halted: false,
        failure: None,
        last_title_script: String::new(),
        show_hint: true,
        hide_ui: false,
        backlog: Vec::new(),
        backlog_open: false,
        backlog_scroll: 0,
        scroll_accum: 0.0,
        last_logged_key: None,
        auto_save_dirty: false,
        auto_saved: false,
    };
    let auto_save_exists = app
        .session
        .auto_save_path
        .as_ref()
        .is_some_and(|p| p.exists());
    if !auto_save_exists {
        app.auto_save_dirty = true;
    }
    if app.opts.resume
        && let Some(auto_path) = app.session.auto_save_path.clone()
        && let Ok(bytes) = std::fs::read(&auto_path)
    {
        match app.session.engine.load_state(&bytes) {
            Ok(()) => {
                app.sync_language_from_engine();
                app.out.scene = app.session.engine.current_snapshot();
                app.auto_save_dirty = true;
                info!(path = %auto_path.display(), "resumed from auto-save");
                app.notify(UiMessage::AutoResumed);
            }
            Err(err) => warn!(%err, "failed to load auto-save; starting fresh"),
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
    fn notify(&mut self, msg: UiMessage) {
        self.toast = Some((
            msg.text(self.session.language).to_owned(),
            Instant::now() + TOAST_TIME,
        ));
    }

    fn choices_active(&self) -> bool {
        self.out.status == RunStatus::WaitingForChoice && !self.out.scene.choices.is_empty()
    }

    fn sync_language_from_engine(&mut self) {
        if let Some(lang) = self.session.engine.language()
            && lang != self.session.language
        {
            self.session.language = lang;
            self.ui.warm_up(lang);
        }
    }

    fn perform(&mut self, action: Action, event_loop: &ActiveEventLoop) {
        // Never drop Ctrl/skip release behind a modal overlay.
        if matches!(action, Action::SkipHeld(false)) {
            self.pending.push(InputEvent::SkipHeld(false));
            return;
        }
        if self.backlog_open {
            match action {
                Action::ToggleBacklog | Action::ToggleHideUi | Action::Quit => {
                    self.backlog_open = false;
                    self.scroll_accum = 0.0;
                    self.last_tick = Some(Instant::now());
                    self.accumulator = Duration::ZERO;
                }
                Action::ScrollBacklog(delta) => self.scroll_backlog(delta),
                _ => {}
            }
            return;
        }
        if self.hide_ui {
            match action {
                Action::Advance | Action::ToggleHideUi | Action::Quit => {
                    self.hide_ui = false;
                }
                Action::ToggleFullscreen => self.toggle_fullscreen(),
                _ => {}
            }
            return;
        }
        match action {
            Action::Advance => {
                self.auto_save_dirty = true;
                self.pending.push(InputEvent::Advance);
            }
            Action::Select(pos) => {
                if let Some(c) = self.out.scene.choices.get(pos) {
                    self.auto_save_dirty = true;
                    info!(choice = c.index, label = %c.label, "choice selected");
                    self.pending.push(InputEvent::SelectChoice(c.index));
                    self.hovered = None;
                }
            }
            Action::SkipMovie => {
                self.auto_save_dirty = true;
                self.pending.extend(self.media.skip_movie());
            }
            Action::CycleLanguage => {
                self.auto_save_dirty = true;
                let lang = next_language(self.session.language);
                self.session.language = lang;
                self.pending.push(InputEvent::SetLanguage(lang));
                self.ui.warm_up(lang);
                info!(%lang, "language switched");
                self.notify(UiMessage::LanguageChanged);
            }
            Action::QuickSave => self.quick_save(),
            Action::QuickLoad => self.quick_load(),
            Action::ToggleAuto => {
                self.auto_save_dirty = true;
                self.pending.push(InputEvent::ToggleAuto);
                self.notify(UiMessage::AutoToggled);
            }
            Action::SkipHeld(held) => {
                if held {
                    self.auto_save_dirty = true;
                }
                self.pending.push(InputEvent::SkipHeld(held));
            }
            Action::ToggleFullscreen => self.toggle_fullscreen(),
            Action::ToggleHint => self.show_hint = !self.show_hint,
            Action::ToggleHideUi => {
                if self.out.status != RunStatus::PlayingMovie {
                    self.hide_ui = true;
                    self.pending.push(InputEvent::SkipHeld(false));
                }
            }
            Action::ToggleBacklog => {
                if self.out.status != RunStatus::PlayingMovie {
                    self.backlog_open = true;
                    self.backlog_scroll = 0;
                    self.scroll_accum = 0.0;
                    self.pending.push(InputEvent::SkipHeld(false));
                }
            }
            Action::ScrollBacklog(delta) if delta > 0 => {
                if self.out.status != RunStatus::PlayingMovie {
                    self.backlog_open = true;
                    self.backlog_scroll = 0;
                    self.scroll_accum = 0.0;
                    self.pending.push(InputEvent::SkipHeld(false));
                }
            }
            Action::ScrollBacklog(_) => {}
            Action::Quit => event_loop.exit(),
        }
    }

    fn toggle_fullscreen(&self) {
        if let Some(w) = &self.window {
            let fs = w
                .fullscreen()
                .is_none()
                .then_some(Fullscreen::Borderless(None));
            w.set_fullscreen(fs);
        }
    }

    fn scroll_backlog(&mut self, delta: isize) {
        if delta > 0 {
            let max = self.backlog.len().saturating_sub(1);
            self.backlog_scroll = (self.backlog_scroll + delta as usize).min(max);
        } else if delta < 0 {
            let step = (-delta) as usize;
            self.backlog_scroll = self.backlog_scroll.saturating_sub(step);
        }
    }

    fn record_backlog(&mut self) {
        let scene = &self.out.scene;
        let Some(d) = scene.dialogue.as_ref() else {
            return;
        };
        if d.text.trim().is_empty() {
            return;
        }
        let key = (scene.script_name.clone(), scene.pc);
        let entry = BacklogEntry {
            speaker: d.speaker.clone(),
            text: d.text.clone(),
            language: d.language,
        };
        if self.last_logged_key.as_ref() == Some(&key) {
            // Update in place (e.g. live language switch on the same dialogue line).
            if let Some(last) = self.backlog.last_mut() {
                *last = entry;
            }
            return;
        }
        self.last_logged_key = Some(key);
        self.backlog.push(entry);
        if self.backlog.len() > MAX_BACKLOG {
            let excess = self.backlog.len() - MAX_BACKLOG;
            self.backlog.drain(..excess);
        }
    }

    fn auto_save_on_exit(&mut self) {
        if self.auto_saved
            || self.opts.smoke_frames.is_some()
            || self.halted
            || self.frames == 0
            || !self.auto_save_dirty
            || self.out.status == RunStatus::Finished
        {
            return;
        }
        let Some(path) = &self.session.auto_save_path else {
            return;
        };
        self.auto_saved = true;
        if let Ok(bytes) = self.session.engine.save_state()
            && write_save_atomic(path, &bytes).is_ok()
        {
            info!(path = %path.display(), "auto-saved on exit");
        }
    }

    fn quick_save(&mut self) {
        let path = &self.session.save_path;
        let result = self
            .session
            .engine
            .save_state()
            .map_err(|e| e.to_string())
            .and_then(|bytes| write_save_atomic(path, &bytes));
        match result {
            Ok(()) => {
                info!(path = %path.display(), "quick saved");
                self.notify(UiMessage::QuickSaved);
            }
            Err(err) => {
                error!(%err, "quick save failed");
                self.notify(UiMessage::SaveFailed);
            }
        }
    }

    fn quick_load(&mut self) {
        let path = self.session.save_path.clone();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => return self.notify(UiMessage::NoQuickSave),
        };
        match self.session.engine.load_state(&bytes) {
            Ok(()) => {
                info!(path = %path.display(), "quick loaded");
                self.media.apply(&[
                    MediaCommand::StopVoice,
                    MediaCommand::StopSe { channel: None },
                ]);
                self.media.stop_movie();
                if let Some(r) = &mut self.renderer {
                    r.clear_video_frame();
                }
                self.sync_language_from_engine();
                self.backlog.clear();
                self.backlog_scroll = 0;
                self.last_logged_key = None;
                self.out.scene = self.session.engine.current_snapshot();
                self.auto_save_dirty = true;
                self.halted = false;
                self.hovered = None;
                self.notify(UiMessage::QuickLoaded);
            }
            Err(err) => {
                error!(%err, "quick load failed");
                self.notify(UiMessage::LoadFailed);
            }
        }
    }

    /// One fixed 60 Hz simulation step.
    fn tick(&mut self) {
        let mut events = std::mem::take(&mut self.pending);
        events.extend(self.media.update(STEP));
        if self.halted {
            return;
        }
        match self.session.engine.step(STEP, &events) {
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
                self.record_backlog();
            }
            Err(err) => {
                error!(%err, "engine step failed; halting script (F9 to quick-load)");
                self.halted = true;
                self.notify(UiMessage::EngineError);
            }
        }
    }

    /// Smoke mode autopilot: keeps the script moving without a human.
    fn smoke_autopilot(&mut self) {
        if self.frames % 20 != 10 {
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

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self.backlog_open {
            // Pause simulation while the player is reading the backlog.
            self.last_tick = Some(now);
            self.accumulator = Duration::ZERO;
        } else {
            let dt = self
                .last_tick
                .map_or(STEP, |t| now - t)
                .min(Duration::from_millis(250));
            self.last_tick = Some(now);
            self.accumulator += dt;
            if self.opts.smoke_frames.is_some() {
                self.smoke_autopilot();
                // Deterministic: exactly one step per presented frame.
                self.accumulator = STEP;
            }
            let mut steps = 0;
            while self.accumulator >= STEP && steps < MAX_STEPS_PER_FRAME {
                self.tick();
                self.accumulator -= STEP;
                steps += 1;
            }
            if steps == MAX_STEPS_PER_FRAME {
                self.accumulator = Duration::ZERO;
            }
        }

        if self.toast.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.toast = None;
        }
        let playing_movie =
            self.out.status == RunStatus::PlayingMovie || self.media.movie().is_playing();
        let toast = self.toast.as_ref().map(|(t, _)| t.as_str());
        let scene = &self.out.scene;
        if !scene.script_name.is_empty() && scene.script_name != self.last_title_script {
            self.last_title_script = scene.script_name.clone();
            if let Some(w) = &self.window {
                w.set_title(&format!("{} [{}]", self.session.title, scene.script_name));
            }
        }
        let frame = UiFrame {
            dialogue: scene.dialogue.as_ref(),
            choices: if self.choices_active() {
                &scene.choices
            } else {
                &[]
            },
            hovered_choice: self.hovered,
            ui_language: self.session.language,
            toast,
            show_hint: self.show_hint,
            playing_movie,
            hide_ui: self.hide_ui,
            backlog: self.backlog_open.then_some(BacklogView {
                entries: &self.backlog,
                scroll: self.backlog_scroll,
            }),
        };
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        if playing_movie {
            if let Some(video_frame) = self.media.take_video_frame() {
                renderer.update_video_frame(&video_frame);
            }
        } else if renderer.has_video_frame() {
            renderer.clear_video_frame();
        }
        if self.ui.render(&frame) {
            let c = self.ui.canvas();
            renderer.set_overlay(c.width, c.height, &c.pixels);
        }
        match renderer.render(scene, self.session.assets.as_ref()) {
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
                self.frames, info.name, info.backend, self.out.status, scene.script_name, scene.pc
            );
            event_loop.exit();
            return;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn update_hover(&mut self, x: f64, y: f64) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        self.hovered = if self.choices_active() {
            renderer
                .viewport()
                .window_to_logical(x, y)
                .and_then(|(lx, ly)| hit_test_choice(self.out.scene.choices.len(), lx, ly))
        } else {
            None
        };
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title(&self.session.title)
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_min_inner_size(LogicalSize::new(480.0, 270.0));
        if self.opts.fullscreen {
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
                    "Metal renderer ready"
                );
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
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::CursorMoved { position, .. } => self.update_hover(position.x, position.y),
            WindowEvent::CursorLeft { .. } => self.hovered = None,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if self.hide_ui {
                    self.hide_ui = false;
                } else if !self.backlog_open {
                    let action =
                        confirm_action(self.out.status, &self.out.scene.choices, self.hovered);
                    if let Some(a) = action {
                        self.perform(a, event_loop);
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.perform(Action::ToggleHideUi, event_loop);
            }
            WindowEvent::Focused(false) => {
                self.pending.push(InputEvent::SkipHeld(false));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y as f32) / 28.0,
                };
                self.scroll_accum = (self.scroll_accum + y).clamp(-16.0, 16.0);
                let steps = self.scroll_accum.trunc() as isize;
                if steps != 0 {
                    self.scroll_accum -= steps as f32;
                    self.perform(Action::ScrollBacklog(steps), event_loop);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let action = key_action(
                    &event.logical_key,
                    event.state == ElementState::Pressed,
                    event.repeat,
                    self.out.status,
                    &self.out.scene.choices,
                    self.hovered,
                );
                if let Some(a) = action {
                    self.perform(a, event_loop);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // macOS Quit menu / Cmd+Q invokes `applicationWillTerminate:` and exits via `exiting()`,
        // never returning from `EventLoop::run_app`.
        self.auto_save_on_exit();
    }
}

fn write_save_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("sav.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Platform-standard save file path (with temp-dir fallback):
/// - macOS: `~/Library/Application Support/open-mahoyo/saves/<name>.sav`
/// - Linux: `$XDG_DATA_HOME/open-mahoyo/saves/<name>.sav` or `~/.local/share/open-mahoyo/saves/<name>.sav`
/// - Windows: `%APPDATA%\open-mahoyo\saves\<name>.sav`
pub fn save_path(name: &str) -> PathBuf {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Library/Application Support/open-mahoyo"))
        .unwrap_or_else(|| std::env::temp_dir().join("open-mahoyo"));

    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join("open-mahoyo"))
        .unwrap_or_else(|| std::env::temp_dir().join("open-mahoyo"));

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(|d| PathBuf::from(d).join("open-mahoyo"))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/open-mahoyo"))
        })
        .unwrap_or_else(|| std::env::temp_dir().join("open-mahoyo"));

    base.join("saves").join(format!("{name}.sav"))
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
}
