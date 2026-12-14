//! Minimal cross-platform GUI for `open-mahoyo` (built on `egui 0.31`).
//!
//! Plain, understated dark UI: full-bleed local title artwork with a clean text menu on the
//! left, an optional right-side docked sheet for saves/chapters/settings, a tight auto-sized
//! `Esc` pause menu, an interactive backlog modal (voice replay + exact jump), full keyboard
//! navigation, and customizable keybindings.

use crate::state::{
    AppConfig, BacklogModel, BacklogRecord, BindableAction, GameDirStatus, GuiAction, KeyBindings,
    LauncherModel, NUM_SAVE_SLOTS, PauseModel, SaveSlotInfo,
};
use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Align2, Color32, ColorImage, Context, CornerRadius, CursorIcon, FontData,
    FontDefinitions, FontFamily, FontId, Frame, Id, Label, Layout, Margin, Order, Painter, Rect,
    Response, RichText, Sense, Shadow, Stroke, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use mahoyo_core::{Language, RgbaImage};
use mahoyo_text::fonts::{FontRole, SYSTEM_FONT_CANDIDATES};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tracing::{info, warn};
use winit::event::WindowEvent;
use winit::window::Window;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Plain neutral dark palette (all valid non-additive RGBA; no glaring borders or gimmicks).
const SURFACE: Color32 = Color32::from_rgb(20, 21, 26);
const CARD: Color32 = Color32::from_rgb(27, 29, 35);
const ROW_FOCUS: Color32 = Color32::from_rgb(28, 31, 39);
const HOVER: Color32 = Color32::from_rgb(38, 41, 50);
const ACTIVE: Color32 = Color32::from_rgb(48, 52, 64);
const BORDER: Color32 = Color32::from_rgb(46, 48, 56);
const FOCUS_BORDER: Color32 = Color32::from_rgb(142, 148, 166);
const DIVIDER: Color32 = Color32::from_rgb(36, 38, 46);
const TEXT: Color32 = Color32::from_rgb(236, 238, 242);
const SUB: Color32 = Color32::from_rgb(156, 160, 172);
const MUTED: Color32 = Color32::from_rgb(112, 116, 128);
const PRIMARY_FILL: Color32 = Color32::from_rgb(236, 238, 242);
const PRIMARY_INK: Color32 = Color32::from_rgb(18, 19, 24);
const OK: Color32 = Color32::from_rgb(104, 196, 140);
const WARN: Color32 = Color32::from_rgb(224, 178, 92);
const DANGER: Color32 = Color32::from_rgb(224, 108, 102);

const LANGUAGES: [(Language, &str); 4] = [
    (Language::ZhHans, "简中"),
    (Language::ZhHant, "繁中"),
    (Language::Ja, "日本語"),
    (Language::En, "EN"),
];

const SECONDARY_CHOICES: [Option<Language>; 5] = [
    None,
    Some(Language::ZhHans),
    Some(Language::ZhHant),
    Some(Language::Ja),
    Some(Language::En),
];

const VOLUME_STEP: f32 = 0.05;
const SETTINGS_CORE_ROWS: usize = 7;

/// Semantic keyboard navigation input routed to the active GUI view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Space,
    Back,
}

/// Active panel of the Launcher (`Play` = clean title screen with no drawer open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LauncherTab {
    #[default]
    Play,
    Saves,
    Chapters,
    Settings,
}

/// Active view of the in-game `Esc` pause menu (`Menu` = compact vertical list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PauseTab {
    #[default]
    Menu,
    Settings,
    Keybindings,
    Save,
    Load,
}

#[derive(Debug, Default)]
pub(crate) struct GuiNav {
    launcher_cursor: usize,
    pause_cursor: usize,
    chapter_cursor: usize,
    slot_cursor: usize,
    settings_cursor: usize,
    keybind_cursor: usize,
    backlog_cursor: usize,
    backlog_focus_voice: bool,
    capturing: Option<BindableAction>,
    pending_keys: Vec<NavKey>,
    scroll_to_cursor: bool,
}

type LoadedFont = (String, FontRole, Arc<FontData>);

pub struct GuiLayer {
    ctx: Context,
    winit_state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    font_lang: Language,
    launcher_tab: LauncherTab,
    pause_tab: PauseTab,
    nav: GuiNav,
    loaded_fonts: Vec<LoadedFont>,
    logo_tex: Option<TextureHandle>,
}

impl GuiLayer {
    pub fn new(
        window: &Window,
        device: &wgpu::Device,
        output_format: wgpu::TextureFormat,
        language: Language,
    ) -> Self {
        let ctx = Context::default();
        apply_theme(&ctx);
        let loaded_fonts = load_system_fonts();
        ctx.set_fonts(build_font_definitions(&loaded_fonts, language));
        let winit_state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        let renderer = egui_wgpu::Renderer::new(device, output_format, None, 1, false);
        Self {
            ctx,
            winit_state,
            renderer,
            font_lang: language,
            launcher_tab: LauncherTab::default(),
            pause_tab: PauseTab::default(),
            nav: GuiNav::default(),
            loaded_fonts,
            logo_tex: None,
        }
    }

    pub fn set_artwork(&mut self, _bg_preview: Option<&RgbaImage>, title_logo: Option<&RgbaImage>) {
        self.logo_tex = title_logo.map(|img| {
            let color = ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.pixels,
            );
            self.ctx
                .load_texture("launcher_title_logo", color, TextureOptions::LINEAR)
        });
    }

    pub fn set_language(&mut self, language: Language) {
        if language != self.font_lang {
            self.font_lang = language;
            self.ctx
                .set_fonts(build_font_definitions(&self.loaded_fonts, language));
        }
    }

    pub fn on_window_event(
        &mut self,
        window: &Window,
        event: &WindowEvent,
    ) -> egui_winit::EventResponse {
        self.winit_state.on_window_event(window, event)
    }

    pub fn reset_pause_tab(&mut self) {
        self.pause_tab = PauseTab::Menu;
        self.nav.pause_cursor = 0;
        self.nav.capturing = None;
        self.nav.pending_keys.clear();
    }

    pub fn open_backlog(&mut self, entry_count: usize) {
        self.nav.backlog_cursor = entry_count.saturating_sub(1);
        self.nav.backlog_focus_voice = false;
        self.nav.scroll_to_cursor = true;
        self.nav.capturing = None;
        self.nav.pending_keys.clear();
    }

    pub fn push_nav_key(&mut self, key: NavKey) {
        self.nav.pending_keys.push(key);
    }

    pub fn is_capturing_keybind(&self) -> bool {
        self.nav.capturing.is_some()
    }

    pub fn cancel_keybind_capture(&mut self) {
        self.nav.capturing = None;
    }

    pub fn take_capturing_keybind(&mut self) -> Option<BindableAction> {
        self.nav.capturing.take()
    }

    pub fn run_launcher(
        &mut self,
        window: &Window,
        model: &LauncherModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut nav_actions = Vec::new();
        let mut click_actions = Vec::new();
        let tab = &mut self.launcher_tab;
        let nav = &mut self.nav;
        let logo = self.logo_tex.as_ref();
        let output = self.ctx.run(raw, |ctx| {
            click_actions.clear();
            draw_launcher_with_logo(
                ctx,
                model,
                tab,
                nav,
                logo,
                &mut nav_actions,
                &mut click_actions,
            );
        });
        nav_actions.extend(click_actions);
        (self.finish(window, output), nav_actions)
    }

    pub fn run_pause(
        &mut self,
        window: &Window,
        model: &PauseModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut nav_actions = Vec::new();
        let mut click_actions = Vec::new();
        let tab = &mut self.pause_tab;
        let nav = &mut self.nav;
        let output = self.ctx.run(raw, |ctx| {
            click_actions.clear();
            draw_pause_ui(ctx, model, tab, nav, &mut nav_actions, &mut click_actions);
        });
        nav_actions.extend(click_actions);
        (self.finish(window, output), nav_actions)
    }

    pub fn run_backlog(
        &mut self,
        window: &Window,
        model: &BacklogModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut nav_actions = Vec::new();
        let mut click_actions = Vec::new();
        let nav = &mut self.nav;
        let output = self.ctx.run(raw, |ctx| {
            click_actions.clear();
            draw_backlog_ui(ctx, model, nav, &mut nav_actions, &mut click_actions);
        });
        nav_actions.extend(click_actions);
        (self.finish(window, output), nav_actions)
    }

    fn finish(&mut self, window: &Window, mut output: egui::FullOutput) -> egui::FullOutput {
        let platform = std::mem::take(&mut output.platform_output);
        self.winit_state.handle_platform_output(window, platform);
        output
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        pixels_per_point: f32,
        output: egui::FullOutput,
    ) {
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [width, height],
            pixels_per_point,
        };
        let paint_jobs = self.ctx.tessellate(output.shapes, pixels_per_point);
        for (id, delta) in &output.textures_delta.set {
            self.renderer.update_texture(device, queue, *id, delta);
        }
        let callback_cmds =
            self.renderer
                .update_buffers(device, queue, encoder, &paint_jobs, &screen);
        debug_assert!(callback_cmds.is_empty());
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &paint_jobs, &screen);
        }
        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }
    }
}

pub fn format_utc_timestamp(secs: u64) -> String {
    format!("{} UTC", crate::storage::format_timestamp(secs))
}

#[cfg(test)]
pub(crate) fn draw_launcher_ui(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    nav: &mut GuiNav,
    actions: &mut Vec<GuiAction>,
) {
    let mut clicks = Vec::new();
    draw_launcher_with_logo(ctx, model, tab, nav, None, actions, &mut clicks);
    actions.extend(clicks);
}

// =============================================================================================
// Keyboard Navigation Helpers
// =============================================================================================

fn step_enabled(cursor: &mut usize, enabled: &[bool], delta: isize) {
    let len = enabled.len();
    if len == 0 || !enabled.iter().any(|&e| e) {
        return;
    }
    let mut idx = (*cursor).min(len - 1);
    for _ in 0..len {
        idx = (idx as isize + delta).rem_euclid(len as isize) as usize;
        if enabled[idx] {
            *cursor = idx;
            return;
        }
    }
}

fn step_wrap(cursor: &mut usize, len: usize, delta: isize) {
    if len == 0 {
        *cursor = 0;
        return;
    }
    let cur = (*cursor).min(len - 1) as isize;
    *cursor = (cur + delta).rem_euclid(len as isize) as usize;
}

fn move_slot_cursor(cursor: &mut usize, key: NavKey) {
    let cur = (*cursor).min(NUM_SAVE_SLOTS.saturating_sub(1));
    let row = cur / 2;
    let col = cur % 2;
    let rows = NUM_SAVE_SLOTS.div_ceil(2);
    *cursor = match key {
        NavKey::Up => ((row + rows - 1) % rows) * 2 + col,
        NavKey::Down => ((row + 1) % rows) * 2 + col,
        NavKey::Left | NavKey::Right => row * 2 + (1 - col),
        NavKey::Confirm | NavKey::Space | NavKey::Back => cur,
    }
    .min(NUM_SAVE_SLOTS - 1);
}

