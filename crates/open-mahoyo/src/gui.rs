//! Cross-platform minimal GUI (Launcher + in-game `Esc` pause overlay) built on egui 0.31.
//!
//! `gui.rs` is purely presentational: it reads the frozen [`LauncherModel`] / [`PauseModel`]
//! views from `state.rs` and returns [`GuiAction`]s for `app.rs` to execute. It never touches
//! disk except for loading system fonts once per process.
//!
//! Visual language mirrors the in-game dialogue box (`mahoyo_text::dialogue`): deep navy
//! surfaces, warm-gold accents, silver secondary text.

use crate::state::{
    AppConfig, GameDirStatus, GuiAction, LauncherModel, NUM_SAVE_SLOTS, PauseModel, SaveSlotInfo,
};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, Context, CornerRadius, CursorIcon, FontData, FontDefinitions,
    FontFamily, FontId, Frame, Id, Label, Layout, Margin, Order, Painter, Rect, Response, RichText,
    Sense, Shadow, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};
use mahoyo_core::Language;
use mahoyo_text::fonts::{FontRole, SYSTEM_FONT_CANDIDATES};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tracing::{info, warn};
use winit::event::WindowEvent;
use winit::window::Window;

// ---------------------------------------------------------------------------------------------
// Palette (harmonized with `mahoyo_text::dialogue` NAVY_* / GOLD / SILVER / TEXT / NAME).
// ---------------------------------------------------------------------------------------------

const NAVY_DEEP: Color32 = Color32::from_rgb(5, 9, 27);
const NAVY_TOP: Color32 = Color32::from_rgb(16, 26, 60);
const CARD_FILL: Color32 = Color32::from_rgb(11, 18, 43);
const PANEL: Color32 = Color32::from_rgb(18, 28, 62);
const PANEL_EMPTY: Color32 = Color32::from_rgb(13, 21, 49);
const PANEL_RAISED: Color32 = Color32::from_rgb(26, 38, 80);
const PANEL_HOVER: Color32 = Color32::from_rgb(30, 44, 92);
const LINE: Color32 = Color32::from_rgb(40, 52, 92);
const GOLD: Color32 = Color32::from_rgb(224, 194, 122);
const GOLD_BRIGHT: Color32 = Color32::from_rgb(240, 214, 150);
const GOLD_DEEP: Color32 = Color32::from_rgb(176, 146, 84);
const SILVER: Color32 = Color32::from_rgb(188, 198, 226);
const TEXT: Color32 = Color32::from_rgb(240, 242, 251);
const NAME: Color32 = Color32::from_rgb(242, 220, 166);
const DIM: Color32 = Color32::from_rgb(128, 134, 156);
/// Dark text drawn on gold fills.
const INK: Color32 = Color32::from_rgb(22, 20, 34);
const SUCCESS: Color32 = Color32::from_rgb(126, 206, 156);
const DANGER: Color32 = Color32::from_rgb(232, 116, 108);

const LAUNCHER_MAX_W: f32 = 780.0;
const PAUSE_MAX_W: f32 = 660.0;
const CARD_PAD: i8 = 28;
const STATUS_BAR_H: f32 = 40.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");

const LANGUAGE_OPTIONS: [(Language, &str); 4] = [
    (Language::ZhHans, "简体中文"),
    (Language::ZhHant, "繁體中文"),
    (Language::Ja, "日本語"),
    (Language::En, "English"),
];

// ---------------------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------------------

/// Tabs of the Launcher card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LauncherTab {
    #[default]
    Play,
    Saves,
    Chapters,
    Settings,
}

/// Tabs of the in-game pause modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PauseTab {
    #[default]
    Settings,
    Save,
    Load,
    Controls,
}

/// A system font loaded once per process: `(egui font name, role, data)`.
type LoadedFont = (String, FontRole, Arc<FontData>);

/// egui context + winit glue + wgpu renderer for the Launcher and pause overlay.
pub struct GuiLayer {
    ctx: Context,
    winit_state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    font_lang: Language,
    launcher_tab: LauncherTab,
    pause_tab: PauseTab,
    loaded_fonts: Vec<LoadedFont>,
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
        }
    }

    /// Reorders the CJK fallback chain for `language` (cached font bytes, no disk access).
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

    /// Call when the pause overlay opens so it always starts on the Settings tab.
    pub fn reset_pause_tab(&mut self) {
        self.pause_tab = PauseTab::default();
    }

    /// Runs one Launcher frame. Platform output (cursor, clipboard, IME) is already applied.
    pub fn run_launcher(
        &mut self,
        window: &Window,
        model: &LauncherModel<'_>,
    ) -> (egui::FullOutput, Vec<GuiAction>) {
        self.set_language(model.config.language);
        let raw = self.winit_state.take_egui_input(window);
        let mut actions = Vec::new();
        let tab = &mut self.launcher_tab;
        let output = self.ctx.run(raw, |ctx| {
            // egui may run several passes per frame; only the final pass's actions count.
            actions.clear();
            draw_launcher_ui(ctx, model, tab, &mut actions);
        });
        (self.finish(window, output), actions)
    }

    /// Runs one pause-overlay frame (drawn over the frozen VN frame).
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

    /// Paints `output` on top of `view` (`LoadOp::Load`, so the VN frame stays underneath).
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
        debug_assert!(
            callback_cmds.is_empty(),
            "gui.rs registers no egui paint callbacks"
        );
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

/// Formats Unix seconds as `YYYY-MM-DD HH:MM UTC` (no timezone database needed).
pub fn format_utc_timestamp(secs: u64) -> String {
    format!("{} UTC", crate::storage::format_timestamp(secs))
}

// ---------------------------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------------------------

/// Loads the first parseable system face per [`FontRole`] from [`SYSTEM_FONT_CANDIDATES`].
///
/// Font bytes are read once per process and handed to egui as `'static` slices: epaint 0.31
/// *clones* `Cow::Owned` font bytes on every atlas rebuild (language switch, DPI change),
/// which would copy tens of MB of CJK collections each time. Shared collections (e.g. the
/// same `.ttc` used for SC and TC at different indices) are read only once.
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

/// Cheap structural check mirroring what `ttf-parser` requires (epaint panics on bad fonts).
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
        // TrueType 1.0, 'OTTO' (CFF), 'true' (legacy Apple).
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

/// egui font families for `lang`: system faces in [`FontRole::priority`] order, then egui's
/// built-in fonts as the final fallback (Proportional); Monospace keeps Hack first.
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

// ---------------------------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------------------------

fn apply_theme(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    // Keep egui's points == the renderer's pixels_per_point (no Cmd/Ctrl +/- zoom).
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut_of(egui::Theme::Dark, configure_style);
}

