//! Minimal cross-platform GUI for `open-mahoyo` (built on `egui 0.31`).
//!
//! Plain, understated dark UI: full-bleed local title artwork with a clean text menu on the
//! left, an optional right-side panel for saves/chapters/settings, and a tight auto-sized
//! `Esc` pause menu in-game.

use crate::state::{
    AppConfig, GameDirStatus, GuiAction, LauncherModel, NUM_SAVE_SLOTS, PauseModel, SaveSlotInfo,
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
const HOVER: Color32 = Color32::from_rgb(38, 41, 50);
const ACTIVE: Color32 = Color32::from_rgb(48, 52, 64);
const BORDER: Color32 = Color32::from_rgb(46, 48, 56);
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

/// Active panel of the Launcher (`Play` = clean title screen with no drawer open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LauncherTab {
    #[default]
    Play,
    Saves,
    Chapters,
    Settings,
}

/// Active view of the in-game `Esc` pause menu (`Menu` = compact 5-item vertical list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PauseTab {
    #[default]
    Menu,
    Settings,
    Save,
    Load,
}

type LoadedFont = (String, FontRole, Arc<FontData>);

pub struct GuiLayer {
    ctx: Context,
    winit_state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    font_lang: Language,
    launcher_tab: LauncherTab,
    pause_tab: PauseTab,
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
    }

    pub fn run_launcher(
        &mut self,
        window: &Window,
        model: &LauncherModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut actions = Vec::new();
        let tab = &mut self.launcher_tab;
        let logo = self.logo_tex.as_ref();
        let output = self.ctx.run(raw, |ctx| {
            actions.clear();
            draw_launcher_with_logo(ctx, model, tab, logo, &mut actions);
        });
        (self.finish(window, output), actions)
    }

    pub fn run_pause(
        &mut self,
        window: &Window,
        model: &PauseModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut actions = Vec::new();
        let tab = &mut self.pause_tab;
        let output = self.ctx.run(raw, |ctx| {
            actions.clear();
            draw_pause_ui(ctx, model, tab, &mut actions);
        });
        (self.finish(window, output), actions)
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
    actions: &mut Vec<GuiAction>,
) {
    draw_launcher_with_logo(ctx, model, tab, None, actions);
}

// =============================================================================================
// Launcher (Title background + plain vertical menu + optional right panel)
// =============================================================================================

fn draw_launcher_with_logo(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    logo_tex: Option<&TextureHandle>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();
    let bg = ctx.layer_painter(egui::LayerId::background());

    // Gentle left dark gradient so plain white text stays readable over any background CG.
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

    let valid = model.dir_status.is_valid();
    let can_continue = model.has_auto_save && valid;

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

            if can_continue {
                let sub = model.auto_save_hint.map(|i| i.chapter_label.as_str());
                if title_item(ui, s.continue_, sub, false, true).clicked() {
                    actions.push(GuiAction::ContinueAutoSave);
                }
            }
            if title_item(ui, s.new_game, None, false, valid).clicked() {
                actions.push(GuiAction::StartNewGame);
            }
            if title_item(ui, s.tab_saves, None, *tab == LauncherTab::Saves, true).clicked() {
                *tab = toggle_tab(*tab, LauncherTab::Saves);
            }
            if title_item(
                ui,
                s.tab_chapters,
                None,
                *tab == LauncherTab::Chapters,
                valid,
            )
            .clicked()
            {
                *tab = toggle_tab(*tab, LauncherTab::Chapters);
            }
            if title_item(
                ui,
                s.tab_settings,
                None,
                *tab == LauncherTab::Settings,
                true,
            )
            .clicked()
            {
                *tab = toggle_tab(*tab, LauncherTab::Settings);
            }
            ui.add_space(6.0);
            if title_item(ui, s.quit, None, false, true).clicked() {
                actions.push(GuiAction::Quit);
            }
        });

    // Full-height docked translucent right sheet (blends smoothly instead of a jarring black sticker).
    let show_panel = *tab != LauncherTab::Play || !valid;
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

        // Gentle full-screen dim so the daylight artwork recedes calmly behind the sheet.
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
                // Single subtle vertical left hairline on the sheet edge.
                let r = ui.max_rect().expand2(vec2(28.0, 32.0));
                ui.painter().line_segment(
                    [
                        pos2(r.left(), screen.top()),
                        pos2(r.left(), screen.bottom()),
                    ],
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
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

                match panel_tab {
                    LauncherTab::Settings | LauncherTab::Play => {
                        dir_section(ui, model.dir_status, s, actions);
                        ui.add_space(18.0);
                        hairline(ui);
                        ui.add_space(16.0);
                        settings_rows(ui, model.config, s, actions);
                    }
                    LauncherTab::Chapters => {
                        let avail_h = ui.available_height().max(200.0);
                        egui::ScrollArea::vertical()
                            .id_salt("launcher_chapters")
                            .min_scrolled_height(avail_h)
                            .max_height(avail_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if model.chapters.is_empty() {
                                    ui.label(RichText::new(s.no_chapters).size(13.0).color(MUTED));
                                } else {
                                    for ch in model.chapters {
                                        if chapter_row(
                                            ui,
                                            ch.label(model.config.language),
                                            ch.script,
                                            valid,
                                        )
                                        .clicked()
                                        {
                                            actions.push(GuiAction::StartChapter(
                                                ch.script.to_owned(),
                                            ));
                                        }
                                    }
                                }
                            });
                    }
                    LauncherTab::Saves => {
                        let avail_h = ui.available_height().max(200.0);
                        egui::ScrollArea::vertical()
                            .id_salt("launcher_saves")
                            .min_scrolled_height(avail_h)
                            .max_height(avail_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                slot_grid(ui, model.slots, SlotMode::Load, valid, s, actions);
                            });
                    }
                }
            });
    }

    // Minimal footer (bottom-left only; bottom-right left clean).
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
    let hot = enabled && (resp.hovered() || active);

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
            TEXT.gamma_multiply(0.88)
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