fn step_language(current: Language, delta: isize) -> Language {
    let idx = LANGUAGES
        .iter()
        .position(|(l, _)| *l == current)
        .unwrap_or(0);
    let next = (idx as isize + delta).rem_euclid(LANGUAGES.len() as isize) as usize;
    LANGUAGES[next].0
}

fn step_secondary_language(current: Option<Language>, delta: isize) -> Option<Language> {
    let idx = SECONDARY_CHOICES
        .iter()
        .position(|&l| l == current)
        .unwrap_or(0);
    let next = (idx as isize + delta).rem_euclid(SECONDARY_CHOICES.len() as isize) as usize;
    SECONDARY_CHOICES[next]
}

fn secondary_label(s: &Strings, lang: Option<Language>) -> &'static str {
    match lang {
        None => s.bilingual_off,
        Some(l) => LANGUAGES
            .iter()
            .find(|(code, _)| *code == l)
            .map_or("", |(_, lbl)| *lbl),
    }
}

fn apply_settings_nav_key(
    row: usize,
    key: NavKey,
    config: &AppConfig,
    include_keybindings: bool,
    capturing: &mut Option<BindableAction>,
    actions: &mut Vec<GuiAction>,
) {
    let kb_start = SETTINGS_CORE_ROWS;
    let kb_end = kb_start + BindableAction::ALL.len();
    let is_confirm = matches!(key, NavKey::Confirm | NavKey::Space);
    match (row, key) {
        (0, NavKey::Left) => {
            actions.push(GuiAction::SetLanguage(step_language(config.language, -1)));
        }
        (0, NavKey::Right) | (0, NavKey::Confirm | NavKey::Space) => {
            actions.push(GuiAction::SetLanguage(step_language(config.language, 1)));
        }
        (1, NavKey::Left) => {
            actions.push(GuiAction::SetSecondaryLanguage(step_secondary_language(
                config.secondary_language,
                -1,
            )));
        }
        (1, NavKey::Right) | (1, NavKey::Confirm | NavKey::Space) => {
            actions.push(GuiAction::SetSecondaryLanguage(step_secondary_language(
                config.secondary_language,
                1,
            )));
        }
        (2, NavKey::Left | NavKey::Right) => {
            let d = if key == NavKey::Right {
                VOLUME_STEP
            } else {
                -VOLUME_STEP
            };
            let bgm = ((config.bgm_volume + d) * 20.0).round() / 20.0;
            actions.push(GuiAction::SetVolumes {
                bgm: bgm.clamp(0.0, 1.0),
                se: config.se_volume,
                voice: config.voice_volume,
            });
        }
        (3, NavKey::Left | NavKey::Right) => {
            let d = if key == NavKey::Right {
                VOLUME_STEP
            } else {
                -VOLUME_STEP
            };
            let se = ((config.se_volume + d) * 20.0).round() / 20.0;
            actions.push(GuiAction::SetVolumes {
                bgm: config.bgm_volume,
                se: se.clamp(0.0, 1.0),
                voice: config.voice_volume,
            });
        }
        (4, NavKey::Left | NavKey::Right) => {
            let d = if key == NavKey::Right {
                VOLUME_STEP
            } else {
                -VOLUME_STEP
            };
            let voice = ((config.voice_volume + d) * 20.0).round() / 20.0;
            actions.push(GuiAction::SetVolumes {
                bgm: config.bgm_volume,
                se: config.se_volume,
                voice: voice.clamp(0.0, 1.0),
            });
        }
        (5, NavKey::Left | NavKey::Right | NavKey::Confirm | NavKey::Space) => {
            actions.push(GuiAction::SetFullscreen(!config.fullscreen));
        }
        (6, NavKey::Left | NavKey::Right | NavKey::Confirm | NavKey::Space) => {
            actions.push(GuiAction::SetSteamPlaytime(!config.steam_playtime));
        }
        (r, _) if is_confirm && include_keybindings && (kb_start..kb_end).contains(&r) => {
            *capturing = Some(BindableAction::ALL[r - kb_start]);
        }
        (r, _) if is_confirm && include_keybindings && r == kb_end => {
            actions.push(GuiAction::ResetKeyBindings);
        }
        _ => {}
    }
}

// =============================================================================================
// Launcher (Title background + plain vertical menu + optional right panel)
// =============================================================================================

#[derive(Clone, Copy)]
enum LauncherEntry {
    Continue,
    NewGame,
    Saves,
    Chapters,
    Settings,
    Quit,
}