fn configure_style(style: &mut egui::Style) {
    use egui::TextStyle;
    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(24.0)),
        (TextStyle::Body, FontId::proportional(15.0)),
        (TextStyle::Button, FontId::proportional(15.0)),
        (TextStyle::Small, FontId::proportional(12.5)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    style.interaction.selectable_labels = false;

    let sp = &mut style.spacing;
    sp.item_spacing = vec2(10.0, 8.0);
    sp.button_padding = vec2(14.0, 6.0);
    sp.interact_size.y = 28.0;
    sp.slider_width = 260.0;
    sp.slider_rail_height = 6.0;

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.override_text_color = None;
    v.panel_fill = NAVY_DEEP;
    v.window_fill = CARD_FILL;
    v.window_stroke = Stroke::new(1.0_f32, GOLD.gamma_multiply(0.42));
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = NAVY_DEEP;
    v.faint_bg_color = Color32::from_rgb(16, 25, 56);
    v.code_bg_color = PANEL_RAISED;
    v.hyperlink_color = GOLD;
    v.warn_fg_color = GOLD;
    v.error_fg_color = DANGER;
    v.selection.bg_fill = GOLD_DEEP;
    v.selection.stroke = Stroke::new(1.0_f32, GOLD);
    v.slider_trailing_fill = true;
    v.interact_cursor = Some(CursorIcon::PointingHand);
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };

    let w = &mut v.widgets;
    let radius = CornerRadius::same(8);
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, SILVER);
    w.inactive.bg_fill = Color32::from_rgb(34, 46, 90);
    w.inactive.weak_bg_fill = PANEL_RAISED;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, LINE);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.hovered.bg_fill = Color32::from_rgb(48, 62, 112);
    w.hovered.weak_bg_fill = PANEL_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, GOLD.gamma_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.hovered.expansion = 1.0;
    w.active.bg_fill = GOLD_DEEP;
    w.active.weak_bg_fill = Color32::from_rgb(40, 54, 104);
    w.active.bg_stroke = Stroke::new(1.0_f32, GOLD);
    w.active.fg_stroke = Stroke::new(2.0_f32, GOLD_BRIGHT);
    w.active.expansion = 1.0;
    w.open = w.active;
    for wv in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        wv.corner_radius = radius;
    }
}

// ---------------------------------------------------------------------------------------------
// Localized strings
// ---------------------------------------------------------------------------------------------

struct Strings {
    subtitle: &'static str,
    dir_valid: &'static str,
    dir_unset: &'static str,
    dir_invalid: &'static str,
    dir_unset_hint: &'static str,
    browse: &'static str,
    auto_detect: &'static str,
    archives: &'static str,
    scripts: &'static str,
    tab_play: &'static str,
    tab_saves: &'static str,
    tab_chapters: &'static str,
    tab_settings: &'static str,
    tab_save: &'static str,
    tab_load: &'static str,
    tab_controls: &'static str,
    continue_: &'static str,
    new_game: &'static str,
    demo: &'static str,
    need_dir: &'static str,
    language: &'static str,
    audio: &'static str,
    display: &'static str,
    bgm: &'static str,
    se: &'static str,
    voice: &'static str,
    fullscreen: &'static str,
    empty: &'static str,
    load: &'static str,
    save: &'static str,
    overwrite: &'static str,
    delete: &'static str,
    confirm_delete: &'static str,
    paused: &'static str,
    resume: &'static str,
    return_launcher: &'static str,
    quit: &'static str,
    demo_no_saves: &'static str,
    no_chapters: &'static str,
    key_header: &'static str,
    action_header: &'static str,
    controls: &'static [[&'static str; 2]],
}

static ZH_HANS: Strings = Strings {
    subtitle: "魔法使之夜",
    dir_valid: "已就绪",
    dir_unset: "未设置",
    dir_invalid: "无效",
    dir_unset_hint: "请选择 Steam 1.1 版游戏安装目录",
    browse: "浏览…",
    auto_detect: "自动检测",
    archives: "资源包",
    scripts: "脚本",
    tab_play: "开始",
    tab_saves: "存档",
    tab_chapters: "章节",
    tab_settings: "设置",
    tab_save: "保存",
    tab_load: "读取",
    tab_controls: "操作",
    continue_: "继续游戏",
    new_game: "新游戏",
    demo: "试玩内置演示",
    need_dir: "请先设置有效的游戏目录",
    language: "语言",
    audio: "音量",
    display: "显示",
    bgm: "背景音乐",
    se: "音效",
    voice: "语音",
    fullscreen: "全屏",
    empty: "空",
    load: "读取",
    save: "保存",
    overwrite: "覆盖",
    delete: "删除",
    confirm_delete: "确认删除？",
    paused: "已暂停",
    resume: "继续",
    return_launcher: "返回启动器",
    quit: "退出",
    demo_no_saves: "内置演示不支持存档与读档。",
    no_chapters: "暂无可用章节",
    key_header: "按键",
    action_header: "功能",
    controls: &[
        ["左键 / 空格 / 回车", "推进文本 / 确认"],
        ["按住 Ctrl", "快进"],
        ["A", "自动播放"],
        ["B", "回想记录"],
        ["↑ ↓ / PgUp PgDn", "滚动回想记录"],
        ["V", "隐藏文本框"],
        ["H", "显示 / 隐藏提示"],
        ["L", "切换语言"],
        ["F / F11", "全屏"],
        ["F5 / F9", "快速存档 / 快速读档"],
        ["1 – 9", "选择选项"],
        ["Esc", "暂停菜单"],
    ],
};

static ZH_HANT: Strings = Strings {
    subtitle: "魔法使之夜",
    dir_valid: "已就緒",
    dir_unset: "未設定",
    dir_invalid: "無效",
    dir_unset_hint: "請選擇 Steam 1.1 版遊戲安裝目錄",
    browse: "瀏覽…",
    auto_detect: "自動偵測",
    archives: "資源包",
    scripts: "腳本",
    tab_play: "開始",
    tab_saves: "存檔",
    tab_chapters: "章節",
    tab_settings: "設定",
    tab_save: "儲存",
    tab_load: "讀取",
    tab_controls: "操作",
    continue_: "繼續遊戲",
    new_game: "新遊戲",
    demo: "試玩內建示範",
    need_dir: "請先設定有效的遊戲目錄",
    language: "語言",
    audio: "音量",
    display: "顯示",
    bgm: "背景音樂",
    se: "音效",
    voice: "語音",
    fullscreen: "全螢幕",
    empty: "空",
    load: "讀取",
    save: "儲存",
    overwrite: "覆蓋",
    delete: "刪除",
    confirm_delete: "確認刪除？",
    paused: "已暫停",
    resume: "繼續",
    return_launcher: "返回啟動器",
    quit: "離開",
    demo_no_saves: "內建示範不支援存檔與讀檔。",
    no_chapters: "暫無可用章節",
    key_header: "按鍵",
    action_header: "功能",
    controls: &[
        ["左鍵 / 空白鍵 / Enter", "推進文字 / 確認"],
        ["按住 Ctrl", "快轉"],
        ["A", "自動播放"],
        ["B", "回顧紀錄"],
        ["↑ ↓ / PgUp PgDn", "捲動回顧紀錄"],
        ["V", "隱藏文字框"],
        ["H", "顯示 / 隱藏提示"],
        ["L", "切換語言"],
        ["F / F11", "全螢幕"],
        ["F5 / F9", "快速存檔 / 快速讀檔"],
        ["1 – 9", "選擇選項"],
        ["Esc", "暫停選單"],
    ],
};

