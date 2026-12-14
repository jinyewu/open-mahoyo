//! Cross-platform GUI for `open-mahoyo` (built on `egui 0.31`).
//!
//! Supports two selectable Launcher styles (`LauncherStyle::Title` cinematic full-bleed VN
//! title screen, and `LauncherStyle::Desktop` minimal native macOS/Linear 2-pane dark app),
//! plus a restrained translucent in-game `Esc` pause/settings/save-load overlay.

use crate::state::{
    AppConfig, GameDirStatus, GuiAction, LauncherModel, LauncherStyle, NUM_SAVE_SLOTS, PauseModel,
    SaveSlotInfo,
};
use egui::epaint::{Mesh, Vertex};
use egui::{
    Align, Align2, Color32, ColorImage, Context, CornerRadius, CursorIcon, FontData,
    FontDefinitions, FontFamily, FontId, Frame, Id, Label, Layout, Margin, Order, Painter, Rect,
    Response, RichText, Sense, Shadow, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
    pos2, vec2,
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

// Title-screen palette (transparent over full-bleed CG + dark glass drawers)
const GOLD: Color32 = Color32::from_rgb(232, 202, 132);
const GOLD_BRIGHT: Color32 = Color32::from_rgb(246, 222, 162);
const GLASS_BG: Color32 = Color32::from_rgba_premultiplied(10, 12, 20, 232);
const GLASS_CARD: Color32 = Color32::from_rgba_premultiplied(18, 21, 34, 210);
const GLASS_LINE: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 24);
const TITLE_TEXT: Color32 = Color32::from_rgb(242, 244, 250);
const TITLE_MUTED: Color32 = Color32::from_rgb(166, 174, 198);

// Desktop palette (neutral macOS / Linear obsidian dark)
const DESK_BG: Color32 = Color32::from_rgb(17, 17, 19);
const DESK_SIDEBAR: Color32 = Color32::from_rgb(22, 22, 25);
const DESK_CARD: Color32 = Color32::from_rgb(24, 24, 28);
const DESK_HOVER: Color32 = Color32::from_rgb(34, 34, 40);
const DESK_SELECTED: Color32 = Color32::from_rgb(38, 38, 46);
const DESK_LINE: Color32 = Color32::from_rgb(40, 40, 48);
const DESK_TEXT: Color32 = Color32::from_rgb(244, 244, 245);
const DESK_SUB: Color32 = Color32::from_rgb(161, 161, 170);
const DESK_DIM: Color32 = Color32::from_rgb(113, 113, 122);
const DESK_INK: Color32 = Color32::from_rgb(17, 17, 19);

const SUCCESS: Color32 = Color32::from_rgb(110, 206, 148);
const WARN: Color32 = Color32::from_rgb(236, 186, 98);
const DANGER: Color32 = Color32::from_rgb(232, 112, 104);

const LANGUAGES: [(Language, &str, &str); 4] = [
    (Language::ZhHans, "简体中文", "简中"),
    (Language::ZhHant, "繁體中文", "繁中"),
    (Language::Ja, "日本語", "日"),
    (Language::En, "English", "EN"),
];

/// Active tab of the Launcher (`Play` doubles as closed-drawer in `Title` style and Overview in `Desktop` style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LauncherTab {
    #[default]
    Play,
    Saves,
    Chapters,
    Settings,
}

/// Active tab of the in-game `Esc` pause overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PauseTab {
    #[default]
    Settings,
    Save,
    Load,
    Controls,
}

type LoadedFont = (String, FontRole, Arc<FontData>);