#[allow(clippy::too_many_arguments)]
fn draw_launcher_with_logo(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    nav: &mut GuiNav,
    logo_tex: Option<&TextureHandle>,
    nav_actions: &mut Vec<GuiAction>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();
    let pointer_moved = ctx.input(|i| i.pointer.delta().length_sq() > 0.0);
    let valid = model.dir_status.is_valid();
    let can_continue = model.has_auto_save && valid;

    let mut entries = Vec::with_capacity(6);
    if can_continue {
        entries.push((LauncherEntry::Continue, true));
    }
    entries.push((LauncherEntry::NewGame, valid));
    entries.push((LauncherEntry::Saves, true));
    entries.push((LauncherEntry::Chapters, valid));
    entries.push((LauncherEntry::Settings, true));
    entries.push((LauncherEntry::Quit, true));
    let enabled_flags: Vec<bool> = entries.iter().map(|(_, e)| *e).collect();
    if nav.launcher_cursor >= entries.len() || !enabled_flags[nav.launcher_cursor] {
        nav.launcher_cursor = enabled_flags.iter().position(|&e| e).unwrap_or(0);
    }

    let chapter_enabled: Vec<bool> = model
        .chapters
        .iter()
        .map(|ch| valid && model.unlocked_chapters.contains(ch.script))
        .collect();

    // Consume queued keyboard navigation before painting this frame.
    let pending = std::mem::take(&mut nav.pending_keys);
    for key in pending {
        let show_panel = *tab != LauncherTab::Play || !valid;
        if !show_panel {
            match key {
                NavKey::Up => step_enabled(&mut nav.launcher_cursor, &enabled_flags, -1),
                NavKey::Down => step_enabled(&mut nav.launcher_cursor, &enabled_flags, 1),
                NavKey::Confirm | NavKey::Space => {
                    if let Some(&(entry, true)) = entries.get(nav.launcher_cursor) {
                        match entry {
                            LauncherEntry::Continue => {
                                nav_actions.push(GuiAction::ContinueAutoSave)
                            }
                            LauncherEntry::NewGame => nav_actions.push(GuiAction::StartNewGame),
                            LauncherEntry::Saves => {
                                *tab = LauncherTab::Saves;
                                nav.slot_cursor = 0;
                            }
                            LauncherEntry::Chapters => {
                                *tab = LauncherTab::Chapters;
                                nav.chapter_cursor =
                                    chapter_enabled.iter().position(|&e| e).unwrap_or(0);
                                nav.scroll_to_cursor = true;
                            }
                            LauncherEntry::Settings => {
                                *tab = LauncherTab::Settings;
                                nav.settings_cursor = 0;
                                nav.scroll_to_cursor = true;
                            }
                            LauncherEntry::Quit => nav_actions.push(GuiAction::Quit),
                        }
                    }
                }
                NavKey::Left | NavKey::Right | NavKey::Back => {}
            }
        } else {
            let panel_tab = if *tab == LauncherTab::Play {
                LauncherTab::Settings
            } else {
                *tab
            };
            if key == NavKey::Back {
                if valid {
                    *tab = LauncherTab::Play;
                }
                continue;
            }
            match panel_tab {
                LauncherTab::Chapters => {
                    if chapter_enabled.iter().any(|&e| e) {
                        match key {
                            NavKey::Up => {
                                step_enabled(&mut nav.chapter_cursor, &chapter_enabled, -1);
                                nav.scroll_to_cursor = true;
                            }
                            NavKey::Down => {
                                step_enabled(&mut nav.chapter_cursor, &chapter_enabled, 1);
                                nav.scroll_to_cursor = true;
                            }
                            NavKey::Confirm | NavKey::Space => {
                                if chapter_enabled.get(nav.chapter_cursor) == Some(&true)
                                    && let Some(ch) = model.chapters.get(nav.chapter_cursor)
                                {
                                    nav_actions.push(GuiAction::StartChapter(ch.script.to_owned()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                LauncherTab::Saves => match key {
                    NavKey::Up | NavKey::Down | NavKey::Left | NavKey::Right => {
                        move_slot_cursor(&mut nav.slot_cursor, key);
                        nav.scroll_to_cursor = true;
                    }
                    NavKey::Confirm | NavKey::Space if valid => {
                        if model
                            .slots
                            .get(nav.slot_cursor)
                            .and_then(|o| o.as_ref())
                            .is_some()
                        {
                            nav_actions.push(GuiAction::LoadSlot(nav.slot_cursor + 1));
                        }
                    }
                    NavKey::Back | NavKey::Confirm | NavKey::Space => {}
                },
                LauncherTab::Settings | LauncherTab::Play => {
                    let total_rows = SETTINGS_CORE_ROWS + BindableAction::ALL.len() + 1;
                    match key {
                        NavKey::Up => {
                            step_wrap(&mut nav.settings_cursor, total_rows, -1);
                            nav.scroll_to_cursor = true;
                        }
                        NavKey::Down => {
                            step_wrap(&mut nav.settings_cursor, total_rows, 1);
                            nav.scroll_to_cursor = true;
                        }
                        NavKey::Left | NavKey::Right | NavKey::Confirm | NavKey::Space => {
                            apply_settings_nav_key(
                                nav.settings_cursor,
                                key,
                                model.config,
                                true,
                                &mut nav.capturing,
                                nav_actions,
                            );
                        }
                        NavKey::Back => {}
                    }
                }
            }
        }
    }

    let bg = ctx.layer_painter(egui::LayerId::background());
    paint_horizontal_scrim(
        &bg,
        Rect::from_min_max(
            screen.min,
            pos2(
                (screen.left() + screen.width() * 0.56).min(screen.left() + 700.0),
                screen.bottom(),
            ),
        ),
        &[
            (0.0, Color32::from_rgba_unmultiplied(8, 10, 14, 210)),
            (0.42, Color32::from_rgba_unmultiplied(8, 10, 14, 155)),
            (1.0, Color32::from_rgba_unmultiplied(8, 10, 14, 0)),
        ],
    );
    paint_vertical_gradient(
        &bg,
        Rect::from_min_max(pos2(screen.left(), screen.bottom() - 84.0), screen.max),
        Color32::from_rgba_unmultiplied(8, 10, 14, 0),
        Color32::from_rgba_unmultiplied(8, 10, 14, 210),
    );

    let show_panel = *tab != LauncherTab::Play || !valid;

    egui::Area::new(Id::new("launcher_menu"))
        .fixed_pos(pos2(screen.left() + 64.0, screen.top() + 72.0))
        .show(ctx, |ui| {
            ui.set_width(300.0);
            if let Some(tex) = logo_tex {
                let raw = tex.size_vec2();
                let scale = (300.0 / raw.x).min(110.0 / raw.y).min(1.0);
                ui.add(egui::Image::new((tex.id(), raw * scale)));
                ui.add_space(28.0);
            } else {
                ui.label(RichText::new(s.game_title).size(34.0).color(TEXT).strong());
                ui.add_space(28.0);
            }

            for (idx, &(entry, enabled)) in entries.iter().enumerate() {
                if matches!(entry, LauncherEntry::Quit) {
                    ui.add_space(6.0);
                }
                let (label, sub, is_open_tab) = match entry {
                    LauncherEntry::Continue => (
                        s.continue_,
                        model.auto_save_hint.map(|i| i.chapter_label.as_str()),
                        false,
                    ),
                    LauncherEntry::NewGame => (s.new_game, None, false),
                    LauncherEntry::Saves => (s.tab_saves, None, *tab == LauncherTab::Saves),
                    LauncherEntry::Chapters => {
                        (s.tab_chapters, None, *tab == LauncherTab::Chapters)
                    }
                    LauncherEntry::Settings => {
                        (s.tab_settings, None, *tab == LauncherTab::Settings)
                    }
                    LauncherEntry::Quit => (s.quit, None, false),
                };
                let highlighted = if show_panel {
                    is_open_tab
                } else {
                    idx == nav.launcher_cursor
                };
                let resp = title_item(ui, label, sub, highlighted, enabled);
                if enabled && resp.hovered() && pointer_moved {
                    nav.launcher_cursor = idx;
                }
                if resp.clicked() {
                    nav.launcher_cursor = idx;
                    match entry {
                        LauncherEntry::Continue => actions.push(GuiAction::ContinueAutoSave),
                        LauncherEntry::NewGame => actions.push(GuiAction::StartNewGame),
                        LauncherEntry::Saves => {
                            *tab = toggle_tab(*tab, LauncherTab::Saves);
                            nav.slot_cursor = 0;
                        }
                        LauncherEntry::Chapters => {
                            *tab = toggle_tab(*tab, LauncherTab::Chapters);
                            nav.chapter_cursor =
                                chapter_enabled.iter().position(|&e| e).unwrap_or(0);
                        }
                        LauncherEntry::Settings => {
                            *tab = toggle_tab(*tab, LauncherTab::Settings);
                            nav.settings_cursor = 0;
                        }
                        LauncherEntry::Quit => actions.push(GuiAction::Quit),
                    }
                }
            }
        });

    if show_panel {
        let panel_tab = if *tab == LauncherTab::Play {
            LauncherTab::Settings
        } else {
            *tab
        };
        let panel_w = match panel_tab {
            LauncherTab::Settings | LauncherTab::Play => 420.0_f32,
            LauncherTab::Chapters => 440.0_f32,
            LauncherTab::Saves => 520.0_f32,
        }
        .min((screen.width() - 340.0).max(340.0));

        bg.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(64));

        egui::SidePanel::right("launcher_sheet")
            .exact_width(panel_w)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(15, 17, 22, 228))
                    .inner_margin(Margin {
                        left: 28,
                        right: 28,
                        top: 32,
                        bottom: 24,
                    }),
            )
            .show(ctx, |ui| {
                let r = ui.max_rect().expand2(vec2(28.0, 32.0));
                ui.painter().line_segment(
                    [
                        pos2(r.left(), screen.top()),
                        pos2(r.left(), screen.bottom()),
                    ],
                    Stroke::new(1.0_f32, Color32::from_rgb(38, 40, 48)),
                );

                ui.horizontal(|ui| {
                    let heading = match panel_tab {
                        LauncherTab::Saves => s.tab_saves,
                        LauncherTab::Chapters => s.tab_chapters,
                        LauncherTab::Settings | LauncherTab::Play => s.tab_settings,
                    };
                    ui.label(RichText::new(heading).size(17.0).color(TEXT).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if valid && icon_close(ui).clicked() {
                            *tab = LauncherTab::Play;
                        }
                    });
                });
                ui.add_space(12.0);
                hairline(ui);
                ui.add_space(16.0);

                let avail_h = ui.available_height().max(200.0);
                match panel_tab {
                    LauncherTab::Settings | LauncherTab::Play => {
                        let scroll_target = std::mem::take(&mut nav.scroll_to_cursor);
                        egui::ScrollArea::vertical()
                            .id_salt("launcher_settings")
                            .min_scrolled_height(avail_h)
                            .max_height(avail_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                dir_section(ui, model.dir_status, s, actions);
                                ui.add_space(16.0);
                                hairline(ui);
                                ui.add_space(14.0);
                                settings_rows(
                                    ui,
                                    "launcher_bilingual",
                                    model.config,
                                    Some(&mut nav.settings_cursor),
                                    pointer_moved,
                                    scroll_target,
                                    s,
                                    actions,
                                );
                                ui.add_space(16.0);
                                hairline(ui);
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(s.tab_keybindings)
                                            .size(13.5)
                                            .color(TEXT)
                                            .strong(),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let reset_row =
                                            SETTINGS_CORE_ROWS + BindableAction::ALL.len();
                                        let focused = nav.settings_cursor == reset_row;
                                        let resp = text_link(
                                            ui,
                                            s.reset_defaults,
                                            if focused { Color32::WHITE } else { SUB },
                                        );
                                        if focused && scroll_target {
                                            ui.scroll_to_rect(resp.rect.expand(12.0), None);
                                        }
                                        if resp.hovered() && pointer_moved {
                                            nav.settings_cursor = reset_row;
                                        }
                                        if resp.clicked() {
                                            nav.capturing = None;
                                            actions.push(GuiAction::ResetKeyBindings);
                                        }
                                    });
                                });
                                ui.add_space(8.0);
                                keybindings_rows(
                                    ui,
                                    &model.config.keybindings,
                                    SETTINGS_CORE_ROWS,
                                    &mut nav.settings_cursor,
                                    &mut nav.capturing,
                                    pointer_moved,
                                    scroll_target,
                                    s,
                                );
                            });
                    }
                    LauncherTab::Chapters => {
                        let scroll_target = std::mem::take(&mut nav.scroll_to_cursor);
                        if chapter_enabled.get(nav.chapter_cursor) != Some(&true) {
                            nav.chapter_cursor =
                                chapter_enabled.iter().position(|&e| e).unwrap_or(0);
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("launcher_chapters")
                            .min_scrolled_height(avail_h)
                            .max_height(avail_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if model.chapters.is_empty() {
                                    ui.label(RichText::new(s.no_chapters).size(13.0).color(MUTED));
                                } else {
                                    for (idx, ch) in model.chapters.iter().enumerate() {
                                        let unlocked = model.unlocked_chapters.contains(ch.script);
                                        let enabled = valid && unlocked;
                                        let focused = enabled && idx == nav.chapter_cursor;
                                        let (lbl, script_col) = if unlocked {
                                            (ch.label(model.config.language), ch.script)
                                        } else {
                                            ("???", "")
                                        };
                                        let resp =
                                            chapter_row(ui, lbl, script_col, focused, enabled);
                                        if focused && scroll_target {
                                            ui.scroll_to_rect(resp.rect.expand(12.0), None);
                                        }
                                        if enabled && resp.hovered() && pointer_moved {
                                            nav.chapter_cursor = idx;
                                        }
                                        if enabled && resp.clicked() {
                                            nav.chapter_cursor = idx;
                                            actions.push(GuiAction::StartChapter(
                                                ch.script.to_owned(),
                                            ));
                                        }
                                    }
                                }
                            });
                    }
                    LauncherTab::Saves => {
                        let scroll_target = std::mem::take(&mut nav.scroll_to_cursor);
                        egui::ScrollArea::vertical()
                            .id_salt("launcher_saves")
                            .min_scrolled_height(avail_h)
                            .max_height(avail_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                slot_grid(
                                    ui,
                                    model.slots,
                                    SlotMode::Load,
                                    valid,
                                    &mut nav.slot_cursor,
                                    pointer_moved,
                                    scroll_target,
                                    s,
                                    actions,
                                );
                            });
                    }
                }
            });
    }

    egui::Area::new(Id::new("launcher_footer"))
        .fixed_pos(pos2(screen.left() + 64.0, screen.bottom() - 36.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let (dot, info) = match model.dir_status {
                    GameDirStatus::Valid {
                        path,
                        hfa_count,
                        chs_count,
                    } => {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("Steam");
                        (OK, format!("{name} · {hfa_count}/{chs_count}"))
                    }
                    GameDirStatus::Unset => (WARN, s.dir_unset.to_owned()),
                    GameDirStatus::Invalid { .. } => (DANGER, s.dir_invalid.to_owned()),
                };
                status_dot(ui, dot);
                ui.label(RichText::new(info).size(12.0).color(SUB));
                if text_link(ui, s.change_dir, TEXT).clicked() {
                    actions.push(GuiAction::PickGameDir);
                }
                ui.label(RichText::new("·").size(12.0).color(MUTED));
                ui.label(RichText::new(format!("v{VERSION}")).size(11.5).color(MUTED));
                if let Some(msg) = model.status_message {
                    ui.add_space(10.0);
                    ui.label(RichText::new(msg).size(12.0).color(TEXT));
                }
            });
        });
}

fn toggle_tab(current: LauncherTab, target: LauncherTab) -> LauncherTab {
    if current == target {
        LauncherTab::Play
    } else {
        target
    }
}

fn title_item(
    ui: &mut Ui,
    label: &str,
    sub: Option<&str>,
    active: bool,
    enabled: bool,
) -> Response {
    let h = if sub.is_some() { 50.0 } else { 38.0 };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(240.0, h), sense);
    let hot = enabled && active;

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let x = rect.left() + 14.0;
        if hot {
            let bar =
                Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(2.0, 18.0));
            p.rect_filled(bar, CornerRadius::same(1), Color32::WHITE);
        }
        let color = if !enabled {
            MUTED
        } else if hot {
            Color32::WHITE
        } else {
            TEXT.gamma_multiply(0.84)
        };
        let y = if sub.is_some() {
            rect.top() + 17.0
        } else {
            rect.center().y
        };
        let font = FontId::proportional(19.0);
        p.text(
            pos2(x + 1.0, y + 1.0),
            Align2::LEFT_CENTER,
            label,
            font.clone(),
            Color32::from_black_alpha(135),
        );
        p.text(pos2(x, y), Align2::LEFT_CENTER, label, font, color);
        if let Some(sub_text) = sub {
            p.text(
                pos2(x, rect.top() + 36.0),
                Align2::LEFT_CENTER,
                sub_text,
                FontId::proportional(11.5),
                SUB,
            );
        }
    }
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

// =============================================================================================
// In-game Esc Pause Menu (tight, auto-sized, zero dead space)
// =============================================================================================

#[derive(Clone, Copy)]
enum PauseEntry {
    Resume,
    Save,
    Load,
    Settings,
    Keybindings,
    ReturnToLauncher,
    Quit,
}