static JA: Strings = Strings {
    subtitle: "魔法使いの夜",
    dir_valid: "準備完了",
    dir_unset: "未設定",
    dir_invalid: "無効",
    dir_unset_hint: "Steam 1.1 版のインストール先を選択してください",
    browse: "参照…",
    auto_detect: "自動検出",
    archives: "アーカイブ",
    scripts: "スクリプト",
    tab_play: "プレイ",
    tab_saves: "セーブデータ",
    tab_chapters: "チャプター",
    tab_settings: "設定",
    tab_save: "セーブ",
    tab_load: "ロード",
    tab_controls: "操作方法",
    continue_: "つづきから",
    new_game: "はじめから",
    demo: "内蔵デモを試す",
    need_dir: "有効なゲームフォルダを設定してください",
    language: "言語",
    audio: "音量",
    display: "表示",
    bgm: "BGM",
    se: "効果音",
    voice: "ボイス",
    fullscreen: "フルスクリーン",
    empty: "空き",
    load: "ロード",
    save: "セーブ",
    overwrite: "上書き",
    delete: "削除",
    confirm_delete: "本当に削除？",
    paused: "一時停止中",
    resume: "再開",
    return_launcher: "ランチャーに戻る",
    quit: "終了",
    demo_no_saves: "内蔵デモではセーブ・ロードは利用できません。",
    no_chapters: "利用可能なチャプターはありません",
    key_header: "キー",
    action_header: "操作",
    controls: &[
        ["クリック / Space / Enter", "テキスト送り / 決定"],
        ["Ctrl 長押し", "スキップ"],
        ["A", "オートモード"],
        ["B", "バックログ"],
        ["↑ ↓ / PgUp PgDn", "バックログのスクロール"],
        ["V", "テキストウィンドウを隠す"],
        ["H", "ヒント表示の切替"],
        ["L", "言語の切替"],
        ["F / F11", "フルスクリーン"],
        ["F5 / F9", "クイックセーブ / クイックロード"],
        ["1 – 9", "選択肢を選ぶ"],
        ["Esc", "ポーズメニュー"],
    ],
};

static EN: Strings = Strings {
    subtitle: "Witch on the Holy Night",
    dir_valid: "Valid",
    dir_unset: "Not set",
    dir_invalid: "Invalid",
    dir_unset_hint: "Choose your Steam 1.1 install folder",
    browse: "Browse…",
    auto_detect: "Auto-Detect",
    archives: "archives",
    scripts: "scripts",
    tab_play: "Play",
    tab_saves: "Saves",
    tab_chapters: "Chapters",
    tab_settings: "Settings",
    tab_save: "Save",
    tab_load: "Load",
    tab_controls: "Controls",
    continue_: "Continue",
    new_game: "New Game",
    demo: "Try Built-in Demo",
    need_dir: "Set a valid game directory to play",
    language: "Language",
    audio: "Audio",
    display: "Display",
    bgm: "BGM",
    se: "Sound Effects",
    voice: "Voice",
    fullscreen: "Fullscreen",
    empty: "Empty",
    load: "Load",
    save: "Save",
    overwrite: "Overwrite",
    delete: "Delete",
    confirm_delete: "Confirm?",
    paused: "Paused",
    resume: "Resume",
    return_launcher: "Return to Launcher",
    quit: "Quit",
    demo_no_saves: "Saving and loading are unavailable in the built-in demo.",
    no_chapters: "No chapters available",
    key_header: "Key",
    action_header: "Action",
    controls: &[
        ["Click / Space / Enter", "Advance text / confirm"],
        ["Hold Ctrl", "Skip"],
        ["A", "Auto mode"],
        ["B", "Backlog"],
        ["↑ ↓ / PgUp PgDn", "Scroll backlog"],
        ["V", "Hide text box"],
        ["H", "Toggle hint"],
        ["L", "Cycle language"],
        ["F / F11", "Fullscreen"],
        ["F5 / F9", "Quick save / Quick load"],
        ["1 – 9", "Pick a choice"],
        ["Esc", "Pause menu"],
    ],
};

fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::ZhHans => &ZH_HANS,
        Language::ZhHant => &ZH_HANT,
        Language::Ja => &JA,
        Language::En => &EN,
    }
}

// ---------------------------------------------------------------------------------------------
// Launcher
// ---------------------------------------------------------------------------------------------

pub(crate) fn draw_launcher_ui(
    ctx: &Context,
    model: &LauncherModel<'_>,
    tab: &mut LauncherTab,
    actions: &mut Vec<GuiAction>,
) {
    let lang = model.config.language;
    let s = strings(lang);
    let screen = ctx.screen_rect();
    paint_vertical_gradient(
        &ctx.layer_painter(egui::LayerId::background()),
        screen,
        NAVY_TOP,
        NAVY_DEEP,
    );

    egui::TopBottomPanel::bottom("launcher_status")
        .exact_height(STATUS_BAR_H)
        .show_separator_line(false)
        .frame(
            Frame::NONE
                .fill(Color32::from_black_alpha(90))
                .inner_margin(Margin::symmetric(18, 0)),
        )
        .show(ctx, |ui| {
            split_row(
                ui,
                120.0,
                STATUS_BAR_H,
                |ui| match model.status_message {
                    Some(msg) => {
                        ui.add(Label::new(RichText::new(msg).size(13.5).color(SILVER)).truncate());
                    }
                    None => {
                        ui.label(
                            RichText::new(format!("open-mahoyo v{VERSION}"))
                                .size(12.5)
                                .color(DIM),
                        );
                    }
                },
                |ui| {
                    if action_button(ui, s.quit, Kind::Danger, vec2(84.0, 28.0), true).clicked() {
                        actions.push(GuiAction::Quit);
                    }
                },
            );
        });

    let card_w = (screen.width() - 32.0).clamp(320.0, LAUNCHER_MAX_W);
    let inner_w = card_w - card_chrome();
    let body_h = (screen.height() - STATUS_BAR_H - 350.0).clamp(220.0, 380.0);
    egui::Area::new(Id::new("launcher_card"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -STATUS_BAR_H / 2.0))
        .show(ctx, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_width(inner_w);
                launcher_header(ui, s);
                ui.add_space(14.0);
                game_dir_bar(ui, model.dir_status, s, actions);
                ui.add_space(14.0);
                let tabs = [
                    (LauncherTab::Play, s.tab_play),
                    (LauncherTab::Saves, s.tab_saves),
                    (LauncherTab::Chapters, s.tab_chapters),
                    (LauncherTab::Settings, s.tab_settings),
                ];
                if let Some(t) = segmented(ui, *tab, &tabs) {
                    *tab = t;
                }
                ui.add_space(14.0);
                egui::ScrollArea::vertical()
                    .id_salt(("launcher_body", *tab))
                    .min_scrolled_height(body_h)
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match *tab {
                        LauncherTab::Play => play_tab(ui, model, s, actions),
                        LauncherTab::Saves => SlotGrid {
                            slots: model.slots,
                            mode: SlotMode::Browse,
                            can_load: model.dir_status.is_valid(),
                            s,
                        }
                        .show(ui, actions),
                        LauncherTab::Chapters => chapters_tab(ui, model, s, actions),
                        LauncherTab::Settings => settings_body(ui, model.config, s, actions),
                    });
            });
        });
}