/// egui context + winit glue + wgpu renderer for Launcher and Pause overlays.
pub struct GuiLayer {
    ctx: Context,
    winit_state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    font_lang: Language,
    launcher_tab: LauncherTab,
    pause_tab: PauseTab,
    loaded_fonts: Vec<LoadedFont>,
    bg_tex: Option<TextureHandle>,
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
        apply_base_theme(&ctx);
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
            bg_tex: None,
            logo_tex: None,
        }
    }

    /// Uploads local artwork textures (optional background preview + localized title logo).
    pub fn set_artwork(&mut self, bg_preview: Option<&RgbaImage>, title_logo: Option<&RgbaImage>) {
        self.bg_tex = bg_preview.map(|img| {
            let color = ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.pixels,
            );
            self.ctx
                .load_texture("launcher_bg_preview", color, TextureOptions::LINEAR)
        });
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
        self.pause_tab = PauseTab::default();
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
        let bg = self.bg_tex.as_ref();
        let logo = self.logo_tex.as_ref();
        let output = self.ctx.run(raw, |ctx| {
            actions.clear();
            draw_launcher_with_art(ctx, model, tab, bg, logo, &mut actions);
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

/// Formats Unix seconds as `YYYY-MM-DD HH:MM UTC`.
pub fn format_utc_timestamp(secs: u64) -> String {
    format!("{} UTC", crate::storage::format_timestamp(secs))
}

/// Headless Launcher entry point (used by unit tests).
#[cfg(test)]
pub(crate) fn draw_launcher_ui(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    actions: &mut Vec<GuiAction>,
) {
    draw_launcher_with_art(ctx, model, tab, None, None, actions);
}

fn draw_launcher_with_art(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    bg_tex: Option<&TextureHandle>,
    logo_tex: Option<&TextureHandle>,
    actions: &mut Vec<GuiAction>,
) {
    match model.config.launcher_style {
        LauncherStyle::Title => draw_title_launcher(ctx, model, tab, logo_tex, actions),
        LauncherStyle::Desktop => draw_desktop_launcher(ctx, model, tab, bg_tex, actions),
    }
}

// =============================================================================================
// DESIGN 1: Cinematic VN Title Screen (`LauncherStyle::Title`)
// =============================================================================================

fn draw_title_launcher(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    logo_tex: Option<&TextureHandle>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();
    let bg_painter = ctx.layer_painter(egui::LayerId::background());

    // Smooth cinematic left vignette so the right ~55% of `title_bg1.cbg` shines unobstructed.
    paint_horizontal_scrim(
        &bg_painter,
        Rect::from_min_max(
            screen.min,
            pos2(
                (screen.left() + screen.width() * 0.62).min(screen.left() + 780.0),
                screen.bottom(),
            ),
        ),
        &[
            (0.0, Color32::from_rgba_unmultiplied(6, 8, 18, 224)),
            (0.38, Color32::from_rgba_unmultiplied(6, 8, 18, 178)),
            (0.68, Color32::from_rgba_unmultiplied(6, 8, 18, 86)),
            (1.0, Color32::from_rgba_unmultiplied(6, 8, 18, 0)),
        ],
    );
    // Gentle bottom strip fade for quiet footer readability.
    paint_vertical_gradient(
        &bg_painter,
        Rect::from_min_max(pos2(screen.left(), screen.bottom() - 108.0), screen.max),
        Color32::from_rgba_unmultiplied(6, 8, 18, 0),
        Color32::from_rgba_unmultiplied(6, 8, 18, 224),
    );

    let valid = model.dir_status.is_valid();
    let can_continue = model.has_auto_save && valid;

    // Left editorial column: Logo + Pure typographic vertical menu (zero boxy containers).
    egui::Area::new(Id::new("title_left_menu"))
        .fixed_pos(pos2(screen.left() + 68.0, screen.top() + 72.0))
        .show(ctx, |ui| {
            ui.set_width(340.0);
            if let Some(tex) = logo_tex {
                let raw = tex.size_vec2();
                let scale = (310.0 / raw.x).min(116.0 / raw.y).min(1.0);
                let size = raw * scale;
                ui.add(egui::Image::new((tex.id(), size)));
                ui.add_space(10.0);
            } else {
                ui.label(
                    RichText::new("OPEN-MAHOYO")
                        .size(11.5)
                        .color(GOLD.gamma_multiply(0.85))
                        .monospace(),
                );
                ui.add_space(4.0);
                draw_shadow_text(
                    ui,
                    s.game_title,
                    FontId::proportional(38.0),
                    TITLE_TEXT,
                    48.0,
                );
                ui.add_space(10.0);
            }

            // Delicate gold hairline rule
            let (rule_rect, _) = ui.allocate_exact_size(vec2(56.0, 2.0), Sense::hover());
            ui.painter()
                .rect_filled(rule_rect, CornerRadius::same(1), GOLD.gamma_multiply(0.75));
            ui.add_space(28.0);

            if can_continue {
                let sub = model.auto_save_hint.map(|info| info.chapter_label.as_str());
                if title_menu_item(ui, s.continue_, sub, false, true).clicked() {
                    actions.push(GuiAction::ContinueAutoSave);
                }
            }
            if title_menu_item(ui, s.new_game, None, false, valid).clicked() {
                actions.push(GuiAction::StartNewGame);
            }
            if title_menu_item(ui, s.tab_saves, None, *tab == LauncherTab::Saves, true).clicked() {
                *tab = if *tab == LauncherTab::Saves {
                    LauncherTab::Play
                } else {
                    LauncherTab::Saves
                };
            }
            if title_menu_item(
                ui,
                s.tab_chapters,
                None,
                *tab == LauncherTab::Chapters,
                valid,
            )
            .clicked()
            {
                *tab = if *tab == LauncherTab::Chapters {
                    LauncherTab::Play
                } else {
                    LauncherTab::Chapters
                };
            }
            if title_menu_item(
                ui,
                s.tab_settings,
                None,
                *tab == LauncherTab::Settings,
                true,
            )
            .clicked()
            {
                *tab = if *tab == LauncherTab::Settings {
                    LauncherTab::Play
                } else {
                    LauncherTab::Settings
                };
            }
            ui.add_space(8.0);
            if title_menu_item(ui, s.quit, None, false, true).clicked() {
                actions.push(GuiAction::Quit);
            }
        });

    // Right frosted drawer: only visible when user clicks Saves / Chapters / Settings,
    // or when Steam game directory is missing/invalid.
    let show_drawer = *tab != LauncherTab::Play || !valid;
    if show_drawer {
        let drawer_tab = if *tab == LauncherTab::Play {
            LauncherTab::Settings
        } else {
            *tab
        };
        let drawer_w = (screen.width() * 0.48).clamp(400.0, 560.0);
        let drawer_h = (screen.height() - 132.0).clamp(320.0, 560.0);
        let x = (screen.right() - drawer_w - 48.0).max(screen.left() + 380.0);
        let y = screen.center().y - drawer_h * 0.5 - 12.0;

        egui::Area::new(Id::new("title_right_drawer"))
            .fixed_pos(pos2(x, y))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(GLASS_BG)
                    .stroke(Stroke::new(1.0_f32, GLASS_LINE))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::same(24))
                    .shadow(Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(130),
                    })
                    .show(ui, |ui| {
                        ui.set_width(drawer_w - 48.0);
                        ui.set_height(drawer_h - 48.0);

                        // Drawer header + close button
                        ui.horizontal(|ui| {
                            let heading = match drawer_tab {
                                LauncherTab::Saves => s.tab_saves,
                                LauncherTab::Chapters => s.tab_chapters,
                                LauncherTab::Settings | LauncherTab::Play => s.tab_settings,
                            };
                            ui.label(RichText::new(heading).size(19.0).color(GOLD).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if valid
                                    && subtle_icon_button(ui, "×", TITLE_MUTED, TITLE_TEXT)
                                        .clicked()
                                {
                                    *tab = LauncherTab::Play;
                                }
                            });
                        });
                        ui.add_space(10.0);
                        hairline(ui, GLASS_LINE);
                        ui.add_space(12.0);

                        let scroll_h = (drawer_h - 116.0).max(160.0);
                        egui::ScrollArea::vertical()
                            .id_salt(("title_drawer_scroll", drawer_tab))
                            .min_scrolled_height(scroll_h)
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| match drawer_tab {
                                LauncherTab::Saves => {
                                    slot_grid(
                                        ui,
                                        model.slots,
                                        SlotMode::Browse,
                                        valid,
                                        true,
                                        s,
                                        actions,
                                    );
                                }
                                LauncherTab::Chapters => {
                                    chapters_list(ui, model, true, s, actions);
                                }
                                LauncherTab::Settings | LauncherTab::Play => {
                                    game_dir_section(ui, model.dir_status, true, s, actions);
                                    ui.add_space(16.0);
                                    settings_controls(ui, model.config, true, true, s, actions);
                                }
                            });
                    });
            });
    }

    // Quiet floating footer over bottom vignette (no heavy solid bar)
    egui::Area::new(Id::new("title_footer"))
        .fixed_pos(pos2(screen.left() + 68.0, screen.bottom() - 40.0))
        .show(ctx, |ui| {
            ui.set_width((screen.width() - 116.0).max(320.0));
            ui.horizontal(|ui| {
                let (dot_color, text) = match model.dir_status {
                    GameDirStatus::Valid {
                        path,
                        hfa_count,
                        chs_count,
                    } => {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Steam 1.1");
                        (SUCCESS, format!("{name}  ·  {hfa_count}/{chs_count}"))
                    }
                    GameDirStatus::Unset => (WARN, s.dir_unset_short.to_owned()),
                    GameDirStatus::Invalid { .. } => (DANGER, s.dir_invalid.to_owned()),
                };
                status_dot(ui, dot_color);
                ui.label(RichText::new(text).size(12.0).color(TITLE_MUTED));
                ui.add_space(6.0);
                if text_link(ui, s.change_dir, GOLD.gamma_multiply(0.85)).clicked() {
                    actions.push(GuiAction::PickGameDir);
                }
                if let Some(msg) = model.status_message {
                    ui.add_space(12.0);
                    ui.label(RichText::new(msg).size(12.0).color(GOLD_BRIGHT));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("v{VERSION}"))
                            .size(11.5)
                            .monospace()
                            .color(TITLE_TEXT.gamma_multiply(0.8)),
                    );
                    ui.label(
                        RichText::new("·")
                            .size(12.0)
                            .color(TITLE_TEXT.gamma_multiply(0.5)),
                    );
                    if text_link(ui, s.demo_short, TITLE_TEXT.gamma_multiply(0.9)).clicked() {
                        actions.push(GuiAction::StartDemo);
                    }
                    ui.label(
                        RichText::new("·")
                            .size(12.0)
                            .color(TITLE_TEXT.gamma_multiply(0.5)),
                    );
                    if text_link(ui, s.switch_to_desktop, TITLE_TEXT.gamma_multiply(0.9)).clicked()
                    {
                        actions.push(GuiAction::SetLauncherStyle(LauncherStyle::Desktop));
                    }
                });
            });
        });
}