pub(crate) fn draw_pause_ui(
    ctx: &Context,
    model: &PauseModel<'_>,
    tab: &mut PauseTab,
    nav: &mut GuiNav,
    nav_actions: &mut Vec<GuiAction>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();
    let pointer_moved = ctx.input(|i| i.pointer.delta().length_sq() > 0.0);

    let mut entries = Vec::with_capacity(7);
    entries.push(PauseEntry::Resume);
    if !model.is_demo {
        entries.push(PauseEntry::Save);
        entries.push(PauseEntry::Load);
    }
    entries.push(PauseEntry::Settings);
    entries.push(PauseEntry::Keybindings);
    entries.push(PauseEntry::ReturnToLauncher);
    entries.push(PauseEntry::Quit);
    if nav.pause_cursor >= entries.len() {
        nav.pause_cursor = 0;
    }

    let pending = std::mem::take(&mut nav.pending_keys);
    for key in pending {
        match *tab {
            PauseTab::Menu => match key {
                NavKey::Up => step_wrap(&mut nav.pause_cursor, entries.len(), -1),
                NavKey::Down => step_wrap(&mut nav.pause_cursor, entries.len(), 1),
                NavKey::Back => nav_actions.push(GuiAction::ResumeGame),
                NavKey::Confirm | NavKey::Space => match entries[nav.pause_cursor] {
                    PauseEntry::Resume => nav_actions.push(GuiAction::ResumeGame),
                    PauseEntry::Save => {
                        *tab = PauseTab::Save;
                        nav.slot_cursor = 0;
                    }
                    PauseEntry::Load => {
                        *tab = PauseTab::Load;
                        nav.slot_cursor = 0;
                    }
                    PauseEntry::Settings => {
                        *tab = PauseTab::Settings;
                        nav.settings_cursor = 0;
                    }
                    PauseEntry::Keybindings => {
                        *tab = PauseTab::Keybindings;
                        nav.keybind_cursor = 0;
                    }
                    PauseEntry::ReturnToLauncher => nav_actions.push(GuiAction::ReturnToLauncher),
                    PauseEntry::Quit => nav_actions.push(GuiAction::Quit),
                },
                NavKey::Left | NavKey::Right => {}
            },
            PauseTab::Settings => match key {
                NavKey::Back => *tab = PauseTab::Menu,
                NavKey::Up => step_wrap(&mut nav.settings_cursor, SETTINGS_CORE_ROWS, -1),
                NavKey::Down => step_wrap(&mut nav.settings_cursor, SETTINGS_CORE_ROWS, 1),
                NavKey::Left | NavKey::Right | NavKey::Confirm | NavKey::Space => {
                    apply_settings_nav_key(
                        nav.settings_cursor,
                        key,
                        model.config,
                        false,
                        &mut nav.capturing,
                        nav_actions,
                    );
                }
            },
            PauseTab::Keybindings => {
                let total = BindableAction::ALL.len() + 1;
                match key {
                    NavKey::Back => *tab = PauseTab::Menu,
                    NavKey::Up => step_wrap(&mut nav.keybind_cursor, total, -1),
                    NavKey::Down => step_wrap(&mut nav.keybind_cursor, total, 1),
                    NavKey::Confirm | NavKey::Space => {
                        if let Some(&action) = BindableAction::ALL.get(nav.keybind_cursor) {
                            nav.capturing = Some(action);
                        } else {
                            nav_actions.push(GuiAction::ResetKeyBindings);
                        }
                    }
                    NavKey::Left | NavKey::Right => {}
                }
            }
            PauseTab::Save | PauseTab::Load => match key {
                NavKey::Back => *tab = PauseTab::Menu,
                NavKey::Up | NavKey::Down | NavKey::Left | NavKey::Right => {
                    move_slot_cursor(&mut nav.slot_cursor, key);
                    nav.scroll_to_cursor = true;
                }
                NavKey::Confirm | NavKey::Space => {
                    let slot = nav.slot_cursor + 1;
                    if *tab == PauseTab::Save {
                        nav_actions.push(GuiAction::SaveSlot(slot));
                    } else if model
                        .slots
                        .get(nav.slot_cursor)
                        .and_then(|o| o.as_ref())
                        .is_some()
                    {
                        nav_actions.push(GuiAction::LoadSlot(slot));
                    }
                }
            },
        }
    }

    egui::Area::new(Id::new("pause_backdrop"))
        .order(Order::Background)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(124));
        });

    egui::Area::new(Id::new("pause_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            panel_frame().show(ui, |ui| match *tab {
                PauseTab::Menu => {
                    ui.set_width(216.0);
                    for (idx, &entry) in entries.iter().enumerate() {
                        if matches!(entry, PauseEntry::ReturnToLauncher) {
                            ui.add_space(6.0);
                            hairline(ui);
                            ui.add_space(6.0);
                        }
                        let label = match entry {
                            PauseEntry::Resume => s.resume,
                            PauseEntry::Save => s.save_progress,
                            PauseEntry::Load => s.tab_saves,
                            PauseEntry::Settings => s.tab_settings,
                            PauseEntry::Keybindings => s.tab_keybindings,
                            PauseEntry::ReturnToLauncher => s.return_launcher,
                            PauseEntry::Quit => s.quit,
                        };
                        let selected = idx == nav.pause_cursor;
                        let resp = menu_row(ui, label, selected, true);
                        if resp.hovered() && pointer_moved {
                            nav.pause_cursor = idx;
                        }
                        if resp.clicked() {
                            nav.pause_cursor = idx;
                            match entry {
                                PauseEntry::Resume => actions.push(GuiAction::ResumeGame),
                                PauseEntry::Save => {
                                    *tab = PauseTab::Save;
                                    nav.slot_cursor = 0;
                                }
                                PauseEntry::Load => {
                                    *tab = PauseTab::Load;
                                    nav.slot_cursor = 0;
                                }
                                PauseEntry::Settings => {
                                    *tab = PauseTab::Settings;
                                    nav.settings_cursor = 0;
                                }
                                PauseEntry::Keybindings => {
                                    *tab = PauseTab::Keybindings;
                                    nav.keybind_cursor = 0;
                                }
                                PauseEntry::ReturnToLauncher => {
                                    actions.push(GuiAction::ReturnToLauncher)
                                }
                                PauseEntry::Quit => actions.push(GuiAction::Quit),
                            }
                        }
                        if matches!(entry, PauseEntry::Resume) {
                            ui.add_space(4.0);
                        }
                    }
                }
                PauseTab::Settings => {
                    ui.set_width(360.0);
                    subview_header(ui, s.tab_settings, s.back, tab);
                    if nav.settings_cursor >= SETTINGS_CORE_ROWS {
                        nav.settings_cursor = 0;
                    }
                    settings_rows(
                        ui,
                        "pause_bilingual",
                        model.config,
                        Some(&mut nav.settings_cursor),
                        pointer_moved,
                        false,
                        s,
                        actions,
                    );
                }
                PauseTab::Keybindings => {
                    ui.set_width(360.0);
                    ui.horizontal(|ui| {
                        if text_link(ui, s.back, SUB).clicked() {
                            nav.capturing = None;
                            *tab = PauseTab::Menu;
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(s.tab_keybindings)
                                .size(15.0)
                                .color(TEXT)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let reset_idx = BindableAction::ALL.len();
                            let focused = nav.keybind_cursor == reset_idx;
                            let resp = text_link(
                                ui,
                                s.reset_defaults,
                                if focused { Color32::WHITE } else { SUB },
                            );
                            if resp.hovered() && pointer_moved {
                                nav.keybind_cursor = reset_idx;
                            }
                            if resp.clicked() {
                                nav.capturing = None;
                                actions.push(GuiAction::ResetKeyBindings);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    hairline(ui);
                    ui.add_space(12.0);
                    keybindings_rows(
                        ui,
                        &model.config.keybindings,
                        0,
                        &mut nav.keybind_cursor,
                        &mut nav.capturing,
                        pointer_moved,
                        false,
                        s,
                    );
                }
                PauseTab::Save | PauseTab::Load => {
                    let is_save = *tab == PauseTab::Save;
                    ui.set_width(500.0);
                    subview_header(
                        ui,
                        if is_save {
                            s.save_progress
                        } else {
                            s.tab_saves
                        },
                        s.back,
                        tab,
                    );
                    if let Some(msg) = model.status_message {
                        ui.label(RichText::new(msg).size(12.0).color(SUB));
                        ui.add_space(6.0);
                    }
                    let scroll_target = std::mem::take(&mut nav.scroll_to_cursor);
                    let max_h = (screen.height() - 200.0).clamp(220.0, 440.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("pause_slots", is_save))
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            slot_grid(
                                ui,
                                model.slots,
                                if is_save {
                                    SlotMode::Save
                                } else {
                                    SlotMode::Load
                                },
                                true,
                                &mut nav.slot_cursor,
                                pointer_moved,
                                scroll_target,
                                s,
                                actions,
                            );
                        });
                }
            });
        });
}

// =============================================================================================
// Interactive Backlog Modal (Voice replay + exact jump + bilingual display)
// =============================================================================================

pub(crate) fn draw_backlog_ui(
    ctx: &Context,
    model: &BacklogModel<'_>,
    nav: &mut GuiNav,
    nav_actions: &mut Vec<GuiAction>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();
    let pointer_moved = ctx.input(|i| i.pointer.delta().length_sq() > 0.0);
    let count = model.entries.len();
    if count > 0 && nav.backlog_cursor >= count {
        nav.backlog_cursor = count - 1;
        nav.backlog_focus_voice = false;
    }
    let has_voice_at = |idx: usize| {
        model
            .entries
            .get(idx)
            .and_then(|e| e.voice_id.as_ref())
            .is_some()
    };
    if !has_voice_at(nav.backlog_cursor) {
        nav.backlog_focus_voice = false;
    }

    let pending = std::mem::take(&mut nav.pending_keys);
    for key in pending {
        match key {
            NavKey::Back => nav_actions.push(GuiAction::CloseBacklog),
            NavKey::Up if count > 0 => {
                nav.backlog_cursor = nav.backlog_cursor.saturating_sub(1);
                nav.backlog_focus_voice = false;
                nav.scroll_to_cursor = true;
            }
            NavKey::Down if count > 0 => {
                nav.backlog_cursor = (nav.backlog_cursor + 1).min(count - 1);
                nav.backlog_focus_voice = false;
                nav.scroll_to_cursor = true;
            }
            NavKey::Left | NavKey::Right if count > 0 => {
                if has_voice_at(nav.backlog_cursor) {
                    nav.backlog_focus_voice = !nav.backlog_focus_voice;
                } else {
                    nav.backlog_focus_voice = false;
                }
            }
            NavKey::Space if count > 0 && has_voice_at(nav.backlog_cursor) => {
                nav_actions.push(GuiAction::ReplayBacklogVoice(nav.backlog_cursor));
            }
            NavKey::Confirm if count > 0 => {
                if nav.backlog_focus_voice && has_voice_at(nav.backlog_cursor) {
                    nav_actions.push(GuiAction::ReplayBacklogVoice(nav.backlog_cursor));
                } else {
                    nav_actions.push(GuiAction::JumpToBacklog(nav.backlog_cursor));
                }
            }
            _ => {}
        }
    }

    egui::Area::new(Id::new("backlog_backdrop"))
        .order(Order::Background)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(148));
            if resp.clicked() {
                actions.push(GuiAction::CloseBacklog);
            }
        });

    let modal_w = (screen.width() - 160.0).clamp(560.0, 820.0);
    let modal_h = (screen.height() - 120.0).clamp(360.0, 580.0);
    let scroll_target = std::mem::take(&mut nav.scroll_to_cursor);
    let unlocked_list: Vec<_> = model
        .chapters
        .iter()
        .copied()
        .filter(|ch| model.unlocked_chapters.contains(ch.script))
        .collect();

    egui::Area::new(Id::new("backlog_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            panel_frame().show(ui, |ui| {
                ui.set_width(modal_w);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(s.backlog_title)
                            .size(16.0)
                            .color(TEXT)
                            .strong(),
                    );
                    if !unlocked_list.is_empty()
                        && let Some(cur_script) = model.selected_chapter
                    {
                        ui.add_space(12.0);
                        let cur_label = unlocked_list
                            .iter()
                            .find(|c| c.script.eq_ignore_ascii_case(cur_script))
                            .map(|c| c.label(model.config.language))
                            .unwrap_or(cur_script);
                        let mut selected = cur_script.to_owned();
                        egui::ComboBox::from_id_salt("backlog_chapter_select")
                            .width(170.0)
                            .selected_text(RichText::new(cur_label).size(12.5).color(TEXT))
                            .show_ui(ui, |ui| {
                                for ch in &unlocked_list {
                                    let lbl = ch.label(model.config.language);
                                    if ui
                                        .selectable_value(&mut selected, ch.script.to_owned(), lbl)
                                        .changed()
                                    {
                                        actions.push(GuiAction::SelectBacklogChapter(
                                            ch.script.to_owned(),
                                        ));
                                    }
                                }
                            });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_close(ui).clicked() {
                            actions.push(GuiAction::CloseBacklog);
                        }
                    });
                });
                ui.add_space(10.0);
                hairline(ui);
                ui.add_space(10.0);

                let list_h = (modal_h - 60.0).max(200.0);
                if model.entries.is_empty() {
                    ui.allocate_ui_with_layout(
                        vec2(modal_w, list_h),
                        Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| {
                            ui.label(RichText::new(s.backlog_empty).size(13.5).color(MUTED));
                        },
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt(("backlog_scroll", model.selected_chapter.unwrap_or("")))
                        .min_scrolled_height(list_h)
                        .max_height(list_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (idx, entry) in model.entries.iter().enumerate() {
                                let focused = idx == nav.backlog_cursor;
                                let voice_focused = focused && nav.backlog_focus_voice;
                                let resp = backlog_entry_row(
                                    ui,
                                    entry,
                                    focused,
                                    voice_focused,
                                    idx,
                                    actions,
                                );
                                if focused && scroll_target {
                                    ui.scroll_to_rect(resp.rect.expand(16.0), None);
                                }
                                if resp.hovered() && pointer_moved && nav.backlog_cursor != idx {
                                    nav.backlog_cursor = idx;
                                    nav.backlog_focus_voice = false;
                                }
                                if idx + 1 < model.entries.len() {
                                    ui.add_space(4.0);
                                    hairline(ui);
                                    ui.add_space(4.0);
                                }
                            }
                        });
                }
            });
        });
}