fn launcher_header(ui: &mut Ui, s: &Strings) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new("open-mahoyo").size(30.0).color(GOLD).strong());
            ui.label(RichText::new(s.subtitle).size(16.0).color(SILVER).italics());
        });
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            ui.label(
                RichText::new(format!("v{VERSION}"))
                    .monospace()
                    .size(12.0)
                    .color(DIM),
            );
        });
    });
    ui.add_space(12.0);
    gold_divider(ui);
}

fn game_dir_bar(ui: &mut Ui, status: &GameDirStatus, s: &Strings, actions: &mut Vec<GuiAction>) {
    Frame::NONE
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            split_row(
                ui,
                236.0,
                30.0,
                |ui| {
                    let (label, color) = match status {
                        GameDirStatus::Valid { .. } => (s.dir_valid, SUCCESS),
                        GameDirStatus::Unset => (s.dir_unset, DIM),
                        GameDirStatus::Invalid { .. } => (s.dir_invalid, DANGER),
                    };
                    pill(ui, &format!("● {label}"), color, false);
                    match status.path() {
                        Some(path) => {
                            let full = path.display().to_string();
                            ui.add(
                                Label::new(
                                    RichText::new(truncate_middle(&full, 60))
                                        .monospace()
                                        .size(12.5)
                                        .color(SILVER),
                                )
                                .truncate(),
                            )
                            .on_hover_text(full);
                        }
                        None => {
                            ui.add(
                                Label::new(RichText::new(s.dir_unset_hint).size(13.5).color(DIM))
                                    .truncate(),
                            );
                        }
                    }
                },
                |ui| {
                    // Right-to-left: rightmost first.
                    if action_button(ui, s.auto_detect, Kind::Secondary, vec2(0.0, 28.0), true)
                        .clicked()
                    {
                        actions.push(GuiAction::AutoDetectGameDir);
                    }
                    if action_button(ui, s.browse, Kind::Secondary, vec2(0.0, 28.0), true).clicked()
                    {
                        actions.push(GuiAction::PickGameDir);
                    }
                },
            );
            match status {
                GameDirStatus::Invalid { reason, .. } => {
                    ui.add_space(2.0);
                    ui.label(RichText::new(reason).size(12.5).color(DANGER));
                }
                GameDirStatus::Valid {
                    hfa_count,
                    chs_count,
                    ..
                } => {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!(
                            "{hfa_count} {} · {chs_count} {}",
                            s.archives, s.scripts
                        ))
                        .size(12.0)
                        .color(DIM),
                    );
                }
                GameDirStatus::Unset => {}
            }
        });
}

fn play_tab(ui: &mut Ui, model: &LauncherModel<'_>, s: &Strings, actions: &mut Vec<GuiAction>) {
    let valid = model.dir_status.is_valid();
    let can_continue = model.has_auto_save && valid;
    let w = ui.available_width();
    ui.add_space(2.0);
    if can_continue {
        let label = format!("▶  {}", s.continue_);
        if action_button(ui, &label, Kind::Primary, vec2(w, 54.0), true).clicked() {
            actions.push(GuiAction::ContinueAutoSave);
        }
        if let Some(info) = model.auto_save_hint {
            ui.add_space(2.0);
            save_preview(ui, info);
        }
        ui.add_space(10.0);
    }
    let kind = if can_continue {
        Kind::Secondary
    } else {
        Kind::Primary
    };
    if action_button(ui, s.new_game, kind, vec2(w, 46.0), valid)
        .on_disabled_hover_text(s.need_dir)
        .clicked()
    {
        actions.push(GuiAction::StartNewGame);
    }
    if !valid {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(s.need_dir).size(12.5).color(DIM));
        });
    }
    ui.add_space(4.0);
    if action_button(ui, s.demo, Kind::Ghost, vec2(w, 34.0), true).clicked() {
        actions.push(GuiAction::StartDemo);
    }
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(s.language).size(13.5).color(SILVER));
        ui.add_space(6.0);
        if let Some(lang) = segmented(ui, model.config.language, &LANGUAGE_OPTIONS) {
            actions.push(GuiAction::SetLanguage(lang));
        }
    });
}

/// Auto-save preview under the Continue button: chapter, timestamp, speaker + excerpt.
fn save_preview(ui: &mut Ui, info: &SaveSlotInfo) {
    let resp = Frame::NONE
        .fill(PANEL)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin {
            left: 18,
            right: 14,
            top: 10,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            split_row(
                ui,
                170.0,
                20.0,
                |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&info.chapter_label)
                                .size(14.5)
                                .color(NAME)
                                .strong(),
                        )
                        .truncate(),
                    );
                },
                |ui| {
                    ui.label(
                        RichText::new(format_utc_timestamp(info.saved_at_secs))
                            .size(12.0)
                            .color(DIM),
                    );
                },
            );
            excerpt_label(ui, info.speaker.as_deref(), &info.excerpt, 2);
        })
        .response;
    let r = resp.rect;
    ui.painter().rect_filled(
        Rect::from_min_max(
            pos2(r.left() + 6.0, r.top() + 10.0),
            pos2(r.left() + 9.0, r.bottom() - 10.0),
        ),
        CornerRadius::same(2),
        GOLD,
    );
}

fn chapters_tab(ui: &mut Ui, model: &LauncherModel<'_>, s: &Strings, actions: &mut Vec<GuiAction>) {
    let valid = model.dir_status.is_valid();
    let lang = model.config.language;
    if !valid {
        ui.label(RichText::new(s.need_dir).size(13.0).color(DIM));
        ui.add_space(4.0);
    }
    if model.chapters.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(s.no_chapters).color(DIM)));
        return;
    }
    ui.spacing_mut().item_spacing.y = 6.0;
    for (i, ch) in model.chapters.iter().enumerate() {
        if chapter_row(ui, i, ch.label(lang), ch.script, valid, s).clicked() {
            actions.push(GuiAction::StartChapter(ch.script.to_owned()));
        }
    }
}