/// Pure typographic menu row: transparent by default, warm-gold text + left bar on hover.
fn title_menu_item(
    ui: &mut Ui,
    label: &str,
    sub: Option<&str>,
    active: bool,
    enabled: bool,
) -> Response {
    let h = if sub.is_some() { 54.0 } else { 42.0 };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(280.0, h), sense);
    let hot = enabled && (resp.hovered() || active);

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if hot {
            paint_horizontal_scrim(
                p,
                rect,
                &[
                    (0.0, Color32::from_rgba_unmultiplied(232, 202, 132, 28)),
                    (0.7, Color32::from_rgba_unmultiplied(232, 202, 132, 8)),
                    (1.0, Color32::from_rgba_unmultiplied(232, 202, 132, 0)),
                ],
            );
            let bar =
                Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(2.5, 22.0));
            p.rect_filled(bar, CornerRadius::same(1), GOLD);
        }

        let x = rect.left() + if hot { 18.0 } else { 14.0 };
        let color = if !enabled {
            TITLE_MUTED.gamma_multiply(0.42)
        } else if hot {
            GOLD_BRIGHT
        } else {
            TITLE_TEXT
        };
        let label_y = if sub.is_some() {
            rect.top() + 18.0
        } else {
            rect.center().y
        };
        let font = FontId::proportional(20.0);
        p.text(
            pos2(x + 1.0, label_y + 1.0),
            Align2::LEFT_CENTER,
            label,
            font.clone(),
            Color32::from_black_alpha(150),
        );
        p.text(pos2(x, label_y), Align2::LEFT_CENTER, label, font, color);

        if let Some(sub_text) = sub {
            p.text(
                pos2(x, rect.top() + 39.0),
                Align2::LEFT_CENTER,
                sub_text,
                FontId::proportional(12.0),
                TITLE_MUTED.gamma_multiply(if hot { 0.95 } else { 0.75 }),
            );
        }
    }

    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn draw_shadow_text(ui: &mut Ui, text: &str, font: FontId, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    p.text(
        rect.left_center() + vec2(1.5, 2.0),
        Align2::LEFT_CENTER,
        text,
        font.clone(),
        Color32::from_black_alpha(165),
    );
    p.text(rect.left_center(), Align2::LEFT_CENTER, text, font, color);
}

// =============================================================================================
// DESIGN 2: Minimal Native macOS / Linear Dark App (`LauncherStyle::Desktop`)
// =============================================================================================

fn draw_desktop_launcher(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    bg_tex: Option<&TextureHandle>,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let valid = model.dir_status.is_valid();

    // Left macOS-style sidebar (edge-to-edge)
    egui::SidePanel::left("desktop_sidebar")
        .exact_width(224.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::NONE
                .fill(DESK_SIDEBAR)
                .stroke(Stroke::new(1.0_f32, DESK_LINE))
                .inner_margin(Margin::symmetric(14, 18)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("open-mahoyo")
                        .size(15.5)
                        .color(DESK_TEXT)
                        .strong(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("v{VERSION}"))
                            .size(11.0)
                            .monospace()
                            .color(DESK_DIM),
                    );
                });
            });
            ui.add_space(18.0);

            for (t, label) in [
                (LauncherTab::Play, s.nav_overview),
                (LauncherTab::Saves, s.tab_saves),
                (LauncherTab::Chapters, s.tab_chapters),
                (LauncherTab::Settings, s.tab_settings),
            ] {
                if sidebar_row(ui, label, *tab == t).clicked() {
                    *tab = t;
                }
                ui.add_space(2.0);
            }

            // Pin footer controls to bottom of sidebar
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.horizontal(|ui| {
                    if text_link(ui, s.switch_to_title, DESK_SUB).clicked() {
                        actions.push(GuiAction::SetLauncherStyle(LauncherStyle::Title));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if text_link(ui, s.quit, DANGER.gamma_multiply(0.85)).clicked() {
                            actions.push(GuiAction::Quit);
                        }
                    });
                });
                ui.add_space(10.0);
                hairline(ui, DESK_LINE);
                ui.add_space(10.0);

                // Compact Steam install status chip
                let (dot, label) = match model.dir_status {
                    GameDirStatus::Valid { .. } => (SUCCESS, s.dir_valid),
                    GameDirStatus::Unset => (WARN, s.dir_unset),
                    GameDirStatus::Invalid { .. } => (DANGER, s.dir_invalid),
                };
                let chip = Frame::NONE
                    .fill(DESK_CARD)
                    .stroke(Stroke::new(1.0_f32, DESK_LINE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // Inside bottom_up: add bottom line first so status sits on top.
                        if let Some(path) = model.dir_status.path() {
                            let short =
                                path.file_name().and_then(|n| n.to_str()).unwrap_or("Steam");
                            ui.add(
                                Label::new(RichText::new(short).size(11.5).color(DESK_DIM))
                                    .truncate(),
                            );
                        }
                        ui.horizontal(|ui| {
                            status_dot(ui, dot);
                            ui.label(RichText::new(label).size(12.5).color(DESK_TEXT));
                        });
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if chip.clicked() {
                    actions.push(GuiAction::PickGameDir);
                }
            });
        });

    // Right main content area
    egui::CentralPanel::default()
        .frame(
            Frame::NONE
                .fill(DESK_BG)
                .inner_margin(Margin::symmetric(32, 24)),
        )
        .show(ctx, |ui| {
            let panel_h = ui.available_height().max(360.0);
            let max_w = ui.available_width().min(860.0);
            let pad = ((ui.available_width() - max_w) * 0.5).max(0.0);
            ui.horizontal_top(|ui| {
                ui.add_space(pad);
                ui.vertical(|ui| {
                    ui.set_width(max_w);
                    let mut header_used = 0.0;
                    if let Some(msg) = model.status_message {
                        Frame::NONE
                            .fill(DESK_CARD)
                            .stroke(Stroke::new(1.0_f32, DESK_LINE))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(msg).size(12.5).color(DESK_SUB));
                            });
                        ui.add_space(12.0);
                        header_used = 44.0;
                    }

                    let avail_h = (panel_h - header_used).max(240.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("desktop_content", *tab))
                        .min_scrolled_height(avail_h)
                        .max_height(avail_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| match *tab {
                            LauncherTab::Play => {
                                desktop_overview(ui, model, bg_tex, s, actions);
                            }
                            LauncherTab::Saves => {
                                ui.label(
                                    RichText::new(s.tab_saves)
                                        .size(20.0)
                                        .color(DESK_TEXT)
                                        .strong(),
                                );
                                ui.add_space(14.0);
                                slot_grid(
                                    ui,
                                    model.slots,
                                    SlotMode::Browse,
                                    valid,
                                    false,
                                    s,
                                    actions,
                                );
                            }
                            LauncherTab::Chapters => {
                                ui.label(
                                    RichText::new(s.tab_chapters)
                                        .size(20.0)
                                        .color(DESK_TEXT)
                                        .strong(),
                                );
                                ui.add_space(14.0);
                                chapters_list(ui, model, false, s, actions);
                            }
                            LauncherTab::Settings => {
                                ui.label(
                                    RichText::new(s.tab_settings)
                                        .size(20.0)
                                        .color(DESK_TEXT)
                                        .strong(),
                                );
                                ui.add_space(14.0);
                                game_dir_section(ui, model.dir_status, false, s, actions);
                                ui.add_space(16.0);
                                settings_controls(ui, model.config, false, true, s, actions);
                            }
                        });
                });
            });
        });
}

