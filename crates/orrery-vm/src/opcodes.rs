//! Steam stack order follows the recipes and opcode notes in the pinned hunex-chs checkout.
//! The public PC is an instruction index. Branch operands are byte offsets from code_base.
use crate::vm::{MahoyoRuntime, State, Tween, Value, Wait, layer};
use orrery_core::*;
use std::time::Duration;

impl State {
    fn pop(&mut self) -> Result<Value, EngineError> {
        self.stack
            .pop()
            .ok_or_else(|| self.error("stack underflow"))
    }
    fn word(&mut self) -> Result<i32, EngineError> {
        match self.pop()? {
            Value::Word(n) => Ok(n),
            Value::Text(_) => Err(self.error("expected integer")),
        }
    }
    fn words<const N: usize>(&mut self) -> Result<[i32; N], EngineError> {
        let mut values = [0; N];
        for value in &mut values {
            *value = self.word()?;
        }
        Ok(values)
    }
    fn text(&mut self) -> Result<String, EngineError> {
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
    fn slot(&mut self, id: i32) -> Result<&mut Layer, EngineError> {
        let i = self
            .scene
            .layers
            .iter()
            .position(|l| l.id.0 == id as u32)
            .ok_or_else(|| self.error(format!("missing stage slot {id}")))?;
        Ok(&mut self.scene.layers[i])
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

    fn show_layer(&mut self) -> Result<(), EngineError> {
        let s = &mut self.state;
        let slot = s.word()?;
        if !(0..64).contains(&slot) {
            return Err(s.error("invalid stage slot"));
        }
        let name = s.text()?;
        let [x, y, zoom, alpha, z, _] = s.words()?;
        let anchor = s.text()?;
        let _variants_and_region = s.words::<9>()?;
        let texture = if let Some(source) = &self.source {
            source.image_id(&name)?
        } else {
            AssetId::new(name)
        };
        let scale = zoom as f32 / 1000.;
        let transform = Transform2D {
            x: x as f32,
            y: y as f32,
            scale_x: scale,
            scale_y: scale,
            anchor_x: match anchor.as_bytes().first() {
                Some(b'L') => 0.,
                Some(b'R') => 1.,
                _ => 0.5,
            },
            anchor_y: match anchor.as_bytes().get(1) {
                Some(b'T') => 0.,
                Some(b'B') => 1.,
                _ => 0.5,
            },
            rotation_rad: 0.,
        };
        s.set_layer(layer(
            slot as u32,
            texture,
            z,
            transform,
            alpha.clamp(0, 255) as f32 / 255.,
        ));
        Ok(())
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
            0xf7 => {
                // Default scene entry in the compiler-generated dispatch prologue.
                let default = matches!(s.pop()?, Value::Word(0));
                s.stack.push(Value::Word(i32::from(default)));
            }
            0xf9 => {
                let reason = s.text()?;
                return Err(s.error(reason));
            }
            0x110 => {
                let [ms, policy, _mode] = s.words()?;
                s.timer(ms, None, policy == 0);
            }
            0x12a => s.page = s.word()?,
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
            0x161 => {
                let dest = s.address()?;
                let _control = s.words::<2>()?;
                if s.rows.is_empty() {
                    return Err(s.error("SELD without choice rows"));
                }
                s.wait = Wait::Choice(dest);
                self.localize(self.language())?;
            }
            0x162 => {
                let addr = s.address()?;
                let targets = s.words::<19>()?;
                let selector = s.flags.get(&addr).copied().unwrap_or_default();
                if let Some(&offset) = targets.get(selector as usize) {
                    next = self.target(offset)?;
                }
            }
            0x185 => {
                let [_, ms, wait] = s.words()?;
                media.push(MediaCommand::StopBgm {
                    fade_ms: ms.max(0) as u32,
                });
                if wait != 0 {
                    s.timer(ms, None, false);
                }
            }
            0x190 => {
                let [channel, _mode] = s.words()?;
                let asset = audio_id(s.text()?);
                let [gain, _pan, _fade, _delay] = s.words()?;
                media.push(MediaCommand::PlaySe {
                    channel: channel as u8,
                    asset,
                    volume: gain.clamp(0, 100) as f32 / 100.,
                });
            }
            0x194 => {
                let [channel, _, _] = s.words()?;
                media.push(MediaCommand::StopSe {
                    channel: u8::try_from(channel).ok(),
                });
            }
            0x1a0 => {
                let asset = audio_id(s.text()?);
                let _control = s.word()?;
                s.pending_voice = Some(asset);
            }
            0x1c0 => {
                let asset = AssetId::new(format!("opening_{}.mp4", s.language.hunex_suffix()));
                s.scene.active_movie = Some(asset.clone());
                media.push(MediaCommand::PlayMovie { asset });
                s.wait = Wait::Movie;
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
                s.timer(ms, Some(mode != 0), policy == 0);
            }
            0x240 => self.show_layer()?,
            0x241 => {
                let id = s.word()?;
                s.tweens.retain(|t| id >= 0 && t.slot.0 != id as u32);
                s.scene.layers.retain(|l| id >= 0 && l.id.0 != id as u32);
            }
            0x245 | 0x247 => {
                let [slot, start, end, ms, _curve] = s.words()?;
                if op == 0x247 {
                    s.words::<2>()?;
                }
                let layer = s.slot(slot)?;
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
                        -(n as f32).to_radians()
                    }
                };
                let total = Duration::from_millis(ms.max(0) as u64);
                let slot = layer.id;
                s.tweens.retain(|t| t.slot != slot || t.mask != mask);
                s.tweens.push(Tween {
                    slot,
                    mask,
                    from: endpoint(start),
                    to: endpoint(end),
                    remaining: total,
                    total,
                });
                s.animate(Duration::ZERO);
            }
            0x251 => {
                let [id, z] = s.words()?;
                s.slot(id)?.z = z;
                s.scene.layers.sort_by_key(|l| (l.z, l.id));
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
                return Err(EngineError::UnimplementedOpcode {
                    script: s.scene.script_name.clone(),
                    pc,
                    opcode: op as u16,
                });
            }
        }
        self.state.scene.pc = next;
        Ok(())
    }
}