fn backlog_entry_row(
    ui: &mut Ui,
    entry: &BacklogRecord,
    focused: bool,
    voice_focused: bool,
    idx: usize,
    actions: &mut Vec<GuiAction>,
) -> Response {
    let fill = if focused {
        ROW_FOCUS
    } else {
        Color32::TRANSPARENT
    };
    let mut voice_clicked = false;
    let inner = Frame::NONE
        .fill(fill)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin {
            left: 12,
            right: 10,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(speaker) = entry.speaker.as_deref().filter(|n| !n.trim().is_empty()) {
                    ui.label(RichText::new(speaker).size(13.0).color(TEXT).strong());
                    ui.add_space(6.0);
                }
                if !entry.chapter_label.is_empty() {
                    ui.label(RichText::new(&entry.chapter_label).size(11.5).color(MUTED));
                }
                if entry.voice_id.is_some() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if speaker_icon_button(ui, voice_focused).clicked() {
                            voice_clicked = true;
                        }
                    });
                }
            });
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(&entry.text).size(14.0).color(TEXT)).wrap());
            if let Some(sec) = entry
                .secondary_text
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                && entry.secondary_language != Some(entry.language)
            {
                ui.add_space(3.0);
                ui.add(Label::new(RichText::new(sec).size(12.5).color(SUB)).wrap());
            }
        });
    let resp = inner.response.interact(Sense::click());
    if voice_clicked {
        actions.push(GuiAction::ReplayBacklogVoice(idx));
    } else if resp.clicked() {
        actions.push(GuiAction::JumpToBacklog(idx));
    }
    if focused && !voice_focused {
        let r = resp.rect;
        let bar = Rect::from_center_size(pos2(r.left() + 2.0, r.center().y), vec2(2.0, 24.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(1), Color32::WHITE);
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Minimal vector speaker icon button (no emoji font dependency).
fn speaker_icon_button(ui: &mut Ui, focused: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if focused {
            p.rect_filled(rect, CornerRadius::same(5), PRIMARY_FILL);
        } else if resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(5), HOVER);
        }
        let fg = if focused {
            PRIMARY_INK
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            SUB
        };
        let cx = rect.center().x - 2.0;
        let cy = rect.center().y;
        // Speaker cone polygon.
        let cone = vec![
            pos2(cx - 5.5, cy - 2.5),
            pos2(cx - 2.5, cy - 2.5),
            pos2(cx + 1.0, cy - 5.5),
            pos2(cx + 1.0, cy + 5.5),
            pos2(cx - 2.5, cy + 2.5),
            pos2(cx - 5.5, cy + 2.5),
        ];
        p.add(egui::Shape::convex_polygon(cone, fg, Stroke::NONE));
        // Two crisp sound-wave strokes.
        let stroke = Stroke::new(1.4_f32, fg);
        p.line_segment([pos2(cx + 3.5, cy - 2.4), pos2(cx + 4.3, cy)], stroke);
        p.line_segment([pos2(cx + 4.3, cy), pos2(cx + 3.5, cy + 2.4)], stroke);
        p.line_segment([pos2(cx + 5.8, cy - 4.2), pos2(cx + 7.2, cy)], stroke);
        p.line_segment([pos2(cx + 7.2, cy), pos2(cx + 5.8, cy + 4.2)], stroke);
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn subview_header(ui: &mut Ui, title: &str, back_label: &str, tab: &mut PauseTab) {
    ui.horizontal(|ui| {
        if text_link(ui, back_label, SUB).clicked() {
            *tab = PauseTab::Menu;
        }
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(15.0).color(TEXT).strong());
    });
    ui.add_space(8.0);
    hairline(ui);
    ui.add_space(12.0);
}

fn menu_row(ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), sense);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if selected {
            PRIMARY_FILL
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(6), fill);
        }
        let color = if selected { PRIMARY_INK } else { TEXT };
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(14.0),
            color,
        );
    }
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

// =============================================================================================
// Shared plain components
// =============================================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotMode {
    Save,
    Load,
}

#[allow(clippy::too_many_arguments)]
fn slot_grid(
    ui: &mut Ui,
    slots: &[Option<SaveSlotInfo>],
    mode: SlotMode,
    can_load: bool,
    cursor: &mut usize,
    pointer_moved: bool,
    scroll_target: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let confirm_id = Id::new("slot_del_confirm");
    let mut pending_del: Option<usize> = ui.data(|d| d.get_temp(confirm_id));
    let gap = 8.0;
    let col_w = ((ui.available_width() - gap) * 0.5).max(160.0);

    for row in 0..NUM_SAVE_SLOTS.div_ceil(2) {
        ui.horizontal_top(|ui| {
            for col in 0..2 {
                let idx = row * 2 + col;
                if idx >= NUM_SAVE_SLOTS {
                    break;
                }
                if col == 1 {
                    ui.add_space(gap);
                }
                let slot = idx + 1;
                let info = slots.get(idx).and_then(|o| o.as_ref());
                let focused = idx == *cursor;
                let hovered = slot_card(
                    ui,
                    col_w,
                    slot,
                    info,
                    mode,
                    can_load,
                    focused,
                    scroll_target,
                    &mut pending_del,
                    s,
                    actions,
                );
                if hovered && pointer_moved {
                    *cursor = idx;
                }
            }
        });
        ui.add_space(gap);
    }
    ui.data_mut(|d| {
        if let Some(slot) = pending_del {
            d.insert_temp(confirm_id, slot);
        } else {
            d.remove_temp::<usize>(confirm_id);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn slot_card(
    ui: &mut Ui,
    width: f32,
    slot: usize,
    info: Option<&SaveSlotInfo>,
    mode: SlotMode,
    can_load: bool,
    focused: bool,
    scroll_target: bool,
    pending_del: &mut Option<usize>,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) -> bool {
    let stroke_color = if focused { FOCUS_BORDER } else { BORDER };
    let resp = Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, stroke_color))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width - 20.0);
                ui.set_min_height(80.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{slot:02}"))
                            .size(11.5)
                            .monospace()
                            .color(MUTED),
                    );
                    if let Some(info) = info {
                        ui.add(
                            Label::new(
                                RichText::new(&info.chapter_label)
                                    .size(13.0)
                                    .color(TEXT)
                                    .strong(),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(RichText::new(s.empty_slot).size(12.5).color(MUTED));
                    }
                });
                if let Some(info) = info {
                    ui.label(
                        RichText::new(format_utc_timestamp(info.saved_at_secs))
                            .size(11.0)
                            .color(MUTED),
                    );
                    if !info.excerpt.is_empty() {
                        ui.add(
                            Label::new(RichText::new(&info.excerpt).size(12.0).color(SUB))
                                .truncate(),
                        );
                    }
                } else {
                    ui.add_space(18.0);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    match mode {
                        SlotMode::Save => {
                            let lbl = if info.is_some() {
                                s.overwrite
                            } else {
                                s.save_here
                            };
                            if plain_button(ui, lbl, info.is_none(), true).clicked() {
                                *pending_del = None;
                                actions.push(GuiAction::SaveSlot(slot));
                            }
                        }
                        SlotMode::Load => {
                            if info.is_some() && plain_button(ui, s.load, true, can_load).clicked()
                            {
                                *pending_del = None;
                                actions.push(GuiAction::LoadSlot(slot));
                            }
                        }
                    }
                    if info.is_some() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let confirming = *pending_del == Some(slot);
                            let lbl = if confirming { s.confirm_del } else { s.delete };
                            if text_link(ui, lbl, DANGER).clicked() {
                                if confirming {
                                    *pending_del = None;
                                    actions.push(GuiAction::DeleteSlot(slot));
                                } else {
                                    *pending_del = Some(slot);
                                }
                            }
                        });
                    }
                });
            });
        })
        .response;
    if focused && scroll_target {
        ui.scroll_to_rect(resp.rect.expand(12.0), None);
    }
    resp.hovered()
}