pub(crate) fn draw_pause_ui(
    ctx: &Context,
    model: &PauseModel<'_>,
    tab: &mut PauseTab,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();

    // Soft translucent scrim keeping the paused scene visible underneath.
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
                    if menu_row(ui, s.resume, true, true).clicked() {
                        actions.push(GuiAction::ResumeGame);
                    }
                    ui.add_space(4.0);
                    if !model.is_demo {
                        if menu_row(ui, s.save_progress, false, true).clicked() {
                            *tab = PauseTab::Save;
                        }
                        if menu_row(ui, s.tab_saves, false, true).clicked() {
                            *tab = PauseTab::Load;
                        }
                    }
                    if menu_row(ui, s.tab_settings, false, true).clicked() {
                        *tab = PauseTab::Settings;
                    }
                    ui.add_space(6.0);
                    hairline(ui);
                    ui.add_space(6.0);
                    if menu_row(ui, s.return_launcher, false, true).clicked() {
                        actions.push(GuiAction::ReturnToLauncher);
                    }
                    if menu_row(ui, s.quit, false, true).clicked() {
                        actions.push(GuiAction::Quit);
                    }
                }
                PauseTab::Settings => {
                    ui.set_width(360.0);
                    subview_header(ui, s.tab_settings, s.back, tab);
                    settings_rows(ui, model.config, s, actions);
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
                                s,
                                actions,
                            );
                        });
                }
            });
        });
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

fn menu_row(ui: &mut Ui, label: &str, primary: bool, enabled: bool) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), sense);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if primary {
            if resp.hovered() {
                Color32::WHITE
            } else {
                PRIMARY_FILL
            }
        } else if resp.hovered() {
            HOVER
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(6), fill);
        }
        let color = if primary {
            PRIMARY_INK
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            TEXT
        };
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

fn slot_grid(
    ui: &mut Ui,
    slots: &[Option<SaveSlotInfo>],
    mode: SlotMode,
    can_load: bool,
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
                slot_card(
                    ui,
                    col_w,
                    slot,
                    info,
                    mode,
                    can_load,
                    &mut pending_del,
                    s,
                    actions,
                );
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
    pending_del: &mut Option<usize>,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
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
        });
}

fn chapter_row(ui: &mut Ui, label: &str, script: &str, enabled: bool) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), sense);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if enabled && resp.hovered() {
            p.rect_filled(rect, CornerRadius::same(6), HOVER);
        }
        p.text(
            rect.left_center() + vec2(10.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            if enabled { TEXT } else { MUTED },
        );
        p.text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            script,
            FontId::monospace(11.5),
            MUTED,
        );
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