fn sidebar_row(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if selected {
            DESK_SELECTED
        } else if resp.hovered() {
            DESK_HOVER
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(6), fill);
        }
        let color = if selected || resp.hovered() {
            DESK_TEXT
        } else {
            DESK_SUB
        };
        p.text(
            rect.left_center() + vec2(12.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            color,
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn desktop_overview(
    ui: &mut Ui,
    model: &LauncherModel<'_>,
    bg_tex: Option<&TextureHandle>,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let valid = model.dir_status.is_valid();
    let can_continue = model.has_auto_save && valid;

    // 1. Sleek Hero Banner with real local artwork cover-cropped + compact right-aligned CTAs
    let banner_w = ui.available_width();
    let banner_h = 248.0;
    let (banner_rect, _) = ui.allocate_exact_size(vec2(banner_w, banner_h), Sense::hover());
    {
        let p = ui.painter();
        if let Some(tex) = bg_tex {
            let img_size = tex.size_vec2();
            let uv = cover_uv(img_size, banner_rect.size());
            p.add(
                egui::epaint::RectShape::filled(
                    banner_rect,
                    CornerRadius::same(12),
                    Color32::WHITE,
                )
                .with_texture(tex.id(), uv),
            );
        } else {
            p.rect_filled(
                banner_rect,
                CornerRadius::same(12),
                Color32::from_rgb(26, 28, 36),
            );
        }
        // Smooth dark bottom scrim for crisp typography & buttons
        paint_vertical_gradient(
            p,
            Rect::from_min_max(
                pos2(banner_rect.left(), banner_rect.top() + banner_h * 0.32),
                banner_rect.max,
            ),
            Color32::from_rgba_unmultiplied(14, 14, 18, 0),
            Color32::from_rgba_unmultiplied(14, 14, 18, 232),
        );
        p.rect_stroke(
            banner_rect,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, DESK_LINE),
            StrokeKind::Inside,
        );
        // Title + metadata anchored bottom-left
        p.text(
            pos2(banner_rect.left() + 24.0, banner_rect.bottom() - 48.0),
            Align2::LEFT_CENTER,
            s.game_title,
            FontId::proportional(26.0),
            DESK_TEXT,
        );
        let meta = match model.dir_status {
            GameDirStatus::Valid {
                hfa_count,
                chs_count,
                ..
            } => format!(
                "Witch on the Holy Night  ·  {hfa_count} {} · {chs_count} {}",
                s.archives, s.scripts
            ),
            _ => s.dir_unset_hint.to_owned(),
        };
        p.text(
            pos2(banner_rect.left() + 24.0, banner_rect.bottom() - 22.0),
            Align2::LEFT_CENTER,
            meta,
            FontId::proportional(12.5),
            DESK_SUB,
        );
    }

    // Compact action buttons anchored bottom-right of Hero Banner
    let btn_area = Rect::from_min_max(
        pos2(banner_rect.right() - 320.0, banner_rect.bottom() - 56.0),
        pos2(banner_rect.right() - 20.0, banner_rect.bottom() - 16.0),
    );
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(btn_area), |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if can_continue {
                if compact_button(ui, &format!("▶  {}", s.continue_), true, false, true).clicked()
                {
                    actions.push(GuiAction::ContinueAutoSave);
                }
                ui.add_space(6.0);
                if compact_button(ui, s.new_game, false, false, valid).clicked() {
                    actions.push(GuiAction::StartNewGame);
                }
            } else {
                if compact_button(ui, &format!("▶  {}", s.new_game), true, false, valid).clicked()
                {
                    actions.push(GuiAction::StartNewGame);
                }
            }
        });
    });

    ui.add_space(18.0);

    // 2. Clean 2-column info grid below Hero
    let gap = 16.0;
    let col_w = ((ui.available_width() - gap) * 0.5).max(200.0);
    ui.horizontal_top(|ui| {
        // Left card: Recent progress or quick directory prompt
        Frame::NONE
            .fill(DESK_CARD)
            .stroke(Stroke::new(1.0_f32, DESK_LINE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(col_w - 36.0);
                    ui.set_min_height(178.0);
                    ui.label(
                        RichText::new(s.recent_progress)
                            .size(13.0)
                            .color(DESK_SUB)
                            .strong(),
                    );
                    ui.add_space(10.0);
                    if !valid {
                        ui.label(RichText::new(s.dir_unset_hint).size(13.0).color(DESK_DIM));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if compact_button(ui, s.browse, true, false, true).clicked() {
                                actions.push(GuiAction::PickGameDir);
                            }
                            if compact_button(ui, s.auto_detect, false, false, true).clicked() {
                                actions.push(GuiAction::AutoDetectGameDir);
                            }
                        });
                    } else if let Some(info) = model.auto_save_hint {
                        ui.label(
                            RichText::new(&info.chapter_label)
                                .size(15.0)
                                .color(DESK_TEXT)
                                .strong(),
                        );
                        ui.label(
                            RichText::new(format_utc_timestamp(info.saved_at_secs))
                                .size(11.5)
                                .color(DESK_DIM),
                        );
                        ui.add_space(6.0);
                        if !info.excerpt.is_empty() {
                            ui.label(RichText::new(&info.excerpt).size(13.0).color(DESK_SUB));
                        }
                    } else {
                        for ch in model.chapters.iter().take(3) {
                            if chapter_list_row(
                                ui,
                                ch.label(model.config.language),
                                ch.script,
                                false,
                                true,
                            )
                            .clicked()
                            {
                                actions.push(GuiAction::StartChapter(ch.script.to_owned()));
                            }
                        }
                    }
                    ui.add_space(10.0);
                    if text_link(ui, s.demo, DESK_DIM).clicked() {
                        actions.push(GuiAction::StartDemo);
                    }
                });
            });

        ui.add_space(gap);

        // Right card: Quick language + audio controls
        Frame::NONE
            .fill(DESK_CARD)
            .stroke(Stroke::new(1.0_f32, DESK_LINE))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(col_w - 36.0);
                    ui.set_min_height(178.0);
                    ui.label(
                        RichText::new(s.quick_settings)
                            .size(13.0)
                            .color(DESK_SUB)
                            .strong(),
                    );
                    ui.add_space(10.0);
                    settings_controls(ui, model.config, false, false, s, actions);
                });
            });
    });
}

// =============================================================================================
// IN-GAME ESC PAUSE OVERLAY
// =============================================================================================