fn chapter_row(ui: &mut Ui, label: &str, script: &str, focused: bool, enabled: bool) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), sense);
    let hot = enabled && focused;
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if hot {
            p.rect_filled(rect, CornerRadius::same(6), HOVER);
            let bar =
                Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(2.0, 16.0));
            p.rect_filled(bar, CornerRadius::same(1), Color32::WHITE);
        }
        p.text(
            rect.left_center() + vec2(12.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            if !enabled {
                MUTED
            } else if hot {
                Color32::WHITE
            } else {
                TEXT
            },
        );
        if !script.is_empty() {
            p.text(
                rect.right_center() - vec2(10.0, 0.0),
                Align2::RIGHT_CENTER,
                script,
                FontId::monospace(11.5),
                MUTED,
            );
        }
    }
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn dir_section(ui: &mut Ui, status: &GameDirStatus, s: &Strings, actions: &mut Vec<GuiAction>) {
    ui.label(RichText::new(s.game_dir_label).size(12.5).color(SUB));
    ui.add_space(4.0);
    match status {
        GameDirStatus::Valid {
            path,
            hfa_count,
            chs_count,
        } => {
            ui.add(
                Label::new(
                    RichText::new(path.display().to_string())
                        .size(12.0)
                        .monospace()
                        .color(TEXT),
                )
                .truncate(),
            );
            ui.label(
                RichText::new(format!(
                    "{hfa_count} {} · {chs_count} {}",
                    s.archives, s.scripts
                ))
                .size(11.5)
                .color(OK),
            );
        }
        GameDirStatus::Unset => {
            ui.label(RichText::new(s.dir_unset_hint).size(12.5).color(WARN));
        }
        GameDirStatus::Invalid { path, reason } => {
            ui.add(
                Label::new(
                    RichText::new(path.display().to_string())
                        .size(12.0)
                        .monospace()
                        .color(SUB),
                )
                .truncate(),
            );
            ui.label(RichText::new(reason).size(12.0).color(DANGER));
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if plain_button(ui, s.browse, !status.is_valid(), true).clicked() {
            actions.push(GuiAction::PickGameDir);
        }
        if plain_button(ui, s.auto_detect, false, true).clicked() {
            actions.push(GuiAction::AutoDetectGameDir);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn settings_rows(
    ui: &mut Ui,
    combo_id: &str,
    config: &AppConfig,
    mut cursor: Option<&mut usize>,
    pointer_moved: bool,
    scroll_target: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    const LABEL_W: f32 = 64.0;

    let mut run_row = |ui: &mut Ui, row_idx: usize, body: &mut dyn FnMut(&mut Ui)| {
        let focused = cursor.as_deref() == Some(&row_idx);
        let resp = focused_row_frame(ui, focused, body);
        if focused && scroll_target {
            ui.scroll_to_rect(resp.rect.expand(12.0), None);
        }
        if resp.hovered()
            && pointer_moved
            && let Some(c) = cursor.as_deref_mut()
        {
            *c = row_idx;
        }
    };

    run_row(ui, 0, &mut |ui| {
        ui.horizontal(|ui| {
            left_label(ui, LABEL_W, 24.0, s.language);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for &(lang, label) in LANGUAGES.iter().rev() {
                    if seg_button(ui, label, config.language == lang).clicked()
                        && config.language != lang
                    {
                        actions.push(GuiAction::SetLanguage(lang));
                    }
                }
            });
        });
    });
    ui.add_space(4.0);

    run_row(ui, 1, &mut |ui| {
        ui.horizontal(|ui| {
            left_label(ui, LABEL_W, 24.0, s.bilingual);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut selected = config.secondary_language;
                egui::ComboBox::from_id_salt(combo_id)
                    .width(108.0)
                    .selected_text(
                        RichText::new(secondary_label(s, selected))
                            .size(12.5)
                            .color(TEXT),
                    )
                    .show_ui(ui, |ui| {
                        for choice in SECONDARY_CHOICES {
                            let lbl = secondary_label(s, choice);
                            if ui.selectable_value(&mut selected, choice, lbl).changed() {
                                actions.push(GuiAction::SetSecondaryLanguage(selected));
                            }
                        }
                    });
            });
        });
    });
    ui.add_space(4.0);

    let mut bgm = config.bgm_volume;
    let mut se = config.se_volume;
    let mut voice = config.voice_volume;
    let mut changed = false;
    run_row(ui, 2, &mut |ui| {
        changed |= volume_row(ui, LABEL_W, s.bgm, &mut bgm);
    });
    run_row(ui, 3, &mut |ui| {
        changed |= volume_row(ui, LABEL_W, s.se, &mut se);
    });
    run_row(ui, 4, &mut |ui| {
        changed |= volume_row(ui, LABEL_W, s.voice, &mut voice);
    });
    if changed {
        actions.push(GuiAction::SetVolumes { bgm, se, voice });
    }
    ui.add_space(4.0);

    run_row(ui, 5, &mut |ui| {
        ui.horizontal(|ui| {
            left_label(ui, LABEL_W, 24.0, s.fullscreen);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut fs = config.fullscreen;
                if ui.checkbox(&mut fs, "").changed() {
                    actions.push(GuiAction::SetFullscreen(fs));
                }
            });
        });
    });
    ui.add_space(4.0);

    run_row(ui, 6, &mut |ui| {
        ui.horizontal(|ui| {
            left_label(ui, LABEL_W + 16.0, 24.0, s.steam_playtime);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut sp = config.steam_playtime;
                if ui.checkbox(&mut sp, "").changed() {
                    actions.push(GuiAction::SetSteamPlaytime(sp));
                }
            });
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn keybindings_rows(
    ui: &mut Ui,
    bindings: &KeyBindings,
    row_offset: usize,
    cursor: &mut usize,
    capturing: &mut Option<BindableAction>,
    pointer_moved: bool,
    scroll_target: bool,
    s: &Strings,
) {
    for (i, &action) in BindableAction::ALL.iter().enumerate() {
        let row_idx = row_offset + i;
        let focused = *cursor == row_idx;
        let is_cap = *capturing == Some(action);
        let mut clicked = false;
        let resp = focused_row_frame(ui, focused || is_cap, &mut |ui| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    vec2((ui.available_width() - 80.0).max(120.0), 24.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(RichText::new(action_label(s, action)).size(13.0).color(
                            if focused || is_cap {
                                Color32::WHITE
                            } else {
                                Color32::from_rgb(202, 206, 216)
                            },
                        ));
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let key_text = if is_cap {
                        s.press_key
                    } else {
                        bindings.get(action)
                    };
                    if key_pill_button(ui, key_text, is_cap).clicked() {
                        clicked = true;
                    }
                });
            });
        });
        if focused && scroll_target {
            ui.scroll_to_rect(resp.rect.expand(12.0), None);
        }
        if resp.hovered() && pointer_moved {
            *cursor = row_idx;
        }
        if clicked {
            *cursor = row_idx;
            *capturing = if is_cap { None } else { Some(action) };
        }
    }
}

fn focused_row_frame(ui: &mut Ui, focused: bool, body: &mut dyn FnMut(&mut Ui)) -> Response {
    let fill = if focused {
        ROW_FOCUS
    } else {
        Color32::TRANSPARENT
    };
    let resp = Frame::NONE
        .fill(fill)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin {
            left: 10,
            right: 6,
            top: 3,
            bottom: 3,
        })
        .show(ui, |ui| {
            body(ui);
        })
        .response;
    if focused {
        let r = resp.rect;
        let bar = Rect::from_center_size(pos2(r.left() + 2.0, r.center().y), vec2(2.0, 14.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(1), Color32::WHITE);
    }
    resp
}

fn key_pill_button(ui: &mut Ui, label: &str, capturing: bool) -> Response {
    let (fill, color, border) = if capturing {
        (PRIMARY_FILL, PRIMARY_INK, PRIMARY_FILL)
    } else {
        (CARD, TEXT, BORDER)
    };
    let text = if capturing {
        RichText::new(label).size(11.5).color(color)
    } else {
        RichText::new(label).size(12.0).monospace().color(color)
    };
    let btn = egui::Button::new(text)
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(5))
        .min_size(vec2(68.0, 24.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

fn left_label(ui: &mut Ui, width: f32, height: f32, text: &str) {
    ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(text)
                    .size(13.0)
                    .color(Color32::from_rgb(202, 206, 216)),
            );
        },
    );
}

fn volume_row(ui: &mut Ui, label_w: f32, label: &str, value: &mut f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        left_label(ui, label_w, 24.0, label);
        let pct = (*value * 100.0).round() as i32;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.allocate_ui_with_layout(
                vec2(40.0, 24.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new(format!("{pct}%"))
                            .size(12.0)
                            .monospace()
                            .color(SUB),
                    );
                },
            );
            let w = (ui.available_width() - 8.0).clamp(80.0, 220.0);
            ui.spacing_mut().slider_width = w;
            if ui
                .add(egui::Slider::new(value, 0.0..=1.0).show_value(false))
                .changed()
            {
                changed = true;
            }
        });
    });
    changed
}

fn panel_frame() -> Frame {
    Frame::NONE
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(20))
        .shadow(Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(120),
        })
}

fn plain_button(ui: &mut Ui, label: &str, primary: bool, enabled: bool) -> Response {
    let (fill, color, border) = if primary {
        (PRIMARY_FILL, PRIMARY_INK, PRIMARY_FILL)
    } else {
        (CARD, TEXT, BORDER)
    };
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(color))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(6))
        .min_size(vec2(0.0, 28.0));
    let resp = ui.add_enabled(enabled, btn);
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn seg_button(ui: &mut Ui, label: &str, active: bool) -> Response {
    let (fill, color, border) = if active {
        (ACTIVE, Color32::WHITE, Color32::from_rgb(76, 80, 96))
    } else {
        (Color32::TRANSPARENT, SUB, Color32::TRANSPARENT)
    };
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(color))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(5))
        .min_size(vec2(0.0, 24.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

fn text_link(ui: &mut Ui, label: &str, color: Color32) -> Response {
    let resp = ui
        .add(Label::new(RichText::new(label).size(12.5).color(color)).sense(Sense::click()))
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        let r = resp.rect;
        ui.painter().line_segment(
            [pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())],
            Stroke::new(1.0_f32, color),
        );
    }
    resp
}

fn icon_close(ui: &mut Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(5), HOVER);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(17.0),
            if resp.hovered() { TEXT } else { SUB },
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

fn hairline(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, DIVIDER);
}

fn paint_vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    for (pos, color) in [
        (rect.left_top(), top),
        (rect.right_top(), top),
        (rect.left_bottom(), bottom),
        (rect.right_bottom(), bottom),
    ] {
        mesh.vertices.push(Vertex {
            pos,
            uv: pos2(0.0, 0.0),
            color,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 1, 3, 2]);
    painter.add(egui::Shape::mesh(mesh));
}

fn paint_horizontal_scrim(painter: &Painter, rect: Rect, stops: &[(f32, Color32)]) {
    if stops.len() < 2 {
        return;
    }
    let mut mesh = Mesh::default();
    for &(t, color) in stops {
        let x = rect.left() + rect.width() * t;
        mesh.vertices.push(Vertex {
            pos: pos2(x, rect.top()),
            uv: pos2(0.0, 0.0),
            color,
        });
        mesh.vertices.push(Vertex {
            pos: pos2(x, rect.bottom()),
            uv: pos2(0.0, 0.0),
            color,
        });
    }
    for i in 0..(stops.len() - 1) {
        let b = (i * 2) as u32;
        mesh.indices
            .extend_from_slice(&[b, b + 2, b + 1, b + 2, b + 3, b + 1]);
    }
    painter.add(egui::Shape::mesh(mesh));
}

// =============================================================================================
// Theme & System CJK Fonts
// =============================================================================================