fn chapter_row(
    ui: &mut Ui,
    index: usize,
    label: &str,
    script: &str,
    enabled: bool,
    s: &Strings,
) -> Response {
    let w = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 46.0), sense);
    let hovered = enabled && resp.hovered();
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let (fill, edge) = if hovered {
            (PANEL_HOVER, GOLD.gamma_multiply(0.6))
        } else {
            (PANEL, LINE)
        };
        let fade = if enabled { 1.0 } else { 0.45 };
        p.rect(
            rect,
            CornerRadius::same(10),
            fill,
            Stroke::new(1.0_f32, edge),
            StrokeKind::Inside,
        );
        p.text(
            rect.left_center() + vec2(16.0, 0.0),
            Align2::LEFT_CENTER,
            format!("{:02}", index + 1),
            FontId::monospace(13.0),
            GOLD.gamma_multiply(fade),
        );
        let tag = p.text(
            rect.right_center() - vec2(16.0, 0.0),
            Align2::RIGHT_CENTER,
            script,
            FontId::monospace(12.0),
            DIM.gamma_multiply(fade),
        );
        let label_left = rect.left() + 54.0;
        let clip = Rect::from_min_max(
            pos2(label_left, rect.top()),
            pos2(tag.left() - 12.0, rect.bottom()),
        )
        .intersect(p.clip_rect());
        p.with_clip_rect(clip).text(
            pos2(label_left, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(15.5),
            (if hovered { GOLD_BRIGHT } else { TEXT }).gamma_multiply(fade),
        );
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp.on_hover_text(s.need_dir)
    }
}

// ---------------------------------------------------------------------------------------------
// Pause overlay
// ---------------------------------------------------------------------------------------------

pub(crate) fn draw_pause_ui(
    ctx: &Context,
    model: &PauseModel<'_>,
    tab: &mut PauseTab,
    actions: &mut Vec<GuiAction>,
) {
    let s = strings(model.config.language);
    let screen = ctx.screen_rect();

    // Click-absorbing translucent backdrop so the paused VN frame never receives input.
    egui::Area::new(Id::new("pause_backdrop"))
        .order(Order::Background)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            paint_vertical_gradient(
                ui.painter(),
                rect,
                Color32::from_rgba_unmultiplied(5, 9, 27, 150),
                Color32::from_rgba_unmultiplied(2, 4, 14, 205),
            );
        });

    let card_w = (screen.width() - 32.0).clamp(300.0, PAUSE_MAX_W);
    let inner_w = card_w - card_chrome();
    let body_h = (screen.height() - 280.0).clamp(220.0, 400.0);
    egui::Area::new(Id::new("pause_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_width(inner_w);
                split_row(
                    ui,
                    150.0,
                    40.0,
                    |ui| {
                        ui.label(RichText::new(s.paused).size(24.0).color(GOLD).strong());
                        ui.add_space(4.0);
                        pill(ui, model.script_name, SILVER, true);
                    },
                    |ui| {
                        let label = format!("▶  {}", s.resume);
                        if action_button(ui, &label, Kind::Primary, vec2(124.0, 34.0), true)
                            .clicked()
                        {
                            actions.push(GuiAction::ResumeGame);
                        }
                    },
                );
                ui.add_space(10.0);
                gold_divider(ui);
                ui.add_space(14.0);
                let tabs = [
                    (PauseTab::Settings, s.tab_settings),
                    (PauseTab::Save, s.tab_save),
                    (PauseTab::Load, s.tab_load),
                    (PauseTab::Controls, s.tab_controls),
                ];
                if let Some(t) = segmented(ui, *tab, &tabs) {
                    *tab = t;
                }
                ui.add_space(14.0);
                egui::ScrollArea::vertical()
                    .id_salt(("pause_body", *tab))
                    .min_scrolled_height(body_h)
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match *tab {
                        PauseTab::Settings => settings_body(ui, model.config, s, actions),
                        PauseTab::Save | PauseTab::Load if model.is_demo => demo_note(ui, s),
                        PauseTab::Save | PauseTab::Load => SlotGrid {
                            slots: model.slots,
                            mode: if *tab == PauseTab::Save {
                                SlotMode::Save
                            } else {
                                SlotMode::Load
                            },
                            can_load: true,
                            s,
                        }
                        .show(ui, actions),
                        PauseTab::Controls => controls_table(ui, s),
                    });
                ui.add_space(12.0);
                if let Some(msg) = model.status_message {
                    ui.add(Label::new(RichText::new(msg).size(13.0).color(SILVER)).truncate());
                    ui.add_space(6.0);
                }
                let mut footer_left = None;
                let mut footer_right = None;
                split_row(
                    ui,
                    140.0,
                    34.0,
                    |ui| {
                        if action_button(
                            ui,
                            s.return_launcher,
                            Kind::Secondary,
                            vec2(0.0, 32.0),
                            true,
                        )
                        .clicked()
                        {
                            footer_left = Some(GuiAction::ReturnToLauncher);
                        }
                        if action_button(ui, s.quit, Kind::Danger, vec2(0.0, 32.0), true).clicked()
                        {
                            footer_left = Some(GuiAction::Quit);
                        }
                    },
                    |ui| {
                        if action_button(ui, s.resume, Kind::Primary, vec2(110.0, 32.0), true)
                            .clicked()
                        {
                            footer_right = Some(GuiAction::ResumeGame);
                        }
                    },
                );
                actions.extend(footer_left);
                actions.extend(footer_right);
            });
        });
}

fn demo_note(ui: &mut Ui, s: &Strings) {
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        Frame::NONE
            .fill(PANEL_EMPTY)
            .stroke(Stroke::new(1.0_f32, LINE))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(20, 14))
            .show(ui, |ui| {
                ui.label(RichText::new(s.demo_no_saves).size(14.0).color(SILVER));
            });
    });
}

fn controls_table(ui: &mut Ui, s: &Strings) {
    egui::Grid::new("controls_grid")
        .num_columns(2)
        .striped(true)
        .spacing([28.0, 10.0])
        .min_col_width(170.0)
        .show(ui, |ui| {
            ui.label(RichText::new(s.key_header).size(12.5).color(GOLD).strong());
            ui.label(
                RichText::new(s.action_header)
                    .size(12.5)
                    .color(GOLD)
                    .strong(),
            );
            ui.end_row();
            for &[key, desc] in s.controls {
                keycap(ui, key);
                ui.label(RichText::new(desc).size(14.0).color(TEXT));
                ui.end_row();
            }
        });
}

fn keycap(ui: &mut Ui, text: &str) {
    Frame::NONE
        .fill(PANEL_RAISED)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(12.5).color(NAME));
        });
}

// ---------------------------------------------------------------------------------------------
// Shared sections
// ---------------------------------------------------------------------------------------------