pub(crate) fn draw_pause_ui(
    ctx: &Context,
    model: &PauseModel<'_>,
    tab: &mut PauseTab,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let gold_accent = model.config.launcher_style == LauncherStyle::Title;
    let screen = ctx.screen_rect();

    // Translucent dark backdrop absorbing pointer clicks
    egui::Area::new(Id::new("pause_backdrop"))
        .order(Order::Background)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(178));
        });

    let modal_w = (screen.width() - 48.0).clamp(360.0, 620.0);
    let body_h = (screen.height() - 280.0).clamp(220.0, 360.0);
    let accent = if gold_accent { GOLD } else { DESK_TEXT };

    egui::Area::new(Id::new("pause_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::NONE
                .fill(if gold_accent { GLASS_BG } else { DESK_CARD })
                .stroke(Stroke::new(
                    1.0_f32,
                    if gold_accent { GLASS_LINE } else { DESK_LINE },
                ))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(24))
                .shadow(Shadow {
                    offset: [0, 14],
                    blur: 36,
                    spread: 0,
                    color: Color32::from_black_alpha(150),
                })
                .show(ui, |ui| {
                    ui.set_width(modal_w - 48.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(s.paused).size(20.0).color(accent).strong());
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(model.script_name)
                                .size(12.0)
                                .monospace()
                                .color(DESK_DIM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_button(ui, s.resume, true, gold_accent, true).clicked() {
                                actions.push(GuiAction::ResumeGame);
                            }
                        });
                    });
                    ui.add_space(12.0);
                    hairline(ui, if gold_accent { GLASS_LINE } else { DESK_LINE });
                    ui.add_space(12.0);

                    // Compact minimal tab strip
                    ui.horizontal(|ui| {
                        for (t, label) in [
                            (PauseTab::Settings, s.tab_settings),
                            (PauseTab::Save, s.tab_save),
                            (PauseTab::Load, s.tab_load),
                            (PauseTab::Controls, s.tab_controls),
                        ] {
                            if tab_pill(ui, label, *tab == t, gold_accent).clicked() {
                                *tab = t;
                            }
                        }
                    });
                    ui.add_space(14.0);

                    egui::ScrollArea::vertical()
                        .id_salt(("pause_scroll", *tab))
                        .min_scrolled_height(body_h)
                        .max_height(body_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| match *tab {
                            PauseTab::Settings => {
                                settings_controls(ui, model.config, gold_accent, false, s, actions);
                            }
                            PauseTab::Save | PauseTab::Load if model.is_demo => {
                                ui.add_space(32.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(s.demo_no_saves).size(13.5).color(DESK_DIM),
                                    );
                                });
                            }
                            PauseTab::Save => {
                                slot_grid(
                                    ui,
                                    model.slots,
                                    SlotMode::Save,
                                    true,
                                    gold_accent,
                                    s,
                                    actions,
                                );
                            }
                            PauseTab::Load => {
                                slot_grid(
                                    ui,
                                    model.slots,
                                    SlotMode::Load,
                                    true,
                                    gold_accent,
                                    s,
                                    actions,
                                );
                            }
                            PauseTab::Controls => controls_list(ui, s),
                        });

                    ui.add_space(12.0);
                    if let Some(msg) = model.status_message {
                        ui.label(RichText::new(msg).size(12.0).color(DESK_SUB));
                        ui.add_space(6.0);
                    }
                    hairline(ui, if gold_accent { GLASS_LINE } else { DESK_LINE });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if compact_button(ui, s.return_launcher, false, gold_accent, true).clicked()
                        {
                            actions.push(GuiAction::ReturnToLauncher);
                        }
                        if text_link(ui, s.quit, DANGER.gamma_multiply(0.9)).clicked() {
                            actions.push(GuiAction::Quit);
                        }
                    });
                });
        });
}

// =============================================================================================
// Shared compact sections (Saves, Chapters, Settings, Controls, Directory)
// =============================================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotMode {
    Browse,
    Save,
    Load,
}

fn slot_grid(
    ui: &mut Ui,
    slots: &[Option<SaveSlotInfo>],
    mode: SlotMode,
    can_load: bool,
    gold_accent: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let confirm_id = Id::new("slot_delete_confirm");
    let mut pending_del: Option<usize> = ui.data(|d| d.get_temp(confirm_id));
    let gap = 10.0;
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
                    gold_accent,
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
    gold_accent: bool,
    pending_del: &mut Option<usize>,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let bg = if gold_accent { GLASS_CARD } else { DESK_CARD };
    let border = if gold_accent { GLASS_LINE } else { DESK_LINE };
    Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width - 24.0);
                ui.set_min_height(88.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{slot:02}"))
                            .size(11.5)
                            .monospace()
                            .color(if gold_accent { GOLD } else { DESK_SUB }),
                    );
                    if let Some(info) = info {
                        ui.add(
                            Label::new(
                                RichText::new(&info.chapter_label)
                                    .size(13.0)
                                    .color(DESK_TEXT)
                                    .strong(),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(RichText::new(s.empty_slot).size(12.5).color(DESK_DIM));
                    }
                });
                if let Some(info) = info {
                    ui.label(
                        RichText::new(format_utc_timestamp(info.saved_at_secs))
                            .size(11.0)
                            .color(DESK_DIM),
                    );
                    if !info.excerpt.is_empty() {
                        ui.add(
                            Label::new(RichText::new(&info.excerpt).size(12.0).color(DESK_SUB))
                                .truncate(),
                        );
                    }
                } else {
                    ui.add_space(22.0);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    match mode {
                        SlotMode::Save => {
                            let label = if info.is_some() {
                                s.overwrite
                            } else {
                                s.save_here
                            };
                            if compact_button(ui, label, info.is_none(), gold_accent, true)
                                .clicked()
                            {
                                *pending_del = None;
                                actions.push(GuiAction::SaveSlot(slot));
                            }
                        }
                        SlotMode::Browse | SlotMode::Load => {
                            if info.is_some()
                                && compact_button(ui, s.load, true, gold_accent, can_load).clicked()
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
                            if text_link(
                                ui,
                                lbl,
                                DANGER.gamma_multiply(if confirming { 1.0 } else { 0.78 }),
                            )
                            .clicked()
                            {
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

fn chapters_list(
    ui: &mut Ui,
    model: &LauncherModel<'_>,
    gold_accent: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let valid = model.dir_status.is_valid();
    if model.chapters.is_empty() {
        ui.label(RichText::new(s.no_chapters).size(13.0).color(DESK_DIM));
        return;
    }
    for ch in model.chapters {
        if chapter_list_row(
            ui,
            ch.label(model.config.language),
            ch.script,
            gold_accent,
            valid,
        )
        .clicked()
        {
            actions.push(GuiAction::StartChapter(ch.script.to_owned()));
        }
    }
}

fn chapter_list_row(
    ui: &mut Ui,
    label: &str,
    script: &str,
    gold_accent: bool,
    enabled: bool,
) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.0), sense);
    let hot = enabled && resp.hovered();
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if hot {
            p.rect_filled(
                rect,
                CornerRadius::same(6),
                if gold_accent {
                    Color32::from_rgba_unmultiplied(232, 202, 132, 22)
                } else {
                    DESK_HOVER
                },
            );
        }
        p.text(
            rect.left_center() + vec2(10.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            if !enabled {
                DESK_DIM
            } else if hot && gold_accent {
                GOLD_BRIGHT
            } else {
                DESK_TEXT
            },
        );
        p.text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            script,
            FontId::monospace(11.5),
            DESK_DIM,
        );
    }
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn game_dir_section(
    ui: &mut Ui,
    status: &GameDirStatus,
    gold_accent: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    let bg = if gold_accent { GLASS_CARD } else { DESK_CARD };
    let border = if gold_accent { GLASS_LINE } else { DESK_LINE };
    Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(s.game_dir_label)
                    .size(12.5)
                    .color(DESK_SUB)
                    .strong(),
            );
            ui.add_space(6.0);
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
                                .color(DESK_TEXT),
                        )
                        .truncate(),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{hfa_count} {} · {chs_count} {}",
                            s.archives, s.scripts
                        ))
                        .size(11.5)
                        .color(SUCCESS),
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
                                .color(DESK_SUB),
                        )
                        .truncate(),
                    );
                    ui.label(RichText::new(reason).size(12.0).color(DANGER));
                }
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if compact_button(ui, s.browse, !status.is_valid(), gold_accent, true).clicked() {
                    actions.push(GuiAction::PickGameDir);
                }
                if compact_button(ui, s.auto_detect, false, gold_accent, true).clicked() {
                    actions.push(GuiAction::AutoDetectGameDir);
                }
            });
        });
}