fn apply_theme(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 4.0);
        style.spacing.slider_rail_height = 4.0;
        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = SURFACE;
        v.window_fill = SURFACE;
        v.extreme_bg_color = Color32::from_rgb(14, 15, 19);
        v.slider_trailing_fill = true;
        v.selection.bg_fill = ACTIVE;
        v.selection.stroke = Stroke::new(1.0_f32, TEXT);
        v.interact_cursor = Some(CursorIcon::PointingHand);
    });
}

fn load_system_fonts() -> Vec<LoadedFont> {
    let mut out: Vec<LoadedFont> = Vec::new();
    for &(path, index, role) in SYSTEM_FONT_CANDIDATES {
        if out.iter().any(|(_, r, _)| *r == role) {
            continue;
        }
        let Some(bytes) = read_font_bytes(path) else {
            continue;
        };
        if !sfnt_face_is_parseable(bytes, index) {
            warn!(font = path, index, "skipping unparseable system font");
            continue;
        }
        let mut data = FontData::from_static(bytes);
        data.index = index;
        out.push((format!("{role:?}:{path}#{index}"), role, Arc::new(data)));
    }
    info!(fonts = out.len(), "loaded GUI system fonts");
    out
}

fn read_font_bytes(path: &str) -> Option<&'static [u8]> {
    type Cache = Mutex<HashMap<String, Option<&'static [u8]>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Cache::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(hit) = cache.get(path) {
        return *hit;
    }
    let bytes = Path::new(path)
        .is_file()
        .then(|| std::fs::read(path).ok())
        .flatten()
        .map(|b| -> &'static [u8] { Box::leak(b.into_boxed_slice()) });
    cache.insert(path.to_owned(), bytes);
    bytes
}

fn sfnt_face_is_parseable(bytes: &[u8], index: u32) -> bool {
    fn be32(b: &[u8], at: usize) -> Option<u32> {
        b.get(at..at + 4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map(u32::from_be_bytes)
    }
    fn be16(b: &[u8], at: usize) -> Option<u16> {
        b.get(at..at + 2)
            .and_then(|s| <[u8; 2]>::try_from(s).ok())
            .map(u16::from_be_bytes)
    }
    fn check(b: &[u8], index: u32) -> Option<()> {
        let face = if b.get(..4)? == b"ttcf" {
            (index < be32(b, 8)?).then_some(())?;
            be32(b, 12 + 4 * index as usize)? as usize
        } else {
            (index == 0).then_some(())?;
            0
        };
        matches!(be32(b, face)?, 0x0001_0000 | 0x4F54_544F | 0x7472_7565).then_some(())?;
        let tables = usize::from(be16(b, face + 4)?);
        let mut required = 0u8;
        for i in 0..tables {
            let rec = face + 12 + 16 * i;
            let bit = match b.get(rec..rec + 4)? {
                b"head" => 1,
                b"hhea" => 2,
                b"maxp" => 4,
                _ => continue,
            };
            let (offset, len) = (be32(b, rec + 8)? as usize, be32(b, rec + 12)? as usize);
            b.get(offset..offset.checked_add(len)?)?;
            required |= bit;
        }
        (required == 7).then_some(())
    }
    check(bytes, index).is_some()
}

fn build_font_definitions(loaded: &[LoadedFont], lang: Language) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    for (name, _, data) in loaded {
        defs.font_data.insert(name.clone(), Arc::clone(data));
    }
    let ordered: Vec<String> = FontRole::priority(lang)
        .iter()
        .flat_map(|role| {
            loaded
                .iter()
                .filter(move |(_, r, _)| r == role)
                .map(|(name, _, _)| name.clone())
        })
        .collect();
    let proportional = defs.families.entry(FontFamily::Proportional).or_default();
    let builtin = std::mem::take(proportional);
    proportional.extend(ordered.iter().cloned());
    proportional.extend(builtin);
    defs.families
        .entry(FontFamily::Monospace)
        .or_default()
        .extend(ordered);
    defs
}

// =============================================================================================
// Localized strings
// =============================================================================================

struct Strings {
    game_title: &'static str,
    tab_saves: &'static str,
    tab_chapters: &'static str,
    tab_settings: &'static str,
    tab_keybindings: &'static str,
    continue_: &'static str,
    new_game: &'static str,
    resume: &'static str,
    save_progress: &'static str,
    return_launcher: &'static str,
    quit: &'static str,
    back: &'static str,
    browse: &'static str,
    auto_detect: &'static str,
    change_dir: &'static str,
    game_dir_label: &'static str,
    dir_unset: &'static str,
    dir_invalid: &'static str,
    dir_unset_hint: &'static str,
    archives: &'static str,
    scripts: &'static str,
    language: &'static str,
    bilingual: &'static str,
    bilingual_off: &'static str,
    bgm: &'static str,
    se: &'static str,
    voice: &'static str,
    fullscreen: &'static str,
    steam_playtime: &'static str,
    empty_slot: &'static str,
    save_here: &'static str,
    overwrite: &'static str,
    load: &'static str,
    delete: &'static str,
    confirm_del: &'static str,
    no_chapters: &'static str,
    reset_defaults: &'static str,
    press_key: &'static str,
    backlog_title: &'static str,
    backlog_empty: &'static str,
    kb_advance: &'static str,
    kb_language: &'static str,
    kb_bilingual: &'static str,
    kb_backlog: &'static str,
    kb_hide_ui: &'static str,
    kb_hint: &'static str,
    kb_auto: &'static str,
    kb_skip: &'static str,
    kb_quick_save: &'static str,
    kb_quick_load: &'static str,
    kb_fullscreen: &'static str,
}

fn action_label(s: &Strings, action: BindableAction) -> &'static str {
    match action {
        BindableAction::Advance => s.kb_advance,
        BindableAction::CycleLanguage => s.kb_language,
        BindableAction::ToggleBilingual => s.kb_bilingual,
        BindableAction::Backlog => s.kb_backlog,
        BindableAction::HideUi => s.kb_hide_ui,
        BindableAction::ToggleHint => s.kb_hint,
        BindableAction::Auto => s.kb_auto,
        BindableAction::Skip => s.kb_skip,
        BindableAction::QuickSave => s.kb_quick_save,
        BindableAction::QuickLoad => s.kb_quick_load,
        BindableAction::Fullscreen => s.kb_fullscreen,
    }
}