fn settings_body(ui: &mut Ui, cfg: &AppConfig, s: &Strings, actions: &mut Vec<GuiAction>) {
    section_title(ui, s.language);
    if let Some(lang) = segmented(ui, cfg.language, &LANGUAGE_OPTIONS) {
        actions.push(GuiAction::SetLanguage(lang));
    }

    ui.add_space(18.0);
    section_title(ui, s.audio);
    let mut volumes = [cfg.bgm_volume, cfg.se_volume, cfg.voice_volume];
    let mut changed = false;
    for (label, value) in [s.bgm, s.se, s.voice].into_iter().zip(volumes.iter_mut()) {
        if let Some(v) = volume_row(ui, label, *value) {
            *value = v;
            changed = true;
        }
    }
    if changed {
        let [bgm, se, voice] = volumes;
        actions.push(GuiAction::SetVolumes { bgm, se, voice });
    }

    ui.add_space(18.0);
    section_title(ui, s.display);
    setting_row(ui, s.fullscreen, |ui| {
        let mut fullscreen = cfg.fullscreen;
        if toggle_switch(ui, &mut fullscreen).changed() {
            actions.push(GuiAction::SetFullscreen(fullscreen));
        }
    });
}

/// Slider row in whole percent; returns the new `0.0..=1.0` value only when the user changed it.
fn volume_row(ui: &mut Ui, label: &str, value: f32) -> Option<f32> {
    let mut pct = (value * 100.0).round().clamp(0.0, 100.0);
    let mut out = None;
    setting_row(ui, label, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 72.0).max(80.0);
        let resp = ui.add(
            egui::Slider::new(&mut pct, 0.0..=100.0)
                .suffix("%")
                .fixed_decimals(0)
                .step_by(1.0),
        );
        if resp.changed() {
            out = Some(pct / 100.0);
        }
    });
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotMode {
    /// Launcher "Saves" tab: Load + Delete.
    Browse,
    /// Pause "Save" tab: Save / Overwrite + Delete.
    Save,
    /// Pause "Load" tab: Load + Delete.
    Load,
}

struct SlotGrid<'a> {
    slots: &'a [Option<SaveSlotInfo>],
    mode: SlotMode,
    can_load: bool,
    s: &'static Strings,
}

impl SlotGrid<'_> {
    const GAP: f32 = 12.0;
    const EXCERPT_H: f32 = 38.0;

    fn show(&self, ui: &mut Ui, actions: &mut Vec<GuiAction>) {
        ui.spacing_mut().item_spacing = vec2(Self::GAP, Self::GAP);
        let card_w = ((ui.available_width() - Self::GAP) / 2.0).floor();
        for row in 0..NUM_SAVE_SLOTS.div_ceil(2) {
            ui.horizontal(|ui| {
                for idx in (row * 2..row * 2 + 2).filter(|&i| i < NUM_SAVE_SLOTS) {
                    let info = self.slots.get(idx).and_then(Option::as_ref);
                    self.card(ui, card_w, idx + 1, info, actions);
                }
            });
        }
    }

    /// `slot` is 1-based, matching [`SaveSlotInfo::slot`] and the `GuiAction` slot payloads.
    fn card(
        &self,
        ui: &mut Ui,
        width: f32,
        slot: usize,
        info: Option<&SaveSlotInfo>,
        actions: &mut Vec<GuiAction>,
    ) {
        let s = self.s;
        let (fill, edge) = match info {
            Some(_) => (PANEL, GOLD.gamma_multiply(0.3)),
            None => (PANEL_EMPTY, LINE),
        };
        Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, edge))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(width - 26.0);
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{slot:02}"))
                            .monospace()
                            .size(13.0)
                            .color(GOLD),
                    );
                    match info {
                        Some(info) => ui.add(
                            Label::new(
                                RichText::new(&info.chapter_label)
                                    .size(14.5)
                                    .color(TEXT)
                                    .strong(),
                            )
                            .truncate(),
                        ),
                        None => ui.label(RichText::new(s.empty).size(14.0).color(DIM).italics()),
                    };
                });
                let timestamp = info.map(|i| format_utc_timestamp(i.saved_at_secs));
                ui.label(
                    RichText::new(timestamp.as_deref().unwrap_or(" "))
                        .size(11.5)
                        .color(DIM),
                );
                let used = info.map_or(0.0, |i| {
                    excerpt_label(ui, i.speaker.as_deref(), &i.excerpt, 2)
                });
                ui.add_space((Self::EXCERPT_H - used).max(0.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.set_min_height(28.0);
                    self.card_buttons(ui, slot, info.is_some(), actions);
                });
            });
    }

    /// Laid out right-to-left: Delete is rightmost, the primary action sits to its left.
    fn card_buttons(&self, ui: &mut Ui, slot: usize, filled: bool, actions: &mut Vec<GuiAction>) {
        let s = self.s;
        let small = vec2(0.0, 26.0);
        if filled {
            let pending_id = Id::new("gui_pending_delete");
            let pending = ui.ctx().data(|d| d.get_temp::<usize>(pending_id)) == Some(slot);
            let (label, kind) = if pending {
                (s.confirm_delete, Kind::Danger)
            } else {
                (s.delete, Kind::Ghost)
            };
            if action_button(ui, label, kind, small, true).clicked() {
                if pending {
                    ui.ctx().data_mut(|d| d.remove::<usize>(pending_id));
                    actions.push(GuiAction::DeleteSlot(slot));
                } else {
                    ui.ctx().data_mut(|d| d.insert_temp(pending_id, slot));
                }
            }
        }
        match (self.mode, filled) {
            (SlotMode::Save, true) => {
                if action_button(ui, s.overwrite, Kind::Secondary, vec2(76.0, 26.0), true).clicked()
                {
                    actions.push(GuiAction::SaveSlot(slot));
                }
            }
            (SlotMode::Save, false) => {
                if action_button(ui, s.save, Kind::Primary, vec2(76.0, 26.0), true).clicked() {
                    actions.push(GuiAction::SaveSlot(slot));
                }
            }
            (SlotMode::Browse | SlotMode::Load, true) => {
                if action_button(ui, s.load, Kind::Primary, vec2(76.0, 26.0), self.can_load)
                    .on_disabled_hover_text(s.need_dir)
                    .clicked()
                {
                    actions.push(GuiAction::LoadSlot(slot));
                }
            }
            (SlotMode::Browse | SlotMode::Load, false) => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Widgets & painting helpers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Gold fill, ink text.
    Primary,
    /// Raised navy fill, gold hairline.
    Secondary,
    /// Transparent, silver text.
    Ghost,
    /// Transparent, red text.
    Danger,
}

fn action_button(ui: &mut Ui, label: &str, kind: Kind, size: Vec2, enabled: bool) -> Response {
    ui.scope(|ui| {
        let (idle, hover, press, stroke, text) = match kind {
            Kind::Primary => (GOLD, GOLD_BRIGHT, GOLD_DEEP, Stroke::NONE, INK),
            Kind::Secondary => (
                PANEL_RAISED,
                PANEL_HOVER,
                Color32::from_rgb(40, 54, 104),
                Stroke::new(1.0_f32, GOLD.gamma_multiply(0.5)),
                TEXT,
            ),
            Kind::Ghost => (
                Color32::TRANSPARENT,
                GOLD.gamma_multiply(0.10),
                GOLD.gamma_multiply(0.18),
                Stroke::NONE,
                SILVER,
            ),
            Kind::Danger => (
                Color32::TRANSPARENT,
                DANGER.gamma_multiply(0.14),
                DANGER.gamma_multiply(0.24),
                Stroke::NONE,
                DANGER,
            ),
        };
        let w = &mut ui.visuals_mut().widgets;
        for (wv, fill) in [
            (&mut w.inactive, idle),
            (&mut w.hovered, hover),
            (&mut w.active, press),
            (&mut w.noninteractive, idle),
        ] {
            wv.bg_fill = fill;
            wv.weak_bg_fill = fill;
            wv.bg_stroke = stroke;
            wv.fg_stroke = Stroke::new(1.0_f32, text);
            wv.corner_radius = CornerRadius::same(10);
        }
        let text_size = match size.y {
            h if h >= 48.0 => 18.0,
            h if h >= 34.0 => 15.5,
            _ => 13.5,
        };
        let rich = RichText::new(label).size(text_size);
        let rich = if kind == Kind::Primary {
            rich.strong()
        } else {
            rich
        };
        ui.add_enabled(enabled, egui::Button::new(rich).min_size(size))
    })
    .inner
}

/// Pill-shaped segmented control; returns the newly picked value (never the current one).
fn segmented<T: Copy + PartialEq>(ui: &mut Ui, current: T, options: &[(T, &str)]) -> Option<T> {
    let mut picked = None;
    Frame::NONE
        .fill(NAVY_DEEP)
        .stroke(Stroke::new(1.0_f32, LINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(4))
        .show(ui, |ui| {
            let gap = 4.0;
            let n = options.len().max(1) as f32;
            let seg_w = ((ui.available_width() - gap * (n - 1.0)) / n)
                .floor()
                .max(48.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &(value, label) in options {
                    let selected = value == current;
                    let (rect, resp) = ui.allocate_exact_size(vec2(seg_w, 32.0), Sense::click());
                    resp.widget_info(|| {
                        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, label)
                    });
                    let hovered = resp.hovered();
                    if ui.is_rect_visible(rect) {
                        let (fill, color) = match (selected, hovered) {
                            (true, _) => (GOLD, INK),
                            (false, true) => (GOLD.gamma_multiply(0.12), TEXT),
                            (false, false) => (Color32::TRANSPARENT, SILVER),
                        };
                        ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::proportional(14.5),
                            color,
                        );
                    }
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
                        picked = Some(value);
                    }
                }
            });
        });
    picked
}