fn settings_controls(
    ui: &mut Ui,
    config: &AppConfig,
    gold_accent: bool,
    show_style: bool,
    s: &Strings,
    actions: &mut Vec<GuiAction>,
) {
    // Language selector
    ui.horizontal(|ui| {
        ui.label(RichText::new(s.language).size(13.0).color(DESK_SUB));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for &(lang, _, short) in LANGUAGES.iter().rev() {
                if tab_pill(ui, short, config.language == lang, gold_accent).clicked()
                    && config.language != lang
                {
                    actions.push(GuiAction::SetLanguage(lang));
                }
            }
        });
    });
    ui.add_space(10.0);

    // Volume sliders
    let mut bgm = config.bgm_volume;
    let mut se = config.se_volume;
    let mut voice = config.voice_volume;
    let mut vol_changed = false;
    vol_changed |= volume_row(ui, s.bgm, &mut bgm);
    vol_changed |= volume_row(ui, s.se, &mut se);
    vol_changed |= volume_row(ui, s.voice, &mut voice);
    if vol_changed {
        actions.push(GuiAction::SetVolumes { bgm, se, voice });
    }
    ui.add_space(10.0);

    // Fullscreen toggle
    let mut fs = config.fullscreen;
    if ui
        .checkbox(
            &mut fs,
            RichText::new(s.fullscreen).size(13.0).color(DESK_TEXT),
        )
        .changed()
    {
        actions.push(GuiAction::SetFullscreen(fs));
    }

    // Launcher style switcher
    if show_style {
        ui.add_space(12.0);
        hairline(ui, if gold_accent { GLASS_LINE } else { DESK_LINE });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(s.style_label).size(13.0).color(DESK_SUB));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tab_pill(
                    ui,
                    s.style_desktop,
                    config.launcher_style == LauncherStyle::Desktop,
                    gold_accent,
                )
                .clicked()
                {
                    actions.push(GuiAction::SetLauncherStyle(LauncherStyle::Desktop));
                }
                if tab_pill(
                    ui,
                    s.style_title,
                    config.launcher_style == LauncherStyle::Title,
                    gold_accent,
                )
                .clicked()
                {
                    actions.push(GuiAction::SetLauncherStyle(LauncherStyle::Title));
                }
            });
        });
    }
}

fn volume_row(ui: &mut Ui, label: &str, value: &mut f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(
            vec2(52.0, 22.0),
            Label::new(RichText::new(label).size(13.0).color(DESK_SUB)),
        );
        let pct = (*value * 100.0).round() as i32;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_sized(
                vec2(38.0, 22.0),
                Label::new(
                    RichText::new(format!("{pct}%"))
                        .size(12.0)
                        .monospace()
                        .color(DESK_DIM),
                ),
            );
            let slider_w = (ui.available_width() - 8.0).clamp(80.0, 240.0);
            ui.spacing_mut().slider_width = slider_w;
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

fn controls_list(ui: &mut Ui, s: &Strings) {
    let rows = [
        ("Space / Enter / Click", s.ctrl_advance),
        ("L", s.ctrl_lang),
        ("B / Scroll Up", s.ctrl_backlog),
        ("V / Right Click", s.ctrl_hide_ui),
        ("H", s.ctrl_hint),
        ("A", s.ctrl_auto),
        ("Ctrl (Hold)", s.ctrl_skip),
        ("F5 / F9", s.ctrl_quick),
        ("F / F11", s.ctrl_fullscreen),
        ("Esc", s.ctrl_pause),
    ];
    for (key, desc) in rows {
        ui.horizontal(|ui| {
            ui.add_sized(
                vec2(170.0, 24.0),
                Label::new(RichText::new(key).size(12.5).monospace().color(DESK_SUB)),
            );
            ui.label(RichText::new(desc).size(13.0).color(DESK_TEXT));
        });
    }
}

// =============================================================================================
// Primitives (clean compact buttons, pills, gradients, cover UV)
// =============================================================================================

fn compact_button(
    ui: &mut Ui,
    label: &str,
    primary: bool,
    gold_accent: bool,
    enabled: bool,
) -> Response {
    let (fill, text, border) = if primary {
        if gold_accent {
            (GOLD, DESK_INK, GOLD)
        } else {
            (DESK_TEXT, DESK_INK, DESK_TEXT)
        }
    } else if gold_accent {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            TITLE_TEXT,
            GLASS_LINE,
        )
    } else {
        (DESK_HOVER, DESK_TEXT, Color32::from_rgb(56, 56, 66))
    };
    let btn = egui::Button::new(RichText::new(label).size(13.0).color(text).strong())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(7))
        .min_size(vec2(0.0, 32.0));
    let resp = ui.add_enabled(enabled, btn);
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn tab_pill(ui: &mut Ui, label: &str, active: bool, gold_accent: bool) -> Response {
    let (fill, text, border) = if active {
        if gold_accent {
            (
                Color32::from_rgba_unmultiplied(232, 202, 132, 34),
                GOLD_BRIGHT,
                GOLD.gamma_multiply(0.55),
            )
        } else {
            (DESK_SELECTED, DESK_TEXT, Color32::from_rgb(64, 64, 76))
        }
    } else {
        (Color32::TRANSPARENT, DESK_SUB, Color32::TRANSPARENT)
    };
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(text))
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(6))
        .min_size(vec2(0.0, 26.0));
    ui.add(btn).on_hover_cursor(CursorIcon::PointingHand)
}

fn text_link(ui: &mut Ui, label: &str, color: Color32) -> Response {
    let resp = ui
        .add(Label::new(RichText::new(label).size(12.0).color(color)).sense(Sense::click()))
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        let r = resp.rect;
        ui.painter().line_segment(
            [pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())],
            Stroke::new(1.0_f32, color.gamma_multiply(0.65)),
        );
    }
    resp
}

fn subtle_icon_button(ui: &mut Ui, glyph: &str, idle: Color32, hover: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), Color32::from_white_alpha(16));
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(18.0),
            if resp.hovered() { hover } else { idle },
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

fn hairline(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
}

fn cover_uv(img: Vec2, target: Vec2) -> Rect {
    let img_aspect = (img.x / img.y.max(1.0)).max(0.01);
    let tgt_aspect = (target.x / target.y.max(1.0)).max(0.01);
    if img_aspect > tgt_aspect {
        let frac = tgt_aspect / img_aspect;
        let pad = (1.0 - frac) * 0.5;
        Rect::from_min_max(pos2(pad, 0.0), pos2(1.0 - pad, 1.0))
    } else {
        let frac = img_aspect / tgt_aspect;
        let pad = (1.0 - frac) * 0.5;
        Rect::from_min_max(pos2(0.0, pad), pos2(1.0, 1.0 - pad))
    }
}

fn paint_vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv: pos2(0.0, 0.0),
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv: pos2(0.0, 0.0),
        color: top,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv: pos2(0.0, 0.0),
        color: bottom,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv: pos2(0.0, 0.0),
        color: bottom,
    });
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
// Theme & System CJK Fonts (loaded once per process via FontData::from_static)
// =============================================================================================