const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::ZhHans => &Strings {
            game_title: "魔法使之夜",
            tab_saves: "读取存档",
            tab_chapters: "章节选择",
            tab_settings: "设置",
            tab_keybindings: "快捷键",
            continue_: "继续游戏",
            new_game: "新游戏",
            resume: "继续游玩",
            save_progress: "保存进度",
            return_launcher: "返回标题",
            quit: "退出",
            back: "← 返回",
            browse: "选择目录…",
            auto_detect: "自动检测",
            change_dir: "更改",
            game_dir_label: "Steam 游戏目录",
            dir_unset: "未配置目录",
            dir_invalid: "目录无效",
            dir_unset_hint: "请选择 Steam 版《魔法使之夜》安装目录",
            archives: "资源包",
            scripts: "脚本",
            language: "语言",
            bilingual: "双语字幕",
            bilingual_off: "关闭",
            bgm: "音乐",
            se: "音效",
            voice: "语音",
            fullscreen: "全屏",
            steam_playtime: "Steam 计时",
            empty_slot: "空",
            save_here: "保存",
            overwrite: "覆盖",
            load: "读取",
            delete: "删除",
            confirm_del: "确认?",
            no_chapters: "请先配置有效的 Steam 游戏目录",
            reset_defaults: "恢复默认",
            press_key: "按键…",
            backlog_title: "对话历史",
            backlog_empty: "暂无对话记录",
            kb_advance: "推进 / 确认",
            kb_language: "切换语言",
            kb_bilingual: "双语字幕",
            kb_backlog: "对话历史",
            kb_hide_ui: "隐藏界面",
            kb_hint: "操作提示",
            kb_auto: "自动模式",
            kb_skip: "快进（按住）",
            kb_quick_save: "快速保存",
            kb_quick_load: "快速读取",
            kb_fullscreen: "全屏切换",
        },
        Language::ZhHant => &Strings {
            game_title: "魔法使之夜",
            tab_saves: "讀取存檔",
            tab_chapters: "章節選擇",
            tab_settings: "設定",
            tab_keybindings: "快速鍵",
            continue_: "繼續遊戲",
            new_game: "新遊戲",
            resume: "繼續遊玩",
            save_progress: "保存進度",
            return_launcher: "返回標題",
            quit: "結束",
            back: "← 返回",
            browse: "選擇目錄…",
            auto_detect: "自動偵測",
            change_dir: "變更",
            game_dir_label: "Steam 遊戲目錄",
            dir_unset: "未設定目錄",
            dir_invalid: "目錄無效",
            dir_unset_hint: "請選擇 Steam 版《魔法使之夜》安裝目錄",
            archives: "資源包",
            scripts: "腳本",
            language: "語言",
            bilingual: "雙語字幕",
            bilingual_off: "關閉",
            bgm: "音樂",
            se: "音效",
            voice: "語音",
            fullscreen: "全螢幕",
            steam_playtime: "Steam 計時",
            empty_slot: "空",
            save_here: "保存",
            overwrite: "覆蓋",
            load: "讀取",
            delete: "刪除",
            confirm_del: "確認?",
            no_chapters: "請先配置有效的 Steam 遊戲目錄",
            reset_defaults: "恢復預設",
            press_key: "按鍵…",
            backlog_title: "對話歷史",
            backlog_empty: "暫無對話紀錄",
            kb_advance: "推進 / 確認",
            kb_language: "切換語言",
            kb_bilingual: "雙語字幕",
            kb_backlog: "對話歷史",
            kb_hide_ui: "隱藏介面",
            kb_hint: "操作提示",
            kb_auto: "自動模式",
            kb_skip: "快進（按住）",
            kb_quick_save: "快速保存",
            kb_quick_load: "快速讀取",
            kb_fullscreen: "全螢幕切換",
        },
        Language::Ja => &Strings {
            game_title: "魔法使いの夜",
            tab_saves: "ロード",
            tab_chapters: "チャプター",
            tab_settings: "設定",
            tab_keybindings: "キー設定",
            continue_: "つづきから",
            new_game: "はじめから",
            resume: "再開",
            save_progress: "セーブ",
            return_launcher: "タイトルへ",
            quit: "終了",
            back: "← 戻る",
            browse: "フォルダ選択…",
            auto_detect: "自動検出",
            change_dir: "変更",
            game_dir_label: "Steam インストール先",
            dir_unset: "未設定",
            dir_invalid: "無効なフォルダ",
            dir_unset_hint: "Steam 版『魔法使いの夜』のフォルダを選択してください",
            archives: "アーカイブ",
            scripts: "スクリプト",
            language: "言語",
            bilingual: "二言語字幕",
            bilingual_off: "オフ",
            bgm: "BGM",
            se: "SE",
            voice: "ボイス",
            fullscreen: "全画面",
            steam_playtime: "Steam 計測",
            empty_slot: "空き",
            save_here: "保存",
            overwrite: "上書き",
            load: "読込",
            delete: "削除",
            confirm_del: "確認?",
            no_chapters: "Steam フォルダを設定してください",
            reset_defaults: "初期設定",
            press_key: "入力…",
            backlog_title: "バックログ",
            backlog_empty: "履歴はありません",
            kb_advance: "送り / 決定",
            kb_language: "言語切替",
            kb_bilingual: "二言語字幕",
            kb_backlog: "バックログ",
            kb_hide_ui: "UI 非表示",
            kb_hint: "操作ヒント",
            kb_auto: "オート",
            kb_skip: "スキップ (長押し)",
            kb_quick_save: "クイックセーブ",
            kb_quick_load: "クイックロード",
            kb_fullscreen: "全画面切替",
        },
        Language::En => &Strings {
            game_title: "Witch on the Holy Night",
            tab_saves: "Load",
            tab_chapters: "Chapters",
            tab_settings: "Settings",
            tab_keybindings: "Keybindings",
            continue_: "Continue",
            new_game: "New Game",
            resume: "Resume",
            save_progress: "Save",
            return_launcher: "Title Screen",
            quit: "Quit",
            back: "← Back",
            browse: "Browse…",
            auto_detect: "Auto-Detect",
            change_dir: "Change",
            game_dir_label: "Steam Game Directory",
            dir_unset: "Not Set",
            dir_invalid: "Invalid",
            dir_unset_hint: "Select your Steam Witch on the Holy Night directory",
            archives: "archives",
            scripts: "scripts",
            language: "Language",
            bilingual: "Subtitles",
            bilingual_off: "Off",
            bgm: "BGM",
            se: "SE",
            voice: "Voice",
            fullscreen: "Fullscreen",
            steam_playtime: "Steam Time",
            empty_slot: "Empty",
            save_here: "Save",
            overwrite: "Overwrite",
            load: "Load",
            delete: "Delete",
            confirm_del: "Confirm?",
            no_chapters: "Configure a valid Steam game folder first",
            reset_defaults: "Reset",
            press_key: "Press…",
            backlog_title: "Backlog",
            backlog_empty: "No dialogue history yet",
            kb_advance: "Advance / Confirm",
            kb_language: "Cycle Language",
            kb_bilingual: "Bilingual Sub",
            kb_backlog: "Backlog",
            kb_hide_ui: "Hide UI",
            kb_hint: "Shortcut Hint",
            kb_auto: "Auto Mode",
            kb_skip: "Skip (Hold)",
            kb_quick_save: "Quick Save",
            kb_quick_load: "Quick Load",
            kb_fullscreen: "Fullscreen",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ChapterEntry;
    use std::collections::HashSet;
    use std::path::PathBuf;

    fn run_once(ctx: &Context, f: impl FnMut(&Context)) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
            ..Default::default()
        };
        let _ = ctx.run(raw, f);
    }

    #[test]
    fn launcher_and_pause_render_cleanly() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let chapters = vec![ChapterEntry {
            script: "1_0.chs",
            zh_hans: "第 1 章",
            zh_hant: "第 1 章",
            ja: "第1章",
            en: "Chapter 1",
        }];
        let unlocked: HashSet<String> = ["1_0.chs".to_owned()].into_iter().collect();
        let slots = vec![None; NUM_SAVE_SLOTS];
        let dir = GameDirStatus::Valid {
            path: PathBuf::from("/games/WITCH ON THE HOLY NIGHT"),
            hfa_count: 52,
            chs_count: 250,
        };
        for lang in Language::all() {
            let cfg = AppConfig {
                language: lang,
                ..AppConfig::default()
            };
            let lm = LauncherModel {
                config: &cfg,
                dir_status: &dir,
                has_auto_save: true,
                auto_save_hint: None,
                slots: &slots,
                chapters: &chapters,
                unlocked_chapters: &unlocked,
                status_message: None,
            };
            for t in [
                LauncherTab::Play,
                LauncherTab::Saves,
                LauncherTab::Chapters,
                LauncherTab::Settings,
            ] {
                let mut tab = t;
                let mut nav = GuiNav::default();
                let mut actions = Vec::new();
                run_once(&ctx, |c| {
                    draw_launcher_ui(c, &lm, &mut tab, &mut nav, &mut actions)
                });
                assert!(actions.is_empty());
            }
            let pm = PauseModel {
                config: &cfg,
                is_demo: false,
                slots: &slots,
                status_message: None,
            };
            for t in [
                PauseTab::Menu,
                PauseTab::Settings,
                PauseTab::Keybindings,
                PauseTab::Save,
                PauseTab::Load,
            ] {
                let mut tab = t;
                let mut nav = GuiNav::default();
                let mut actions = Vec::new();
                let mut clicks = Vec::new();
                run_once(&ctx, |c| {
                    draw_pause_ui(c, &pm, &mut tab, &mut nav, &mut actions, &mut clicks)
                });
                assert!(actions.is_empty() && clicks.is_empty());
            }
        }
    }

    #[test]
    fn launcher_chapters_skip_locked_entries() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let chapters = vec![
            ChapterEntry {
                script: "start_script.chs",
                zh_hans: "序章",
                zh_hant: "序章",
                ja: "プロローグ",
                en: "Prologue",
            },
            ChapterEntry {
                script: "1_0.chs",
                zh_hans: "第 1 章",
                zh_hant: "第 1 章",
                ja: "第1章",
                en: "Chapter 1",
            },
            ChapterEntry {
                script: "2_1.chs",
                zh_hans: "第 2 章",
                zh_hant: "第 2 章",
                ja: "第2章",
                en: "Chapter 2",
            },
        ];
        // Only chapters 0 and 1 are unlocked; chapter 2 is locked (???).
        let unlocked: HashSet<String> = ["start_script.chs".to_owned(), "1_0.chs".to_owned()]
            .into_iter()
            .collect();
        let slots = vec![None; NUM_SAVE_SLOTS];
        let dir = GameDirStatus::Valid {
            path: PathBuf::from("/games/WITCH ON THE HOLY NIGHT"),
            hfa_count: 52,
            chs_count: 250,
        };
        let cfg = AppConfig::default();
        let lm = LauncherModel {
            config: &cfg,
            dir_status: &dir,
            has_auto_save: true,
            auto_save_hint: None,
            slots: &slots,
            chapters: &chapters,
            unlocked_chapters: &unlocked,
            status_message: None,
        };
        let mut tab = LauncherTab::Play;
        let mut nav = GuiNav::default();
        let mut actions = Vec::new();

        nav.pending_keys
            .extend([NavKey::Down, NavKey::Down, NavKey::Down, NavKey::Confirm]);
        run_once(&ctx, |c| {
            draw_launcher_ui(c, &lm, &mut tab, &mut nav, &mut actions)
        });
        assert_eq!(tab, LauncherTab::Chapters);

        // Down twice from 0 -> 1 -> wraps back to 0 (skips locked chapter 2!).
        nav.pending_keys
            .extend([NavKey::Down, NavKey::Down, NavKey::Confirm]);
        run_once(&ctx, |c| {
            draw_launcher_ui(c, &lm, &mut tab, &mut nav, &mut actions)
        });
        assert_eq!(
            actions,
            vec![GuiAction::StartChapter("start_script.chs".into())]
        );
    }

    #[test]
    fn backlog_keyboard_replays_voice_and_jumps() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let cfg = AppConfig::default();
        let entries = vec![
            BacklogRecord {
                script_name: "1_0.chs".into(),
                chapter_label: "第 1 章".into(),
                pc: 10,
                speaker: Some("苍崎青子".into()),
                text: "第一句".into(),
                language: Language::ZhHans,
                secondary_text: Some("最初の一言".into()),
                secondary_language: Some(Language::Ja),
                voice_id: Some("a01_0001.hw".into()),
                snapshot: Some("SNAP1".into()),
            },
            BacklogRecord {
                script_name: "1_0.chs".into(),
                chapter_label: "第 1 章".into(),
                pc: 20,
                speaker: None,
                text: "第二句".into(),
                language: Language::ZhHans,
                secondary_text: None,
                secondary_language: None,
                voice_id: None,
                snapshot: Some("SNAP2".into()),
            },
        ];
        let unlocked: HashSet<String> = HashSet::new();
        let bm = BacklogModel {
            config: &cfg,
            entries: &entries,
            chapters: &[],
            unlocked_chapters: &unlocked,
            selected_chapter: None,
        };
        let mut nav = GuiNav {
            backlog_cursor: 1,
            ..GuiNav::default()
        };
        let mut actions = Vec::new();
        let mut clicks = Vec::new();
        // Up -> row 0 (default focus = Jump), Confirm jumps; Right toggles to Voice, Confirm plays voice; Left toggles back to Jump.
        nav.pending_keys.extend([
            NavKey::Up,
            NavKey::Confirm,
            NavKey::Right,
            NavKey::Confirm,
            NavKey::Left,
            NavKey::Confirm,
        ]);
        run_once(&ctx, |c| {
            draw_backlog_ui(c, &bm, &mut nav, &mut actions, &mut clicks)
        });
        assert_eq!(
            actions,
            vec![
                GuiAction::JumpToBacklog(0),
                GuiAction::ReplayBacklogVoice(0),
                GuiAction::JumpToBacklog(0),
            ]
        );
    }

    #[test]
    fn pause_keyboard_navigation_and_keybind_capture() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let slots = vec![None; NUM_SAVE_SLOTS];
        let cfg = AppConfig::default();
        let pm = PauseModel {
            config: &cfg,
            is_demo: false,
            slots: &slots,
            status_message: None,
        };
        let mut tab = PauseTab::Menu;
        let mut nav = GuiNav::default();
        let mut actions = Vec::new();
        let mut clicks = Vec::new();

        nav.pending_keys.extend([
            NavKey::Down,
            NavKey::Down,
            NavKey::Down,
            NavKey::Down,
            NavKey::Confirm,
        ]);
        run_once(&ctx, |c| {
            draw_pause_ui(c, &pm, &mut tab, &mut nav, &mut actions, &mut clicks)
        });
        assert_eq!(tab, PauseTab::Keybindings);

        nav.pending_keys.push(NavKey::Confirm);
        run_once(&ctx, |c| {
            draw_pause_ui(c, &pm, &mut tab, &mut nav, &mut actions, &mut clicks)
        });
        assert_eq!(nav.capturing, Some(BindableAction::Advance));

        nav.capturing = None;
        nav.pending_keys.push(NavKey::Back);
        run_once(&ctx, |c| {
            draw_pause_ui(c, &pm, &mut tab, &mut nav, &mut actions, &mut clicks)
        });
        assert_eq!(tab, PauseTab::Menu);
        assert!(actions.is_empty());

        nav.pending_keys.push(NavKey::Back);
        run_once(&ctx, |c| {
            draw_pause_ui(c, &pm, &mut tab, &mut nav, &mut actions, &mut clicks)
        });
        assert_eq!(actions, vec![GuiAction::ResumeGame]);
    }

    #[test]
    fn font_order_and_timestamp() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01 00:00 UTC");
        let fake = |name: &str, role: FontRole| {
            (name.to_owned(), role, Arc::new(FontData::from_static(&[])))
        };
        let loaded = vec![
            fake("jp", FontRole::Japanese),
            fake("sc", FontRole::SimplifiedChinese),
        ];
        let defs = build_font_definitions(&loaded, Language::ZhHans);
        assert_eq!(defs.families[&FontFamily::Proportional][0], "sc");
    }
}