/// iOS-style switch with an animated knob.
fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(46.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, value, ""));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool(resp.id, value);
        let radius = rect.height() / 2.0;
        let (fill, edge) = if value {
            (GOLD_DEEP, GOLD)
        } else {
            (NAVY_DEEP, if resp.hovered() { GOLD } else { LINE })
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(12),
            fill,
            Stroke::new(1.0_f32, edge),
            StrokeKind::Inside,
        );
        let x = egui::emath::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        ui.painter().circle_filled(
            pos2(x, rect.center().y),
            radius - 4.0,
            if value { TEXT } else { SILVER },
        );
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn setting_row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    const LABEL_W: f32 = 140.0;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(LABEL_W, 30.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(LABEL_W);
                ui.add(Label::new(RichText::new(label).size(14.5).color(SILVER)).truncate());
            },
        );
        add(ui);
    });
}

/// One row: `left` in a truncating slot, `right` right-aligned in the last `right_w` points.
fn split_row(
    ui: &mut Ui,
    right_w: f32,
    height: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        let left_w = (ui.available_width() - right_w).max(0.0);
        ui.allocate_ui_with_layout(
            vec2(left_w, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(left_w);
                ui.set_min_height(height);
                left(ui);
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_height(height);
            right(ui);
        });
    });
}

fn section_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(GOLD).strong());
    ui.add_space(2.0);
}

fn pill(ui: &mut Ui, text: &str, color: Color32, monospace: bool) {
    Frame::NONE
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Margin::symmetric(9, 2))
        .show(ui, |ui| {
            let rich = RichText::new(text).size(12.5).color(color);
            ui.label(if monospace {
                rich.monospace()
            } else {
                rich.strong()
            });
        });
}

/// Speaker (gold) + excerpt (silver), wrapped to at most `max_rows` with an ellipsis.
/// Returns the laid-out height.
fn excerpt_label(ui: &mut Ui, speaker: Option<&str>, excerpt: &str, max_rows: usize) -> f32 {
    let colored = |color: Color32| TextFormat {
        font_id: FontId::proportional(13.5),
        color,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    if let Some(name) = speaker.filter(|n| !n.is_empty()) {
        job.append(name, 0.0, colored(NAME));
        job.append("  ", 0.0, colored(NAME));
    }
    job.append(excerpt, 0.0, colored(SILVER));
    job.wrap = TextWrapping {
        max_width: ui.available_width(),
        max_rows,
        overflow_character: Some('…'),
        ..Default::default()
    };
    // A pre-laid-out galley keeps our wrap settings (Label would override a LayoutJob's).
    let galley = ui.fonts(|f| f.layout_job(job));
    let height = galley.size().y;
    ui.add(Label::new(galley));
    height
}

fn card_frame() -> Frame {
    Frame::NONE
        .fill(CARD_FILL)
        .stroke(Stroke::new(1.0_f32, GOLD.gamma_multiply(0.42)))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::same(CARD_PAD))
        .shadow(Shadow {
            offset: [0, 14],
            blur: 40,
            spread: 2,
            color: Color32::from_black_alpha(150),
        })
}

/// Horizontal space taken by [`card_frame`]'s margins + stroke.
fn card_chrome() -> f32 {
    2.0 * f32::from(CARD_PAD) + 2.0
}

fn gold_divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    let gold = GOLD.gamma_multiply(0.55);
    let clear = Color32::TRANSPARENT;
    let mid = rect.center().x;
    let mut mesh = egui::Mesh::default();
    for (x, color) in [(rect.left(), clear), (mid, gold), (rect.right(), clear)] {
        mesh.colored_vertex(pos2(x, rect.top()), color);
        mesh.colored_vertex(pos2(x, rect.bottom()), color);
    }
    // Vertices: 0/1 left, 2/3 middle, 4/5 right (top/bottom).
    for [a, b, c] in [[0, 2, 3], [0, 3, 1], [2, 4, 5], [2, 5, 3]] {
        mesh.add_triangle(a, b, c);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn paint_vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(egui::Shape::mesh(mesh));
}