fn settings_rows(ui: &mut Ui, config: &AppConfig, s: &Strings, actions: &mut Vec<GuiAction>) {
    const LABEL_W: f32 = 56.0;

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
    ui.add_space(10.0);

    let mut bgm = config.bgm_volume;
    let mut se = config.se_volume;
    let mut voice = config.voice_volume;
    let mut changed = false;
    changed |= volume_row(ui, LABEL_W, s.bgm, &mut bgm);
    changed |= volume_row(ui, LABEL_W, s.se, &mut se);
    changed |= volume_row(ui, LABEL_W, s.voice, &mut voice);
    if changed {
        actions.push(GuiAction::SetVolumes { bgm, se, voice });
    }
    ui.add_space(10.0);

    ui.horizontal(|ui| {
        left_label(ui, LABEL_W, 24.0, s.fullscreen);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut fs = config.fullscreen;
            if ui.checkbox(&mut fs, "").changed() {
                actions.push(GuiAction::SetFullscreen(fs));
            }
        });
    });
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
            let w = (ui.available_width() - 8.0).clamp(80.0, 230.0);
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
    bgm: &'static str,
    se: &'static str,
    voice: &'static str,
    fullscreen: &'static str,
    empty_slot: &'static str,
    save_here: &'static str,
    overwrite: &'static str,
    load: &'static str,
    delete: &'static str,
    confirm_del: &'static str,
    no_chapters: &'static str,
}

const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::ZhHans => &Strings {
            game_title: "魔法使之夜",
            tab_saves: "读取存档",
            tab_chapters: "章节选择",
            tab_settings: "设置",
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
            bgm: "音乐",
            se: "音效",
            voice: "语音",
            fullscreen: "全屏",
            empty_slot: "空",
            save_here: "保存",
            overwrite: "覆盖",
            load: "读取",
            delete: "删除",
            confirm_del: "确认?",
            no_chapters: "请先配置有效的 Steam 游戏目录",
        },
        Language::ZhHant => &Strings {
            game_title: "魔法使之夜",
            tab_saves: "讀取存檔",
            tab_chapters: "章節選擇",
            tab_settings: "設定",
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
            bgm: "音樂",
            se: "音效",
            voice: "語音",
            fullscreen: "全螢幕",
            empty_slot: "空",
            save_here: "保存",
            overwrite: "覆蓋",
            load: "讀取",
            delete: "刪除",
            confirm_del: "確認?",
            no_chapters: "請先配置有效的 Steam 遊戲目錄",
        },
        Language::Ja => &Strings {
            game_title: "魔法使いの夜",
            tab_saves: "ロード",
            tab_chapters: "チャプター",
            tab_settings: "設定",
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
            bgm: "BGM",
            se: "SE",
            voice: "ボイス",
            fullscreen: "全画面",
            empty_slot: "空き",
            save_here: "保存",
            overwrite: "上書き",
            load: "読込",
            delete: "削除",
            confirm_del: "確認?",
            no_chapters: "Steam フォルダを設定してください",
        },
        Language::En => &Strings {
            game_title: "Witch on the Holy Night",
            tab_saves: "Load",
            tab_chapters: "Chapters",
            tab_settings: "Settings",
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
            bgm: "BGM",
            se: "SE",
            voice: "Voice",
            fullscreen: "Fullscreen",
            empty_slot: "Empty",
            save_here: "Save",
            overwrite: "Overwrite",
            load: "Load",
            delete: "Delete",
            confirm_del: "Confirm?",
            no_chapters: "Configure a valid Steam game folder first",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ChapterEntry;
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
                status_message: None,
            };
            for t in [
                LauncherTab::Play,
                LauncherTab::Saves,
                LauncherTab::Chapters,
                LauncherTab::Settings,
            ] {
                let mut tab = t;
                let mut actions = Vec::new();
                run_once(&ctx, |c| draw_launcher_ui(c, &lm, &mut tab, &mut actions));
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
                PauseTab::Save,
                PauseTab::Load,
            ] {
                let mut tab = t;
                let mut actions = Vec::new();
                run_once(&ctx, |c| draw_pause_ui(c, &pm, &mut tab, &mut actions));
                assert!(actions.is_empty());
            }
        }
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