fn apply_base_theme(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(12.0, 5.0);
        style.spacing.slider_rail_height = 4.0;
        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = DESK_BG;
        v.window_fill = DESK_CARD;
        v.extreme_bg_color = Color32::from_rgb(12, 12, 15);
        v.slider_trailing_fill = true;
        v.selection.bg_fill = Color32::from_rgb(76, 76, 92);
        v.selection.stroke = Stroke::new(1.0_f32, DESK_TEXT);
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
// Localized UI strings (zh-Hans, zh-Hant, ja, en)
// =============================================================================================

struct Strings {
    game_title: &'static str,
    nav_overview: &'static str,
    tab_saves: &'static str,
    tab_chapters: &'static str,
    tab_settings: &'static str,
    tab_save: &'static str,
    tab_load: &'static str,
    tab_controls: &'static str,
    continue_: &'static str,
    new_game: &'static str,
    demo: &'static str,
    demo_short: &'static str,
    resume: &'static str,
    paused: &'static str,
    return_launcher: &'static str,
    quit: &'static str,
    browse: &'static str,
    auto_detect: &'static str,
    change_dir: &'static str,
    game_dir_label: &'static str,
    dir_valid: &'static str,
    dir_unset: &'static str,
    dir_unset_short: &'static str,
    dir_invalid: &'static str,
    dir_unset_hint: &'static str,
    archives: &'static str,
    scripts: &'static str,
    recent_progress: &'static str,
    quick_settings: &'static str,
    language: &'static str,
    bgm: &'static str,
    se: &'static str,
    voice: &'static str,
    fullscreen: &'static str,
    style_label: &'static str,
    style_title: &'static str,
    style_desktop: &'static str,
    switch_to_desktop: &'static str,
    switch_to_title: &'static str,
    empty_slot: &'static str,
    save_here: &'static str,
    overwrite: &'static str,
    load: &'static str,
    delete: &'static str,
    confirm_del: &'static str,
    no_chapters: &'static str,
    demo_no_saves: &'static str,
    ctrl_advance: &'static str,
    ctrl_lang: &'static str,
    ctrl_backlog: &'static str,
    ctrl_hide_ui: &'static str,
    ctrl_hint: &'static str,
    ctrl_auto: &'static str,
    ctrl_skip: &'static str,
    ctrl_quick: &'static str,
    ctrl_fullscreen: &'static str,
    ctrl_pause: &'static str,
}

const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::ZhHans => &Strings {
            game_title: "魔法使之夜",
            nav_overview: "概览",
            tab_saves: "读取存档",
            tab_chapters: "章节选择",
            tab_settings: "设置",
            tab_save: "保存",
            tab_load: "读取",
            tab_controls: "快捷键",
            continue_: "继续游戏",
            new_game: "新游戏",
            demo: "试玩内置演示",
            demo_short: "演示",
            resume: "继续游玩",
            paused: "已暂停",
            return_launcher: "返回标题",
            quit: "退出",
            browse: "选择目录…",
            auto_detect: "自动检测",
            change_dir: "更改目录",
            game_dir_label: "Steam 游戏目录",
            dir_valid: "已就绪",
            dir_unset: "未设置目录",
            dir_unset_short: "尚未配置 Steam 目录",
            dir_invalid: "目录无效",
            dir_unset_hint: "请选择 Steam 版《魔法使之夜》安装目录",
            archives: "资源包",
            scripts: "脚本",
            recent_progress: "最近进度",
            quick_settings: "快捷设置",
            language: "语言",
            bgm: "音乐",
            se: "音效",
            voice: "语音",
            fullscreen: "全屏显示",
            style_label: "界面风格",
            style_title: "标题屏",
            style_desktop: "桌面侧栏",
            switch_to_desktop: "桌面风",
            switch_to_title: "标题屏风",
            empty_slot: "空槽位",
            save_here: "保存",
            overwrite: "覆盖",
            load: "读取",
            delete: "删除",
            confirm_del: "确认删除?",
            no_chapters: "请先配置有效的 Steam 游戏目录",
            demo_no_saves: "演示模式下不可使用槽位存档",
            ctrl_advance: "推进对话 / 跳过影片",
            ctrl_lang: "实时切换四语",
            ctrl_backlog: "打开对话历史",
            ctrl_hide_ui: "隐藏界面（纯 CG）",
            ctrl_hint: "开关快捷键提示",
            ctrl_auto: "自动播放",
            ctrl_skip: "按住快进",
            ctrl_quick: "快速存档 / 读档",
            ctrl_fullscreen: "切换全屏",
            ctrl_pause: "暂停菜单",
        },
        Language::ZhHant => &Strings {
            game_title: "魔法使之夜",
            nav_overview: "概覽",
            tab_saves: "讀取存檔",
            tab_chapters: "章節選擇",
            tab_settings: "設定",
            tab_save: "保存",
            tab_load: "讀取",
            tab_controls: "快捷鍵",
            continue_: "繼續遊戲",
            new_game: "新遊戲",
            demo: "試玩內建演示",
            demo_short: "演示",
            resume: "繼續遊玩",
            paused: "已暫停",
            return_launcher: "返回標題",
            quit: "結束",
            browse: "選擇目錄…",
            auto_detect: "自動偵測",
            change_dir: "變更目錄",
            game_dir_label: "Steam 遊戲目錄",
            dir_valid: "已就緒",
            dir_unset: "未設定目錄",
            dir_unset_short: "尚未配置 Steam 目錄",
            dir_invalid: "目錄無效",
            dir_unset_hint: "請選擇 Steam 版《魔法使之夜》安裝目錄",
            archives: "資源包",
            scripts: "腳本",
            recent_progress: "最近進度",
            quick_settings: "快捷設定",
            language: "語言",
            bgm: "音樂",
            se: "音效",
            voice: "語音",
            fullscreen: "全螢幕",
            style_label: "介面風格",
            style_title: "標題畫面",
            style_desktop: "桌面側欄",
            switch_to_desktop: "桌面風",
            switch_to_title: "標題畫面風",
            empty_slot: "空槽位",
            save_here: "保存",
            overwrite: "覆蓋",
            load: "讀取",
            delete: "刪除",
            confirm_del: "確認刪除?",
            no_chapters: "請先配置有效的 Steam 遊戲目錄",
            demo_no_saves: "演示模式下不可使用槽位存檔",
            ctrl_advance: "推進對話 / 跳過影片",
            ctrl_lang: "即時切換四語",
            ctrl_backlog: "開啟對話履歷",
            ctrl_hide_ui: "隱藏介面",
            ctrl_hint: "切換提示列",
            ctrl_auto: "自動播放",
            ctrl_skip: "按住快進",
            ctrl_quick: "快速存檔 / 讀檔",
            ctrl_fullscreen: "切換全螢幕",
            ctrl_pause: "暫停選單",
        },
        Language::Ja => &Strings {
            game_title: "魔法使いの夜",
            nav_overview: "ホーム",
            tab_saves: "ロード",
            tab_chapters: "チャプター",
            tab_settings: "設定",
            tab_save: "セーブ",
            tab_load: "ロード",
            tab_controls: "操作一覧",
            continue_: "つづきから",
            new_game: "はじめから",
            demo: "デモを起動",
            demo_short: "デモ",
            resume: "再開",
            paused: "一時停止",
            return_launcher: "タイトルへ",
            quit: "終了",
            browse: "フォルダ選択…",
            auto_detect: "自動検出",
            change_dir: "変更",
            game_dir_label: "Steam インストール先",
            dir_valid: "準備完了",
            dir_unset: "未設定",
            dir_unset_short: "ゲームフォルダ未設定",
            dir_invalid: "無効なフォルダ",
            dir_unset_hint: "Steam 版『魔法使いの夜』のフォルダを選択してください",
            archives: "アーカイブ",
            scripts: "スクリプト",
            recent_progress: "最近の進行",
            quick_settings: "クイック設定",
            language: "言語",
            bgm: "BGM",
            se: "SE",
            voice: "ボイス",
            fullscreen: "フルスクリーン",
            style_label: "UI スタイル",
            style_title: "タイトル画面",
            style_desktop: "デスクトップ",
            switch_to_desktop: "デスクトップ風",
            switch_to_title: "タイトル風",
            empty_slot: "空きスロット",
            save_here: "保存",
            overwrite: "上書き",
            load: "読込",
            delete: "削除",
            confirm_del: "本当に削除?",
            no_chapters: "Steam フォルダを設定してください",
            demo_no_saves: "デモではスロット保存できません",
            ctrl_advance: "読み進める / ムービースキップ",
            ctrl_lang: "言語切替",
            ctrl_backlog: "バックログ",
            ctrl_hide_ui: "UI 非表示",
            ctrl_hint: "ヒント表示切替",
            ctrl_auto: "オート再生",
            ctrl_skip: "スキップ（長押し）",
            ctrl_quick: "クイックセーブ / ロード",
            ctrl_fullscreen: "フルスクリーン切替",
            ctrl_pause: "メニュー",
        },
        Language::En => &Strings {
            game_title: "Witch on the Holy Night",
            nav_overview: "Overview",
            tab_saves: "Load",
            tab_chapters: "Chapters",
            tab_settings: "Settings",
            tab_save: "Save",
            tab_load: "Load",
            tab_controls: "Controls",
            continue_: "Continue",
            new_game: "New Game",
            demo: "Try Built-in Demo",
            demo_short: "Demo",
            resume: "Resume",
            paused: "Paused",
            return_launcher: "Title Screen",
            quit: "Quit",
            browse: "Browse…",
            auto_detect: "Auto-Detect",
            change_dir: "Change",
            game_dir_label: "Steam Game Directory",
            dir_valid: "Ready",
            dir_unset: "Not Set",
            dir_unset_short: "Game folder not configured",
            dir_invalid: "Invalid",
            dir_unset_hint: "Select your Steam Witch on the Holy Night directory",
            archives: "archives",
            scripts: "scripts",
            recent_progress: "Recent Progress",
            quick_settings: "Quick Settings",
            language: "Language",
            bgm: "BGM",
            se: "SE",
            voice: "Voice",
            fullscreen: "Fullscreen",
            style_label: "Launcher Style",
            style_title: "Title Screen",
            style_desktop: "Desktop",
            switch_to_desktop: "Desktop UI",
            switch_to_title: "Title UI",
            empty_slot: "Empty Slot",
            save_here: "Save",
            overwrite: "Overwrite",
            load: "Load",
            delete: "Delete",
            confirm_del: "Confirm?",
            no_chapters: "Configure a valid Steam game folder first",
            demo_no_saves: "Save slots are disabled in demo mode",
            ctrl_advance: "Advance / skip movie",
            ctrl_lang: "Cycle language",
            ctrl_backlog: "Open backlog",
            ctrl_hide_ui: "Hide UI (CG mode)",
            ctrl_hint: "Toggle shortcut bar",
            ctrl_auto: "Auto-advance",
            ctrl_skip: "Fast-forward (hold)",
            ctrl_quick: "Quick save / load",
            ctrl_fullscreen: "Toggle fullscreen",
            ctrl_pause: "Pause menu",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ChapterEntry;
    use std::path::PathBuf;

    fn sample_chapters() -> Vec<ChapterEntry> {
        vec![ChapterEntry {
            script: "1_0.chs",
            zh_hans: "第 1 章",
            zh_hant: "第 1 章",
            ja: "第1章",
            en: "Chapter 1",
        }]
    }

    fn run_once(ctx: &Context, f: impl FnMut(&Context)) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
            ..Default::default()
        };
        let _ = ctx.run(raw, f);
    }

    #[test]
    fn launcher_renders_both_styles_and_all_tabs_cleanly() {
        let ctx = Context::default();
        apply_base_theme(&ctx);
        let chapters = sample_chapters();
        let slots = vec![None; NUM_SAVE_SLOTS];
        let dir = GameDirStatus::Valid {
            path: PathBuf::from("/games/WITCH ON THE HOLY NIGHT"),
            hfa_count: 52,
            chs_count: 250,
        };
        for style in [LauncherStyle::Title, LauncherStyle::Desktop] {
            for lang in Language::all() {
                let cfg = AppConfig {
                    language: lang,
                    launcher_style: style,
                    ..AppConfig::default()
                };
                let model = LauncherModel {
                    config: &cfg,
                    dir_status: &dir,
                    has_auto_save: true,
                    auto_save_hint: None,
                    slots: &slots,
                    chapters: &chapters,
                    status_message: None,
                };
                for tab_init in [
                    LauncherTab::Play,
                    LauncherTab::Saves,
                    LauncherTab::Chapters,
                    LauncherTab::Settings,
                ] {
                    let mut tab = tab_init;
                    let mut actions = Vec::new();
                    run_once(&ctx, |ctx| {
                        draw_launcher_ui(ctx, &model, &mut tab, &mut actions);
                    });
                    assert!(
                        actions.is_empty(),
                        "spurious actions for {style:?}/{lang:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn pause_overlay_renders_both_styles_cleanly() {
        let ctx = Context::default();
        apply_base_theme(&ctx);
        let slots = vec![None; NUM_SAVE_SLOTS];
        for style in [LauncherStyle::Title, LauncherStyle::Desktop] {
            let cfg = AppConfig {
                launcher_style: style,
                ..AppConfig::default()
            };
            let model = PauseModel {
                config: &cfg,
                script_name: "1_2.chs",
                is_demo: false,
                slots: &slots,
                status_message: None,
            };
            for tab_init in [
                PauseTab::Settings,
                PauseTab::Save,
                PauseTab::Load,
                PauseTab::Controls,
            ] {
                let mut tab = tab_init;
                let mut actions = Vec::new();
                run_once(&ctx, |ctx| {
                    draw_pause_ui(ctx, &model, &mut tab, &mut actions);
                });
                assert!(actions.is_empty());
            }
        }
    }

    #[test]
    fn font_order_and_timestamps_work() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01 00:00 UTC");
        let fake = |name: &str, role: FontRole| {
            (name.to_owned(), role, Arc::new(FontData::from_static(&[])))
        };
        let loaded = vec![
            fake("jp", FontRole::Japanese),
            fake("sc", FontRole::SimplifiedChinese),
            fake("en", FontRole::Latin),
        ];
        let defs = build_font_definitions(&loaded, Language::ZhHans);
        let prop = &defs.families[&FontFamily::Proportional];
        assert_eq!(prop[0], "sc");
        assert_eq!(prop[1], "jp");
    }
}
