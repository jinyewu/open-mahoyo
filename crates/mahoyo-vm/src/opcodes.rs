//! Steam stack order follows the recipes and opcode notes in the pinned hunex-chs checkout.
//! The public PC is an instruction index. Branch operands are byte offsets from code_base.
use crate::vm::{MahoyoRuntime, State, Value, Wait};
use mahoyo_core::*;
use std::time::Duration;

// Stack arity of known effects that need additional renderer or mixer support.
// This list also drives strict mode and the corpus coverage report.
pub(super) fn deferred_arity(op: u32) -> Option<usize> {
    Some(match op {
        0x186 => 3,
        0x196 => 6, // sound envelopes
        0x254 | 0x257 => 2,
        0x258 => 3,
        0x259 => 7,
        0x25b => 4, // masks, noise, waves
        0x278 => 5,
        0x279 => 2,
        0x27a => 1, // animation tracks
        0x380 => 7,
        0x381 => 3, // analog clock
        0x390 | 0x392 | 0x3a1 => 0,
        0x391 => 1,
        0x3a0 => 5, // particles
        _ => return None,
    })
}

impl State {
    pub fn pop(&mut self) -> Result<Value, EngineError> {
        self.stack
            .pop()
            .ok_or_else(|| self.error("stack underflow"))
    }
    pub fn word(&mut self) -> Result<i32, EngineError> {
        match self.pop()? {
            Value::Word(n) => Ok(n),
            Value::Text(_) => Err(self.error("expected integer")),
        }
    }
    pub fn words<const N: usize>(&mut self) -> Result<[i32; N], EngineError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.word()?;
        }
        Ok(values)
    }
    pub fn text(&mut self) -> Result<String, EngineError> {
        match self.pop()? {
            Value::Text(s) => Ok(s),
            Value::Word(_) => Err(self.error("expected string")),
        }
    }
    fn address(&mut self) -> Result<u32, EngineError> {
        let [bank, index] = self.words()?;
        // _D600.._D700 alias G000..G100. All other _D words alias F.
        match (bank, index) {
            (2, 600..=700) => Ok(1280 + (index - 600) as u32),
            (0 | 2, 0..1280) => Ok(index as u32),
            (1, 0..256) => Ok(1280 + index as u32),
            _ => Err(self.error(format!("invalid flag bank {bank} index {index}"))),
        }
    }
    fn binary(&mut self, op: u32) -> Result<(), EngineError> {
        let [rhs, lhs] = self.words()?;
        let value = match op {
            0x20 => lhs.wrapping_add(rhs),
            0x21 => lhs.wrapping_sub(rhs),
            0x25 => lhs & rhs,
            0x26 => lhs | rhs,
            0x30 => i32::from(lhs == rhs),
            0x31 => i32::from(lhs != rhs),
            0x32 => i32::from(lhs <= rhs),
            0x33 => i32::from(lhs >= rhs),
            0x34 => i32::from(lhs < rhs),
            0x35 => i32::from(lhs > rhs),
            _ => unreachable!(),
        };
        self.stack.push(Value::Word(value));
        Ok(())
    }
    fn flag(&mut self, op: u32) -> Result<(), EngineError> {
        let address = self.address()?;
        let old = self.flags.get(&address).copied().unwrap_or_default();
        match op {
            0xe9 => {
                let _operator = self.text()?;
                let value = self.word()?;
                self.flags.insert(address, value);
            }
            0xea => self.stack.push(Value::Word(old)),
            0xeb => {
                let value = old.wrapping_add(self.word()?);
                self.flags.insert(address, value);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    pub fn slot(&mut self, id: i32) -> Result<&mut Layer, EngineError> {
        let i = self
            .scene
            .layers
            .iter()
            .position(|l| l.id.0 == id as u32)
            .ok_or_else(|| self.error(format!("missing stage slot {id}")))?;
        Ok(&mut self.scene.layers[i])
    }

    // A new channel request supersedes pending playback or stop for that channel.
    fn request_se(
        &mut self,
        channel: Option<u8>,
        cmd: MediaCommand,
        delay: i32,
        media: &mut Vec<MediaCommand>,
    ) {
        self.delayed.retain(|(_, previous)| {
            let Some(channel) = channel else {
                return false;
            };
            match previous {
                MediaCommand::PlaySe { channel: id, .. }
                | MediaCommand::StopSe { channel: Some(id) } => *id != channel,
                _ => true,
            }
        });
        if delay > 0 {
            self.delayed
                .push((Duration::from_millis(delay as u64), cmd));
        } else {
            media.push(cmd);
        }
    }
}

fn audio_id(stem: String) -> AssetId {
    let mut name = stem.to_ascii_lowercase();
    if !name.ends_with(".hw") && !name.ends_with(".ogg") {
        name.push_str(".hw");
    }
    AssetId::new(name)
}

impl MahoyoRuntime {
    fn target(&self, offset: i32) -> Result<usize, EngineError> {
        self.script
            .instruction_index_at(self.script.code_base() + offset as u32 as usize)
            .ok_or_else(|| self.state.error(format!("invalid code offset {offset:#x}")))
    }

    fn message(&mut self, media: &mut Vec<MediaCommand>) -> Result<(), EngineError> {
        let s = &mut self.state;
        let raw = s.text()?;
        let _aux = s.pop()?;
        let [_, _, mode] = s.words()?;
        s.message = Some(raw);
        s.auto_elapsed = Duration::ZERO;
        s.scene.dialogue = Some(Dialogue {
            speaker: None,
            text: String::new(),
            language: s.language,
            secondary_text: None,
            secondary_language: None,
            page_break: mode != 0,
            voice_id: s.pending_voice.clone(),
            reveal_progress: 0.,
        });
        self.localize(self.language())?;
        if let Some(asset) = self.state.pending_voice.take() {
            media.push(MediaCommand::PlayVoice { asset, volume: 1. });
        }
        self.state.wait = Wait::Message;
        Ok(())
    }

    pub(super) fn execute(&mut self, media: &mut Vec<MediaCommand>) -> Result<(), EngineError> {
        let s = &mut self.state;
        let pc = s.scene.pc;
        let ins = self
            .script
            .instructions()
            .get(pc)
            .ok_or_else(|| s.error("PC outside code"))?;
        let op = ins.opcode();
        #[cfg(test)]
        self.executed.insert(op);
        let args = ins.operands();
        let mut next = pc + 1;
        match op {
            0x00 | 0x01 => s.stack.push(Value::Word(args[0] as i32)),
            0x03 => {
                let text = self.script.string(ins).map_err(|e| s.error(e))?;
                s.stack.push(Value::Text(text.to_owned()));
            }
            0x08 => s.stack.push(Value::Word(
                s.registers.get(&args[0]).copied().unwrap_or_default(),
            )),
            0x09 => {
                let value = s.word()?;
                s.registers.insert(args[0], value);
            }
            0x18 | 0x19 => {
                let target = s.word()?;
                if op == 0x18 || (s.word()? != 0) == (args[0] != 0) {
                    next = self.target(target)?;
                }
            }
            0x1b | 0xf4 | 0x12c => s.wait = Wait::Done,
            0x20 | 0x21 | 0x25 | 0x26 | 0x30..=0x35 => s.binary(op)?,
            // Message metadata and source debug records have no stack effects.
            0x7b | 0x7f => {}
            0xe9..=0xeb => s.flag(op)?,
            0xf6 => {
                s.entry = match s.pop()? {
                    Value::Word(0) => None,
                    Value::Text(label) => Some(label),
                    _ => return Err(s.error("invalid scene entry")),
                }
            }
            0xf3 => {
                let name = s.text()?;
                return self.jump_script(&name);
            }
            0xf7 => {
                let matched = match s.pop()? {
                    Value::Word(0) => s.entry.is_none(),
                    Value::Text(label) => s
                        .entry
                        .as_ref()
                        .is_some_and(|entry| entry.eq_ignore_ascii_case(&label)),
                    _ => false,
                };
                s.stack.push(Value::Word(i32::from(matched)));
            }
            0xf9 => {
                let reason = s.text()?;
                return Err(s.error(reason));
            }
            0x10e | 0x128 | 0x138 | 0x158 | 0x228 => {
                let value = s.pop()?;
                tracing::debug!(op, ?value, "save, progress or presentation metadata");
            }
            0x110 => {
                let [ms, policy, mode] = s.words()?;
                let elapsed = if mode == 1 {
                    s.wait_age.as_millis().min(i32::MAX as u128) as i32
                } else {
                    0
                };
                s.timer(ms.saturating_sub(elapsed), None, policy == 0);
            }
            0x111 => {
                let [ms, fallback] = s.words()?;
                s.timer(if ms < 0 { fallback } else { ms }, None, true);
            }
            0x112 => s.wait_age = Duration::ZERO,
            0x118 | 0x120 => {
                self.skip = false;
                s.auto = false;
                s.restricted = op == 0x120;
            }
            0x121 => {
                s.restricted = false;
                s.skip_target = None;
            }
            0x122 => {
                let [region, offset] = s.words()?;
                self.state.skip_target = if region < 0 {
                    None
                } else {
                    Some(self.target(offset)?)
                };
            }
            0x12a => {
                s.page = s.word()?;
                s.flags.insert(0x462, s.page);
            }
            0x12f => s.stack.push(Value::Word(match s.language {
                Language::Ja => 0,
                Language::En => 1,
                Language::ZhHans => 2,
                Language::ZhHant => 3,
            })),
            0x130 => s
                .stack
                .push(Value::Word(s.flags.get(&24).copied().unwrap_or(0))),
            0x131 => s.stack.push(Value::Word(0)),
            0x13c => {
                let chapter = s.word()?;
                if matches!(chapter, 1 | 8 | 9) {
                    *s.flags.entry(1280 + 26).or_default() |= 1 << chapter;
                }
                // The host has no separate intermission menu. Continue into the authored jump.
                tracing::debug!(chapter, "teatime intermission");
            }
            0x14b => {} // Clear italic carry. Text snapshots already start unstyled.
            0x152 | 0x153 => {
                let _duration = s.word()?;
                if op == 0x152 {
                    s.close_window();
                }
            }
            0x154 => {
                if s.word()? == 0 {
                    s.close_window();
                }
            }
            0x140 => self.message(media)?,
            0x141 => {
                s.message_count = 0;
                s.close_window();
            }
            0x142 => s.message_count = s.message_count.wrapping_add(1),
            0x151 => s.close_window(),
            0x160 => {
                let value = s.word()?;
                let label = s.text()?;
                s.rows.push((label, value));
            }
            0x161 | 0x164 => {
                let dest = s.address()?;
                let _control = s.words::<2>()?;
                if op == 0x164 {
                    self.portrait_choices()?;
                } else if s.rows.is_empty() {
                    return Err(s.error("SELD without choice rows"));
                }
                self.state.wait = Wait::Choice(dest);
                self.localize(self.language())?;
            }
            0x162 => {
                let addr = s.address()?;
                let targets = s.words::<19>()?;
                let selector = s.flags.get(&addr).copied().unwrap_or_default();
                if let Some(&offset) = targets.get(selector as usize)
                    && offset >= 0
                {
                    next = self.target(offset)?;
                }
            }
            0x180 => {
                let [slot, gain, repeat, fade, _old_fade] = s.words()?;
                let fade_ms = fade.max(0) as u32;
                if !(1..66).contains(&slot) {
                    s.active_bgm = None;
                    media.push(MediaCommand::StopBgm { fade_ms });
                } else {
                    let asset = self
                        .source
                        .as_ref()
                        .ok_or_else(|| s.error("no BGM table"))?
                        .music_id(slot)?;
                    let volume = gain.clamp(0, 100) as f32 / 100.;
                    s.active_bgm = Some((asset.clone(), repeat != 0, volume));
                    media.push(MediaCommand::PlayBgm {
                        asset,
                        loop_audio: repeat != 0,
                        volume,
                        fade_ms,
                    });
                }
            }
            0x184 => {
                s.active_bgm = None;
                media.push(MediaCommand::StopBgm { fade_ms: 400 });
            }
            0x185 => {
                let [_, ms, wait] = s.words()?;
                s.active_bgm = None;
                media.push(MediaCommand::StopBgm {
                    fade_ms: ms.max(0) as u32,
                });
                if wait != 0 {
                    s.timer(ms, None, false);
                }
            }
            0x190 | 0x197 => {
                let channel = s.word()? as u8;
                if op == 0x190 {
                    s.word()?;
                }
                let asset = audio_id(s.text()?);
                let (gain, delay) = if op == 0x190 {
                    let [gain, _, _, delay] = s.words()?;
                    (gain, delay)
                } else {
                    let [_, gain, target, _, _, _, delay] = s.words()?;
                    (if gain < 0 { target } else { gain }, delay)
                };
                let cmd = MediaCommand::PlaySe {
                    channel,
                    asset,
                    volume: gain.clamp(0, 100) as f32 / 100.,
                };
                s.request_se(Some(channel), cmd, delay, media);
            }
            0x194 | 0x195 => {
                let channel = u8::try_from(s.word()?).ok();
                // The host supports delayed dispatch but has no per-SE fade envelope.
                let delay = if op == 0x195 {
                    let [_unused, _fade, delay] = s.words()?;
                    delay
                } else {
                    let [delay, _fade] = s.words()?;
                    delay
                };
                s.request_se(channel, MediaCommand::StopSe { channel }, delay, media);
            }
            0x1a0 | 0x1a8 => {
                let asset = audio_id(s.text()?);
                let _control = s.word()?;
                s.pending_voice = Some(asset);
            }
            0x1c0 => {
                let asset = AssetId::new(format!("opening_{}.mp4", s.language.hunex_suffix()));
                s.scene.active_movie = Some(asset.clone());
                media.push(MediaCommand::PlayMovie { asset });
                // Steam OPENING schedules its separate music track between TOMP and TOMW.
                if s.scene.script_name != "opening.chs" {
                    s.wait = Wait::Movie;
                }
            }
            0x1c1 => {
                if s.scene.active_movie.is_some() {
                    s.wait = Wait::Movie;
                }
            }
            0x200 => {
                let [mode, ms, _effect, close, _, policy] = s.words()?;
                if close == 1 {
                    s.close_window();
                }
                if self.source.is_some() {
                    // Steam commits a scene, not a persistent black screen. Approximate
                    // masked transitions with a black-to-scene dissolve.
                    s.timer(if mode == 1 { 0 } else { ms }, Some(true), policy == 0);
                } else {
                    s.timer(ms, Some(mode != 0), policy == 0);
                }
            }
            0x201 => {
                s.words::<6>()?;
            }
            0x220..=0x223 => {
                // Preload hints. Rendering already loads on demand.
                let n = match op {
                    0x220 => 6,
                    0x222 => 8,
                    _ => 0,
                };
                for _ in 0..n {
                    s.pop()?;
                }
            }
            0x270 | 0x272 | 0x274 | 0x340 | 0x341 => s.shake(op)?,
            0x300 => {
                let filter = s.word()?;
                if filter != 0 {
                    return Err(s.error("unsupported global filter"));
                }
            }
            0x240 | 0x242 => self.show_layer(op == 0x242)?,
            0x241 => {
                let slot = s.word()?;
                s.clear_slot(slot);
            }
            0x243 | 0x244 | 0x246 => s.motion(op)?,
            0x245 | 0x247 => {
                let [slot, start, end, ms, _curve] = s.words()?;
                if op == 0x247 {
                    s.words::<2>()?;
                }
                if let Ok(layer) = s.slot(slot) {
                    let (mask, current) = if op == 0x245 {
                        (8, layer.opacity)
                    } else {
                        (4, layer.transform.rotation_rad)
                    };
                    let endpoint = |n: i32| {
                        if n == i32::MIN {
                            current
                        } else if mask == 8 {
                            n.clamp(0, 255) as f32 / 255.
                        } else {
                            (n as f32 * 0.01).to_radians()
                        }
                    };
                    s.tween(slot, mask, [endpoint(start), 0.], [endpoint(end), 0.], ms);
                }
            }
            0x250 => s.reposition_pivot()?,
            0x251 => {
                let [id, z] = s.words()?;
                if let Ok(l) = s.slot(id) {
                    l.z = z;
                    s.scene.layers.sort_by_key(|l| (l.z, l.id));
                }
            }
            0x252 => {
                let [id, mode, _, _] = s.words()?;
                if let Ok(l) = s.slot(id) {
                    l.blend = crate::stage::blend(mode);
                }
            }
            0x253 => {
                let [id, mode, rgb] = s.words()?;
                if let Ok(l) = s.slot(id) {
                    l.tint = if mode == 1 {
                        let c = |shift: u32| ((rgb >> shift) & 255) as f32 / 255.;
                        ColorRgba {
                            r: c(16),
                            g: c(8),
                            b: c(0),
                            a: 1.,
                        }
                    } else {
                        ColorRgba::WHITE
                    };
                }
            }
            0x255 => {
                let [id, brightness] = s.words()?;
                if let Ok(l) = s.slot(id) {
                    let gain = (1. + brightness as f32 / 100.).clamp(0., 2.);
                    l.tint.r *= gain;
                    l.tint.g *= gain;
                    l.tint.b *= gain;
                }
            }
            0x256 => self.variant()?,
            0x25a => {
                let [id, enabled] = s.words()?;
                if let Ok(l) = s.slot(id) {
                    l.visible = enabled != 0;
                }
            }
            0x27f => {
                let [slot, mask, policy] = s.words()?;
                let longest = s
                    .tweens
                    .iter()
                    .filter(|t| (slot < 0 || t.slot.0 == slot as u32) && t.mask & mask != 0)
                    .map(|t| t.remaining)
                    .max();
                if let Some(total) = longest {
                    s.wait = Wait::Timer {
                        remaining: total,
                        total,
                        fade_in: None,
                        interruptible: policy == 0,
                    };
                }
            }
            _ => {
                if !self.strict
                    && let Some(arity) = deferred_arity(op)
                {
                    for _ in 0..arity {
                        s.pop()?;
                    }
                    tracing::debug!(script=%s.scene.script_name,pc,opcode=format_args!("{op:#x}"),"deferred effect");
                } else {
                    return Err(EngineError::UnimplementedOpcode {
                        script: s.scene.script_name.clone(),
                        pc,
                        opcode: op as u16,
                    });
                }
            }
        }
        self.state.scene.pc = next;
        Ok(())
    }
}
