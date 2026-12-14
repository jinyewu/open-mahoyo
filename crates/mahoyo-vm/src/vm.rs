use crate::{demo, dialogue};
use hunex_chs::Script;
use mahoyo_assets::SteamAssetSource;
use mahoyo_core::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const HEADER: &[u8] = b"OPEN_MAHOYO_SAV_V1\n";
/// Hold-to-skip interval per dialogue line (`1x`, `2x`, `4x`, `8x`, `MAX`).
const SKIP_DELAYS_MS: [u64; 5] = [330, 165, 80, 38, 0];

/// A dialogue line extracted directly from a `.chs` chapter script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptDialogueLine {
    pub script_name: String,
    pub pc: usize,
    pub speaker: Option<String>,
    pub text: String,
    pub language: Language,
    pub secondary_text: Option<String>,
    pub secondary_language: Option<Language>,
    pub voice_id: Option<AssetId>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Value {
    Word(i32),
    Text(String),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) enum Wait {
    Ready,
    Message,
    Choice(u32),
    Timer {
        remaining: Duration,
        total: Duration,
        fade_in: Option<bool>,
        interruptible: bool,
    },
    Movie,
    Done,
}

impl Wait {
    fn status(self) -> RunStatus {
        match self {
            Self::Ready | Self::Timer { .. } => RunStatus::Running,
            Self::Message => RunStatus::WaitingForInput,
            Self::Choice(_) => RunStatus::WaitingForChoice,
            Self::Movie => RunStatus::PlayingMovie,
            Self::Done => RunStatus::Finished,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Tween {
    pub slot: LayerId,
    pub mask: i32,
    pub from: f32,
    pub to: f32,
    #[serde(default)]
    pub from_y: f32,
    #[serde(default)]
    pub to_y: f32,
    pub remaining: Duration,
    pub total: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct State {
    pub scene: SceneSnapshot,
    pub language: Language,
    #[serde(default)]
    pub secondary_language: Option<Language>,
    pub wait: Wait,
    #[serde(default)]
    pub sprites: BTreeMap<u32, crate::stage::Sprite>,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub delayed: Vec<(Duration, MediaCommand)>,
    #[serde(default)]
    pub active_bgm: Option<(AssetId, bool, f32)>,
    pub stack: Vec<Value>,
    pub tweens: Vec<Tween>,
    #[serde(default)]
    pub shakes: Vec<crate::stage::Shake>,
    #[serde(default)]
    pub wait_age: Duration,
    #[serde(default)]
    pub skip_target: Option<usize>,
    #[serde(default)]
    pub restricted: bool,
    pub registers: BTreeMap<u32, i32>,
    pub flags: BTreeMap<u32, i32>,
    pub pending_voice: Option<AssetId>,
    pub message: Option<String>,
    pub rows: Vec<(String, i32)>,
    pub page: i32,
    pub message_count: u32,
    pub auto_elapsed: Duration,
    pub(super) auto: bool,
}

impl State {
    pub fn error(&self, message: impl ToString) -> EngineError {
        EngineError::Script {
            script: self.scene.script_name.clone(),
            pc: self.scene.pc,
            message: message.to_string(),
        }
    }

    pub fn set_layer(&mut self, layer: Layer) {
        self.tweens.retain(|t| t.slot != layer.id);
        self.scene.layers.retain(|old| old.id != layer.id);
        self.scene.layers.push(layer);
        self.scene.layers.sort_by_key(|layer| (layer.z, layer.id));
    }

    pub fn close_window(&mut self) {
        self.message = None;
        self.scene.dialogue = None;
    }

    pub fn timer(&mut self, ms: i32, fade_in: Option<bool>, interruptible: bool) {
        let total = Duration::from_millis(ms.max(0) as u64);
        self.wait = Wait::Timer {
            remaining: total,
            total,
            fade_in,
            interruptible,
        };
    }

    pub fn animate(&mut self, dt: Duration) {
        self.wait_age = self.wait_age.saturating_add(dt);
        self.tick_shakes(dt);
        self.tweens.retain_mut(|t| {
            let Some(layer) = self.scene.layers.iter_mut().find(|l| l.id == t.slot) else {
                return false;
            };
            t.remaining = t.remaining.saturating_sub(dt);
            let left = if t.remaining.is_zero() {
                0.
            } else {
                t.remaining.as_secs_f32() / t.total.as_secs_f32()
            };
            let x = t.to + (t.from - t.to) * left;
            let y = t.to_y + (t.from_y - t.to_y) * left;
            match t.mask {
                1 => {
                    layer.transform.x = x;
                    layer.transform.y = y;
                }
                2 => {
                    layer.transform.scale_x = x;
                    layer.transform.scale_y = y;
                }
                4 => layer.transform.rotation_rad = x,
                8 => layer.opacity = x,
                _ => {}
            }
            !t.remaining.is_zero()
        });
    }

    fn tick_timer(&mut self, dt: &mut Duration, skip: bool) {
        let Wait::Timer {
            remaining,
            total,
            fade_in,
            interruptible,
        } = self.wait
        else {
            return;
        };
        self.animate(if skip { remaining } else { remaining.min(*dt) });
        let left = if skip {
            Duration::ZERO
        } else {
            remaining.saturating_sub(*dt)
        };
        *dt = dt.saturating_sub(remaining);
        if let Some(inward) = fade_in {
            let t = if total.is_zero() {
                0.
            } else {
                left.as_secs_f32() / total.as_secs_f32()
            };
            self.scene.fade_overlay = ColorRgba {
                a: if inward { t } else { 1. - t },
                ..ColorRgba::BLACK
            };
        }
        self.wait = if left.is_zero() {
            Wait::Ready
        } else {
            Wait::Timer {
                remaining: left,
                total,
                fade_in,
                interruptible,
            }
        };
    }
}

#[derive(Debug)]
pub struct MahoyoRuntime {
    pub(super) source: Option<Arc<SteamAssetSource>>,
    pub(super) script: Script,
    pub(super) state: State,
    slots: BTreeMap<u32, Vec<u8>>,
    pub(super) strict: bool,
    pub(super) skip: bool,
    skip_speed: u8,
    skip_elapsed: Duration,
    sync_movie: bool,
    sync_bgm: bool,
    #[cfg(test)]
    pub(super) executed: std::collections::BTreeSet<u32>,
}

fn script_id(name: &str) -> String {
    let mut id = name.to_ascii_lowercase();
    if !id.ends_with(".chs") {
        id.push_str(".chs");
    }
    id
}

impl MahoyoRuntime {
    pub(super) fn jump_script(&mut self, name: &str) -> Result<(), EngineError> {
        let name = script_id(name);
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| self.state.error("no script archive"))?;
        let script = source.load_script(&name)?;
        self.script = script;
        let s = &mut self.state;
        s.scene.script_name = name;
        s.scene.pc = 0;
        s.skip_target = None;
        s.restricted = false;
        s.stack.clear();
        s.registers.clear();
        s.rows.clear();
        s.scene.choices.clear();
        s.pending_voice = None;
        s.close_window();
        Ok(())
    }

    pub fn from_steam(
        source: Arc<SteamAssetSource>,
        language: Language,
    ) -> Result<Self, EngineError> {
        Self::from_steam_script(source, language, None)
    }

    pub fn from_steam_script(
        source: Arc<SteamAssetSource>,
        language: Language,
        script_name: Option<&str>,
    ) -> Result<Self, EngineError> {
        let name = match script_name {
            Some(s) => script_id(s),
            None if source.exists(&AssetId::new("start_script.chs")) => "start_script.chs".into(),
            None if source.exists(&AssetId::new("1_0.chs")) => "1_0.chs".into(),
            None => source
                .first_script_name()
                .ok_or_else(|| AssetError::NotFound("*.chs".into()))?,
        };
        let bytes = source.read_bytes(&AssetId::new(&name))?;
        let script = Script::parse(&bytes).map_err(|error| match error {
            hunex_chs::Error::UnregisteredOpcode { offset, opcode } => {
                EngineError::UnimplementedOpcode {
                    script: name.clone(),
                    pc: offset,
                    opcode: opcode as u16,
                }
            }
            _ => EngineError::Script {
                script: name.clone(),
                pc: 0,
                message: error.to_string(),
            },
        })?;
        source.load_text(language)?;
        // Retail scripts prepare their own stage. Keep the P0 preview for
        // minimal archives without either boot script.
        let retail = source.exists(&AssetId::new("start_script.chs"))
            || source.exists(&AssetId::new("1_0.chs"));
        let background = if retail {
            None
        } else {
            source.first_image_asset()
        };
        let logo = AssetId::new("logo.mp4");
        let play_logo = script_name.is_none() && retail && source.exists(&logo);
        let mut vm = Self::new(name, script, language, Some(source));
        if play_logo {
            vm.state.scene.active_movie = Some(logo);
            vm.state.wait = Wait::Movie;
            vm.sync_movie = true;
        }
        vm.strict = false;
        if let Some(id) = background {
            vm.state
                .set_layer(layer(0, id, 0, Transform2D::default(), 1.));
        }
        Ok(vm)
    }

    /// Headlessly walks a chapter starting at `start_script` and extracts every dialogue line
    /// while `in_chapter(&script_name)` remains true, stopping after `stop_at` if given.
    ///
    /// Returns `(lines, reached_stop)`. When `stop_at` is `Some(...)` and the cutoff was never
    /// reached (e.g., an unrecognized PC), `reached_stop` is `false` so callers can avoid exposing
    /// unread lines.
    pub fn collect_chapter_dialogue<F>(
        source: Arc<SteamAssetSource>,
        start_script: &str,
        language: Language,
        secondary_language: Option<Language>,
        in_chapter: F,
        stop_at: Option<(&str, usize)>,
    ) -> Result<(Vec<ScriptDialogueLine>, bool), EngineError>
    where
        F: Fn(&str) -> bool,
    {
        let mut vm = Self::from_steam_script(source, language, Some(start_script))?;
        vm.state.secondary_language = secondary_language;
        vm.skip_speed = (SKIP_DELAYS_MS.len() - 1) as u8;
        let mut lines = Vec::new();
        let mut last_key: Option<(String, usize)> = None;
        let mut events: Vec<InputEvent> = Vec::new();
        let mut reached_stop = stop_at.is_none();

        for _ in 0..40_000 {
            let out = vm.step(Duration::from_secs(1), &events)?;
            events.clear();
            if !in_chapter(&out.scene.script_name) {
                break;
            }
            match out.status {
                RunStatus::WaitingForInput => {
                    if let Some(d) = &out.scene.dialogue {
                        let key = (out.scene.script_name.clone(), out.scene.pc);
                        if last_key.as_ref() != Some(&key) {
                            last_key = Some(key);
                            if !d.text.trim().is_empty() {
                                lines.push(ScriptDialogueLine {
                                    script_name: out.scene.script_name.clone(),
                                    pc: out.scene.pc,
                                    speaker: d.speaker.clone(),
                                    text: d.text.clone(),
                                    language: d.language,
                                    secondary_text: d.secondary_text.clone(),
                                    secondary_language: d.secondary_language,
                                    voice_id: d.voice_id.clone(),
                                });
                            }
                        }
                    }
                    if stop_at.is_some_and(|(s, p)| {
                        s.eq_ignore_ascii_case(&out.scene.script_name) && p == out.scene.pc
                    }) {
                        reached_stop = true;
                        break;
                    }
                    events.push(InputEvent::Advance);
                    events.push(InputEvent::Advance);
                }
                RunStatus::PlayingMovie => {
                    if let Some(movie) = out.scene.active_movie {
                        events.push(InputEvent::MovieFinished(movie));
                    } else {
                        break;
                    }
                }
                RunStatus::WaitingForChoice => {
                    if let Some(choice) = out.scene.choices.iter().find(|c| c.enabled) {
                        events.push(InputEvent::SelectChoice(choice.index));
                    } else {
                        break;
                    }
                }
                RunStatus::Finished => break,
                RunStatus::Running => {}
            }
        }
        Ok((lines, reached_stop))
    }

    /// Headlessly fast-forwards from `start_script` to `(target_script, target_pc)` and returns
    /// a `save_state()` snapshot with full background, sprites, BGM, and dialogue restored.
    pub fn fast_forward_to(
        source: Arc<SteamAssetSource>,
        start_script: &str,
        target_script: &str,
        target_pc: usize,
        language: Language,
        secondary_language: Option<Language>,
    ) -> Result<Vec<u8>, EngineError> {
        let mut vm = Self::from_steam_script(source, language, Some(start_script))?;
        vm.state.secondary_language = secondary_language;
        vm.skip_speed = (SKIP_DELAYS_MS.len() - 1) as u8;
        let mut events: Vec<InputEvent> = Vec::new();

        for _ in 0..40_000 {
            let out = vm.step(Duration::from_secs(1), &events)?;
            events.clear();
            match out.status {
                RunStatus::WaitingForInput => {
                    if out.scene.script_name.eq_ignore_ascii_case(target_script)
                        && out.scene.pc == target_pc
                    {
                        if let Some(d) = &mut vm.state.scene.dialogue {
                            d.reveal_progress = 1.0;
                        }
                        return vm.save_state();
                    }
                    events.push(InputEvent::Advance);
                    events.push(InputEvent::Advance);
                }
                RunStatus::PlayingMovie => {
                    if let Some(movie) = out.scene.active_movie {
                        events.push(InputEvent::MovieFinished(movie));
                    } else {
                        break;
                    }
                }
                RunStatus::WaitingForChoice => {
                    if let Some(choice) = out.scene.choices.iter().find(|c| c.enabled) {
                        events.push(InputEvent::SelectChoice(choice.index));
                    } else {
                        break;
                    }
                }
                RunStatus::Finished => break,
                RunStatus::Running => {}
            }
        }
        Err(EngineError::Save(format!(
            "target {target_script}@{target_pc} not reached from {start_script}"
        )))
    }

    /// Use strict errors for debugging. The Steam UI defaults to a diagnostic dialogue.
    pub fn set_strict_opcodes(&mut self, strict: bool) {
        self.strict = strict;
    }
    pub fn language(&self) -> Language {
        self.state.language
    }

    pub(super) fn new(
        name: String,
        script: Script,
        language: Language,
        source: Option<Arc<SteamAssetSource>>,
    ) -> Self {
        Self {
            source,
            script,
            state: State {
                scene: SceneSnapshot {
                    script_name: name,
                    ..SceneSnapshot::default()
                },
                language,
                secondary_language: None,
                wait: Wait::Ready,
                sprites: BTreeMap::new(),
                entry: None,
                delayed: Vec::new(),
                active_bgm: None,
                stack: Vec::new(),
                tweens: Vec::new(),
                shakes: Vec::new(),
                wait_age: Duration::ZERO,
                skip_target: None,
                restricted: false,
                registers: BTreeMap::new(),
                flags: BTreeMap::new(),
                pending_voice: None,
                message: None,
                rows: Vec::new(),
                page: 0,
                message_count: 0,
                auto_elapsed: Duration::ZERO,
                auto: false,
            },
            slots: BTreeMap::new(),
            strict: true,
            skip: false,
            skip_speed: 0,
            skip_elapsed: Duration::ZERO,
            sync_movie: false,
            sync_bgm: false,
            #[cfg(test)]
            executed: Default::default(),
        }
    }

    // A single MSAD can reference several CTD rows, separated by a line break.
    fn resolve(&self, mut raw: &str, lang: Language) -> Result<String, EngineError> {
        let mut output = String::new();
        while let Some((prefix, tail)) = raw.split_once('$') {
            output.push_str(prefix);
            raw = tail;
            let Some(digits) = tail.get(..6).filter(|digits| {
                digits.bytes().all(|b| b.is_ascii_digit())
                    && !tail.as_bytes().get(6).is_some_and(u8::is_ascii_digit)
            }) else {
                output.push('$');
                continue;
            };
            let id = format!("${digits}");
            let line = if let Some(source) = &self.source {
                source.lookup_text(lang, &id)?
            } else {
                let index = hunex_ctd::parse_id(&id).unwrap();
                demo::line(index, lang).ok_or_else(|| self.state.error(format!("missing {id}")))?
            };
            output.push_str(line);
            raw = &tail[6..];
        }
        output.push_str(raw);
        Ok(dialogue::plain_text(&output))
    }

    // Resolve everything before updating the frame so a missing language is atomic.
    pub(super) fn localize(&mut self, lang: Language) -> Result<(), EngineError> {
        let mut choices = Vec::new();
        if matches!(self.state.wait, Wait::Choice(_)) {
            for (index, (raw, _)) in self.state.rows.iter().enumerate() {
                choices.push(Choice {
                    index,
                    label: self.resolve(raw, lang)?,
                    enabled: true,
                });
            }
        }
        if let Some(raw) = &self.state.message {
            let line = self.resolve(raw, lang)?;
            let (speaker, text) = if self.source.is_none() {
                line.split_once('|')
                    .map_or((None, line.as_str()), |(name, line)| {
                        (Some(name.into()), line)
                    })
            } else {
                let speaker = self
                    .state
                    .scene
                    .dialogue
                    .as_ref()
                    .and_then(|d| d.voice_id.as_ref())
                    .and_then(|id| dialogue::speaker(id, lang))
                    .map(str::to_owned);
                (speaker, line.as_str())
            };
            let sec_lang = self.state.secondary_language.filter(|&s| s != lang);
            let sec_text = sec_lang.and_then(|sl| {
                let resolved = self.resolve(raw, sl).ok()?;
                let text = if self.source.is_none() {
                    resolved
                        .split_once('|')
                        .map_or(resolved.as_str(), |(_, line)| line)
                } else {
                    resolved.as_str()
                };
                Some(text.to_owned())
            });
            if let Some(dialogue) = &mut self.state.scene.dialogue {
                dialogue.language = lang;
                dialogue.speaker = speaker;
                dialogue.text = text.into();
                dialogue.secondary_language = sec_text.as_ref().and(sec_lang);
                dialogue.secondary_text = sec_text;
            }
        }
        self.state.language = lang;
        self.state.localize_images();
        self.state.scene.choices = choices;
        Ok(())
    }

    fn select(&mut self, index: usize) {
        if let Wait::Choice(dest) = self.state.wait
            && let Some((_, value)) = self.state.rows.get(index)
        {
            self.state.flags.insert(dest, *value);
            self.state.rows.clear();
            self.state.scene.choices.clear();
            self.state.scene.layers.retain(|l| l.id.0 < 64);
            self.state.wait = Wait::Ready;
        }
    }

    fn advance(&mut self) {
        match self.state.wait {
            Wait::Message => {
                if let Some(line) = &mut self.state.scene.dialogue
                    && line.reveal_progress < 1.
                {
                    line.reveal_progress = 1.;
                } else {
                    self.state.wait = Wait::Ready;
                }
            }
            Wait::Timer {
                interruptible: true,
                ..
            } => {
                let mut dt = Duration::ZERO;
                self.state.tick_timer(&mut dt, true);
            }
            _ => {}
        }
    }

    fn run(&mut self, mut dt: Duration, media: &mut Vec<MediaCommand>) -> Result<(), EngineError> {
        // A self-jump must never hang the window thread.
        for _ in 0..65536 {
            match self.state.wait {
                Wait::Ready => {
                    if let Err(error) = self.execute(media) {
                        if self.strict || !matches!(error, EngineError::UnimplementedOpcode { .. })
                        {
                            return Err(error);
                        }
                        self.state.scene.fade_overlay = ColorRgba::TRANSPARENT;
                        self.state.message = None;
                        self.state.scene.dialogue = Some(Dialogue {
                            speaker: Some("CHS".into()),
                            text: error.to_string(),
                            language: self.language(),
                            secondary_text: None,
                            secondary_language: None,
                            page_break: true,
                            voice_id: None,
                            reveal_progress: 1.,
                        });
                        self.state.wait = Wait::Done;
                        return Ok(());
                    }
                }
                Wait::Timer { .. } => {
                    let skip_active = self.skip
                        && self.state.scene.active_movie.is_none()
                        && !self.state.restricted;
                    if skip_active && self.skip_speed < 2 {
                        let mult = if self.skip_speed == 0 { 4 } else { 8 };
                        let mut boosted = dt.saturating_mul(mult);
                        self.state.tick_timer(&mut boosted, false);
                        dt = Duration::ZERO;
                    } else {
                        self.state.tick_timer(&mut dt, skip_active);
                    }
                    if !matches!(self.state.wait, Wait::Ready) {
                        return Ok(());
                    }
                }
                Wait::Message => {
                    self.state.animate(dt);
                    let Some(line) = &mut self.state.scene.dialogue else {
                        return Err(self.state.error("missing message"));
                    };
                    if self.skip && !self.state.restricted {
                        line.reveal_progress = 1.;
                        let delay_ms = SKIP_DELAYS_MS
                            [(self.skip_speed as usize).min(SKIP_DELAYS_MS.len() - 1)];
                        self.skip_elapsed = self.skip_elapsed.saturating_add(dt);
                        if delay_ms == 0 || self.skip_elapsed >= Duration::from_millis(delay_ms) {
                            self.skip_elapsed = Duration::ZERO;
                            self.state.wait = Wait::Ready;
                        }
                    } else if line.reveal_progress < 1. {
                        let count = line.text.chars().count().max(1) as f32;
                        line.reveal_progress =
                            (line.reveal_progress + dt.as_secs_f32() * 32. / count).min(1.);
                    } else if self.state.auto {
                        self.state.auto_elapsed = self.state.auto_elapsed.saturating_add(dt);
                        if self.state.auto_elapsed >= Duration::from_millis(1400) {
                            self.state.wait = Wait::Ready;
                        }
                    }
                    return Ok(());
                }
                Wait::Choice(_) | Wait::Movie | Wait::Done => {
                    self.state.animate(dt);
                    return Ok(());
                }
            }
        }
        Err(self.state.error("instruction budget exceeded"))
    }
}

pub(super) fn layer(
    slot: u32,
    texture: AssetId,
    z: i32,
    transform: Transform2D,
    opacity: f32,
) -> Layer {
    Layer {
        id: LayerId(slot),
        texture,
        z,
        transform,
        opacity,
        blend: BlendMode::Normal,
        tint: ColorRgba::WHITE,
        visible: true,
        uv_rect: None,
    }
}

impl Engine for MahoyoRuntime {
    fn step(&mut self, dt: Duration, events: &[InputEvent]) -> Result<FrameOutput, EngineError> {
        let mut media = Vec::new();
        let mut elapsed = dt;
        for event in events {
            match *event {
                InputEvent::Advance if self.state.scene.active_movie.is_none() => self.advance(),
                InputEvent::Advance => {}
                InputEvent::SelectChoice(index) => self.select(index),
                InputEvent::SetLanguage(lang) => self.localize(lang)?,
                InputEvent::SetSecondaryLanguage(sec) => {
                    self.state.secondary_language = sec;
                    self.localize(self.state.language)?;
                }
                InputEvent::QuickSave(slot) => {
                    self.slots.insert(slot, self.save_state()?);
                }
                InputEvent::QuickLoad(slot) => {
                    if let Some(bytes) = self.slots.get(&slot).cloned() {
                        self.load_state(&bytes)?;
                        // The frame delta elapsed before the saved scene was restored.
                        elapsed = Duration::ZERO;
                    }
                }
                InputEvent::SkipHeld(value) => {
                    let was = self.skip;
                    self.skip = value;
                    if value && !was {
                        self.skip_speed = 0;
                        self.skip_elapsed = Duration::from_millis(SKIP_DELAYS_MS[0]);
                    } else if !value {
                        self.skip_elapsed = Duration::ZERO;
                    }
                    if value && let Some(target) = self.state.skip_target.take() {
                        if self.state.scene.active_movie.take().is_some() {
                            media.push(MediaCommand::StopMovie);
                            self.sync_movie = false;
                        }
                        self.state.close_window();
                        self.state.rows.clear();
                        self.state.scene.choices.clear();
                        self.state.scene.layers.retain(|l| l.id.0 < 64);
                        self.state.scene.fade_overlay = ColorRgba::TRANSPARENT;
                        self.state.delayed.clear();
                        self.state.scene.pc = target;
                        self.state.stack.clear();
                        self.state.wait = Wait::Ready;
                    }
                }
                InputEvent::SetSkipSpeed(speed) => {
                    self.skip_speed = speed.min((SKIP_DELAYS_MS.len() - 1) as u8);
                }
                InputEvent::ToggleAuto => self.state.auto = !self.state.auto,
                InputEvent::MovieFinished(ref id)
                    if self.state.scene.active_movie.as_ref() == Some(id) =>
                {
                    self.state.scene.active_movie = None;
                    let was_movie_wait = matches!(self.state.wait, Wait::Movie);
                    let mut opening_preroll = false;
                    // A skip can arrive during the opening's timed BGM pre-roll.
                    if matches!(self.state.wait, Wait::Timer { .. })
                        && self.state.scene.script_name == "opening.chs"
                        && let Some(end) = self.script.instructions()[self.state.scene.pc..]
                            .iter()
                            .position(|i| i.opcode() == 0x1c1)
                    {
                        self.state.scene.pc += end;
                        self.state.stack.clear();
                        opening_preroll = true;
                    }
                    self.sync_movie = false;
                    if was_movie_wait || opening_preroll {
                        self.state.wait = Wait::Ready;
                    }
                }
                InputEvent::MovieFinished(_) | InputEvent::VoiceFinished(_) => {}
            }
        }
        if std::mem::take(&mut self.sync_movie) {
            media.push(match self.state.scene.active_movie.clone() {
                Some(asset) => MediaCommand::PlayMovie { asset },
                None => MediaCommand::StopMovie,
            });
        }
        if std::mem::take(&mut self.sync_bgm) {
            media.push(match self.state.active_bgm.clone() {
                Some((asset, loop_audio, volume)) => MediaCommand::PlayBgm {
                    asset,
                    loop_audio,
                    volume,
                    fade_ms: 0,
                },
                None => MediaCommand::StopBgm { fade_ms: 0 },
            });
        }
        self.state.delayed.retain_mut(|(due, cmd)| {
            *due = due.saturating_sub(elapsed);
            if due.is_zero() {
                media.push(cmd.clone());
                false
            } else {
                true
            }
        });
        self.run(elapsed, &mut media)?;
        Ok(FrameOutput {
            scene: self.current_snapshot(),
            media,
            status: if self.state.scene.active_movie.is_some() {
                RunStatus::PlayingMovie
            } else {
                self.state.wait.status()
            },
        })
    }

    fn current_snapshot(&self) -> SceneSnapshot {
        self.state.snapshot()
    }

    fn save_state(&self) -> Result<Vec<u8>, EngineError> {
        let mut bytes = HEADER.to_vec();
        serde_json::to_writer(&mut bytes, &self.state)
            .map_err(|e| EngineError::Save(e.to_string()))?;
        Ok(bytes)
    }

    fn load_state(&mut self, bytes: &[u8]) -> Result<(), EngineError> {
        let payload = bytes
            .strip_prefix(HEADER)
            .ok_or_else(|| EngineError::Save("unknown save version".into()))?;
        let state: State =
            serde_json::from_slice(payload).map_err(|e| EngineError::Save(e.to_string()))?;
        let replacement = if state.scene.script_name != self.state.scene.script_name {
            let source = self
                .source
                .as_ref()
                .ok_or_else(|| EngineError::Save("wrong script".into()))?;
            Some(
                source
                    .load_script(&state.scene.script_name)
                    .map_err(|e| EngineError::Save(e.to_string()))?,
            )
        } else {
            None
        };
        let length = replacement
            .as_ref()
            .unwrap_or(&self.script)
            .instructions()
            .len();
        if state.scene.pc > length
            || state.skip_target.is_some_and(|pc| pc >= length)
            || (state.scene.pc == length && !matches!(state.wait, Wait::Done))
            || (matches!(state.wait, Wait::Movie) && state.scene.active_movie.is_none())
            || (matches!(state.wait, Wait::Message) && state.scene.dialogue.is_none())
            || (matches!(state.wait, Wait::Choice(_)) && state.rows.is_empty())
        {
            return Err(EngineError::Save(
                "invalid continuation for this script".into(),
            ));
        }
        if let Some(script) = replacement {
            self.script = script;
        }
        self.sync_movie |= state.scene.active_movie != self.state.scene.active_movie;
        self.sync_bgm |= state.active_bgm != self.state.active_bgm
            || (state.scene.active_movie.is_some() && state.active_bgm.is_some());
        self.state = state;
        Ok(())
    }

    fn language(&self) -> Option<Language> {
        Some(self.state.language)
    }
}