/// Shortens long paths in the middle, keeping more of the tail (the install folder name).
fn truncate_middle(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    if n <= max_chars || max_chars < 5 {
        return s.to_owned();
    }
    let keep = max_chars - 1;
    let head = keep / 3;
    let tail = keep - head;
    let mut out: String = s.chars().take(head).collect();
    out.push('…');
    out.extend(s.chars().skip(n - tail));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ChapterEntry;
    use std::path::PathBuf;

    fn raw_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0))),
            ..Default::default()
        }
    }

    fn sample_slots() -> Vec<Option<SaveSlotInfo>> {
        (1..=NUM_SAVE_SLOTS)
            .map(|slot| {
                (slot % 3 != 0).then(|| SaveSlotInfo {
                    slot,
                    script_name: format!("1_{slot}.chs"),
                    chapter_label: format!("第{slot}章 · 久远寺宅邸"),
                    speaker: (slot % 2 == 0).then(|| "有珠".to_owned()),
                    excerpt: "雪が降っていた。坂の上の洋館は、今夜も静かに灯をともしている。"
                        .repeat(2),
                    language: Language::Ja,
                    saved_at_secs: 1_709_210_040 + slot as u64 * 3_600,
                })
            })
            .collect()
    }

    const CHAPTERS: &[ChapterEntry] = &[
        ChapterEntry {
            script: "1_0.chs",
            zh_hans: "序章",
            zh_hant: "序章",
            ja: "序章",
            en: "Prologue",
        },
        ChapterEntry {
            script: "1_1.chs",
            zh_hans: "第一章",
            zh_hant: "第一章",
            ja: "第一章",
            en: "Chapter 1",
        },
    ];

    #[test]
    fn launcher_draws_every_tab_headless_without_spurious_actions() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let slots = sample_slots();
        let hint = slots[0].clone().unwrap();
        let statuses = [
            GameDirStatus::Unset,
            GameDirStatus::Valid {
                path: PathBuf::from(
                    "/Users/me/Library/Application Support/Steam/steamapps/common/WITCH ON THE HOLY NIGHT",
                ),
                hfa_count: 12,
                chs_count: 340,
            },
            GameDirStatus::Invalid {
                path: PathBuf::from("/tmp/nope"),
                reason: "missing data.hfa".into(),
            },
        ];
        for lang in Language::all() {
            let config = AppConfig {
                language: lang,
                ..AppConfig::default()
            };
            for status in &statuses {
                for start_tab in [
                    LauncherTab::Play,
                    LauncherTab::Saves,
                    LauncherTab::Chapters,
                    LauncherTab::Settings,
                ] {
                    let model = LauncherModel {
                        config: &config,
                        dir_status: status,
                        has_auto_save: true,
                        auto_save_hint: Some(&hint),
                        slots: &slots,
                        chapters: CHAPTERS,
                        status_message: Some("Auto-detected Steam library"),
                    };
                    let mut tab = start_tab;
                    let mut actions = Vec::new();
                    // Two frames: the first is egui's invisible Area sizing pass.
                    for _ in 0..2 {
                        let out = ctx.run(raw_input(), |ctx| {
                            actions.clear();
                            draw_launcher_ui(ctx, &model, &mut tab, &mut actions);
                        });
                        assert!(!out.shapes.is_empty());
                    }
                    assert!(actions.is_empty(), "{lang} {start_tab:?}: {actions:?}");
                    assert_eq!(tab, start_tab);
                }
            }
        }
    }

    #[test]
    fn pause_draws_every_tab_headless_including_demo() {
        let ctx = Context::default();
        apply_theme(&ctx);
        let slots = sample_slots();
        for lang in Language::all() {
            let config = AppConfig {
                language: lang,
                fullscreen: true,
                ..AppConfig::default()
            };
            for is_demo in [false, true] {
                for start_tab in [
                    PauseTab::Settings,
                    PauseTab::Save,
                    PauseTab::Load,
                    PauseTab::Controls,
                ] {
                    let model = PauseModel {
                        config: &config,
                        script_name: "1_1.chs",
                        is_demo,
                        slots: &slots,
                        status_message: (!is_demo).then_some("Saved to slot 2"),
                    };
                    let mut tab = start_tab;
                    let mut actions = Vec::new();
                    for _ in 0..2 {
                        let out = ctx.run(raw_input(), |ctx| {
                            actions.clear();
                            draw_pause_ui(ctx, &model, &mut tab, &mut actions);
                        });
                        assert!(!out.shapes.is_empty());
                    }
                    assert!(actions.is_empty(), "{lang} {start_tab:?}: {actions:?}");
                    assert_eq!(tab, start_tab);
                }
            }
        }
    }

    #[test]
    fn font_families_follow_language_priority_with_builtin_tail() {
        let fake = |role: FontRole| {
            (
                format!("{role:?}"),
                role,
                Arc::new(FontData::from_static(b"")),
            )
        };
        let loaded = vec![
            fake(FontRole::Latin),
            fake(FontRole::Japanese),
            fake(FontRole::SimplifiedChinese),
        ];
        let builtin = FontDefinitions::default().families[&FontFamily::Proportional].clone();
        let family = |lang| {
            build_font_definitions(&loaded, lang).families[&FontFamily::Proportional].clone()
        };
        let ja = family(Language::Ja);
        assert_eq!(ja[..2], ["Japanese", "SimplifiedChinese"]);
        assert!(
            !ja.contains(&"Latin".to_owned()),
            "Latin is not in the ja chain"
        );
        assert!(ja.ends_with(&builtin));
        let zh = family(Language::ZhHans);
        assert_eq!(zh[..2], ["SimplifiedChinese", "Japanese"]);
        let en = family(Language::En);
        assert_eq!(en[..3], ["Latin", "Japanese", "SimplifiedChinese"]);
        assert!(en.ends_with(&builtin));
    }

    #[test]
    fn helpers_format_timestamps_truncate_paths_and_sniff_fonts() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc_timestamp(1_709_210_040), "2024-02-29 12:34 UTC");
        assert_eq!(format_utc_timestamp(951_868_800), "2000-03-01 00:00 UTC");

        assert_eq!(truncate_middle("short", 10), "short");
        let t = truncate_middle("/a/very/long/path/to/WITCH ON THE HOLY NIGHT", 20);
        assert_eq!(t.chars().count(), 20);
        assert!(t.ends_with("HOLY NIGHT") && t.contains('…'));

        assert!(!sfnt_face_is_parseable(b"garbage", 0));
        // Minimal sfnt: header + head/hhea/maxp records pointing at in-bounds data.
        let mut font = Vec::new();
        font.extend(0x0001_0000u32.to_be_bytes());
        font.extend(3u16.to_be_bytes());
        font.extend([0u8; 6]);
        for tag in [b"head", b"hhea", b"maxp"] {
            font.extend(tag);
            font.extend(0u32.to_be_bytes()); // checksum
            font.extend(0u32.to_be_bytes()); // offset
            font.extend(4u32.to_be_bytes()); // length
        }
        assert!(sfnt_face_is_parseable(&font, 0));
        assert!(!sfnt_face_is_parseable(&font, 1), "index > 0 needs a ttcf");
    }
}
