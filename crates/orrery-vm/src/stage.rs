//! One Steam stage unit spans four logical pixels. Textures include padding.
//! The demo authors directly in the logical 1920x1080 space.
use crate::vm::{MahoyoRuntime, State, Tween, layer};
use orrery_assets::ImageGeometry;
use orrery_core::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Sprite {
    base: String,
    variant: [i32; 2],
    uniform: f32,
    geometry: ImageGeometry,
}

fn axis(value: i32, unit: f32, previous: f32) -> f32 {
    if value == i32::MIN {
        previous
    } else {
        value as f32 * unit
    }
}

fn pivot(anchor: &str, canvas: [u32; 2], extent: [u32; 2]) -> [f32; 2] {
    let mut result = [0.; 2];
    for i in 0..2 {
        let position = match anchor.as_bytes().get(i) {
            Some(b'L' | b'T') => 0.,
            Some(b'R' | b'B') => 1.,
            _ => 0.5,
        };
        result[i] = position * extent[i] as f32 / canvas[i] as f32;
    }
    result
}

impl MahoyoRuntime {
    fn texture(&self, base: &str, [a, b]: [i32; 2]) -> Result<AssetId, AssetError> {
        let Some(source) = &self.source else {
            return Ok(AssetId::new(base));
        };
        if a != 0 || b != 0 {
            let stem = base.strip_suffix(".mzp").unwrap_or(base);
            if let Ok(id) = source.image_id(&format!("{stem}_{a:02}_{b:02}")) {
                return Ok(id);
            }
            tracing::debug!(base, a, b, "image variant unavailable, using base");
        }
        source.image_id(base)
    }

    fn geometry(&self, id: &AssetId) -> ImageGeometry {
        self.source
            .as_ref()
            .and_then(|source| source.image_geometry(id).ok())
            .unwrap_or(ImageGeometry {
                canvas: [1920, 1080],
                extent: [1920, 1080],
                stacked: false,
            })
    }

    // SEWI has no text rows. Show the portrait crops beside the host's
    // 14 standard choice cards (top 24, height 40, gap 22, in logical px).
    // IDs above the 64 CHS slots exist only while the choice is open.
    pub(super) fn portrait_choices(&mut self) -> Result<(), EngineError> {
        self.state.rows.clear();
        for i in 0..14 {
            self.state.rows.push((format!("{:02}", i + 1), i));
            if let Some(source) = &self.source {
                let id = source.image_id(&format!("wik_sel{i:02}"))?;
                let [w, h] = source.image_geometry(&id)?.canvas.map(|x| x as f32);
                let scale = 60. / w;
                let mut portrait = layer(
                    64 + i as u32,
                    id,
                    i32::MAX,
                    Transform2D {
                        x: 398.,
                        y: 44. + 62. * i as f32,
                        anchor_x: 0.5,
                        anchor_y: 0.5,
                        scale_x: scale,
                        scale_y: scale,
                        ..Default::default()
                    },
                    1.,
                );
                portrait.uv_rect = Some([0., 0., 1., (w / h).min(1.)]);
                self.state.set_layer(portrait);
            }
        }
        Ok(())
    }

    pub(super) fn show_layer(&mut self, clone: bool) -> Result<(), EngineError> {
        let s = &mut self.state;
        let slot = s.word()?;
        if !(0..64).contains(&slot) {
            return Err(s.error("invalid stage slot"));
        }
        let name = s.text()?.to_ascii_lowercase();
        let [x, y, zoom, alpha, z, mode] = s.words()?;
        let anchor = s.text()?;
        let [a, b, _parent, _, _, _, _, _, _] = s.words()?;
        let source = if clone { s.word()? } else { -1 };
        let old = s.sprites.get(&(source as u32));
        let base = if name.is_empty() {
            old.map(|v| v.base.clone()).unwrap_or_default()
        } else {
            name
        };
        let variant = std::array::from_fn(|i| match [a, b][i] {
            i32::MIN => old.map_or(0, |v| v.variant[i]),
            n => n,
        });
        let uniform = axis(zoom, 0.001, old.map_or(1., |v| v.uniform));
        let mut l = s
            .scene
            .layers
            .iter()
            .find(|l| l.id.0 == source as u32)
            .cloned()
            .unwrap_or_else(|| {
                layer(
                    slot as u32,
                    AssetId::new(&base),
                    0,
                    Transform2D::default(),
                    1.,
                )
            });
        let texture = match self.texture(&base, variant) {
            Ok(id) => id,
            Err(e) if !self.strict => {
                tracing::debug!(%e,slot,"missing stage resource");
                self.state.clear_slot(slot);
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let geometry = self.geometry(&texture);
        let unit = if self.source.is_some() { 4. } else { 1. };
        let t = &mut l.transform;
        if !clone || zoom != i32::MIN {
            t.scale_x = uniform;
            t.scale_y = uniform;
        }
        t.x = axis(x, unit, t.x);
        t.y = axis(y, unit, t.y);
        if !clone || !base.is_empty() {
            [t.anchor_x, t.anchor_y] = pivot(&anchor, geometry.canvas, geometry.extent);
        }
        l.id = LayerId(slot as u32);
        if mode != i32::MIN {
            l.blend = blend(mode);
        }
        l.texture = texture;
        l.uv_rect = geometry.uv_rect(self.language());
        if z != i32::MIN {
            l.z = z;
        }
        if alpha != i32::MIN {
            l.opacity = alpha.clamp(0, 255) as f32 / 255.;
        }
        self.state.sprites.insert(
            l.id.0,
            Sprite {
                base,
                variant,
                uniform,
                geometry,
            },
        );
        self.state.set_layer(l);
        Ok(())
    }

    pub(super) fn variant(&mut self) -> Result<(), EngineError> {
        let [id, x, y] = self.state.words()?;
        let Some(sprite) = self.state.sprites.get(&(id as u32)) else {
            return Ok(());
        };
        if sprite.variant == [x, y] {
            return Ok(());
        }
        let texture = self.texture(&sprite.base, [x, y])?;
        let geometry = self.geometry(&texture);
        let uv = geometry.uv_rect(self.language());
        let sprite = self.state.sprites.get_mut(&(id as u32)).unwrap();
        sprite.variant = [x, y];
        sprite.geometry = geometry;
        let l = self.state.slot(id)?;
        l.texture = texture;
        l.uv_rect = uv;
        [l.transform.anchor_x, l.transform.anchor_y] =
            pivot("CC", geometry.canvas, geometry.extent);
        Ok(())
    }
}

impl State {
    pub fn clear_slot(&mut self, slot: i32) {
        self.shakes
            .retain(|q| q.slot.is_none_or(|id| slot >= 0 && id.0 != slot as u32));
        self.tweens.retain(|t| slot >= 0 && t.slot.0 != slot as u32);
        self.scene
            .layers
            .retain(|l| slot >= 0 && l.id.0 != slot as u32);
        self.sprites.retain(|&id, _| slot >= 0 && id != slot as u32);
    }

    pub fn localize_images(&mut self) {
        for l in &mut self.scene.layers {
            if let Some(sprite) = self.sprites.get(&l.id.0) {
                l.uv_rect = sprite.geometry.uv_rect(self.language);
            }
        }
    }

    pub fn reposition_pivot(&mut self) -> Result<(), EngineError> {
        let [slot, x, y, angle] = self.words()?;
        let Some(sprite) = self.sprites.get(&(slot as u32)) else {
            return Ok(());
        };
        let [w, h] = sprite.geometry.canvas.map(|n| n as f32);
        let t = &mut self.slot(slot)?.transform;
        let ax = axis(x, 4. / w, t.anchor_x).clamp(0., 1.);
        let ay = axis(y, 4. / h, t.anchor_y).clamp(0., 1.);
        t.x += (ax - t.anchor_x) * w * t.scale_x;
        t.y += (ay - t.anchor_y) * h * t.scale_y;
        t.anchor_x = ax;
        t.anchor_y = ay;
        t.rotation_rad = axis(angle, 0.01f32.to_radians(), t.rotation_rad);
        Ok(())
    }

    pub fn motion(&mut self, op: u32) -> Result<(), EngineError> {
        if op == 0x244 {
            let [kind, id, dx, dy, ms, _curve] = self.words()?;
            self.pop()?;
            if kind != 0
                && let Ok(l) = self.slot(id)
            {
                let t = l.transform;
                self.tween(
                    id,
                    1,
                    [t.x, t.y],
                    [t.x + 4. * dx as f32, t.y + 4. * dy as f32],
                    ms,
                );
            }
            return Ok(());
        }
        let moving = op == 0x243;
        if moving {
            self.word()?;
        }
        let [id, x0, y0, x1, y1, ms, _curve] = self.words()?;
        let _anchor_or_mode = self.pop()?;
        let Some(sprite) = self.sprites.get(&(id as u32)) else {
            return Ok(());
        };
        let unit = if moving { 4. } else { sprite.uniform / 1000. };
        let t = self.slot(id)?.transform;
        let (mask, x, y) = if moving {
            (1, t.x, t.y)
        } else {
            (2, t.scale_x, t.scale_y)
        };
        self.tween(
            id,
            mask,
            [axis(x0, unit, x), axis(y0, unit, y)],
            [axis(x1, unit, x), axis(y1, unit, y)],
            ms,
        );
        Ok(())
    }

    pub fn tween(&mut self, id: i32, mask: i32, from: [f32; 2], to: [f32; 2], ms: i32) {
        let total = Duration::from_millis(ms.max(0) as u64);
        let slot = LayerId(id as u32);
        self.tweens.retain(|t| t.slot != slot || t.mask != mask);
        self.tweens.push(Tween {
            slot,
            mask,
            from: from[0],
            to: to[0],
            from_y: from[1],
            to_y: to[1],
            remaining: total,
            total,
        });
        self.animate(Duration::ZERO);
    }
}

// Steam selectors have separate alpha-aware and opaque variants. The four
// renderer pipelines approximate darken/burn, lighten/dodge and linear burn.
pub(super) fn blend(mode: i32) -> BlendMode {
    match mode {
        1 | 11 => BlendMode::Add,
        4 | 7 | 10 | 12 | 13 | 21 | 25 => BlendMode::Multiply,
        5 | 6 | 9 | 16 | 17 | 20 | 23 => BlendMode::Screen,
        _ => BlendMode::Normal,
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Shake {
    slot: Option<LayerId>,
    amplitude: [f32; 2],
    period_ms: u32,
    lifetime_ms: Option<u64>,
    delay_ms: u32,
    elapsed: Duration,
    mode: i32,
}

impl Shake {
    fn offset(&self) -> [f32; 2] {
        let Some(t) = self
            .elapsed
            .checked_sub(Duration::from_millis(self.delay_ms.into()))
        else {
            return [0.; 2];
        };
        let ms = t.as_secs_f64() * 1000.;
        let phase = std::f64::consts::TAU * ms / f64::from(self.period_ms);
        let gain = self
            .lifetime_ms
            .map_or(1., |end| (1. - ms / end as f64).max(0.));
        // Combine two frequencies for irregular tremors. No mutable RNG
        // or frame counter, so restoring a save gives exactly the same sample.
        let (x, y) = match self.mode {
            2 => (phase.sin(), phase.sin()),
            1 => (phase.sin(), (phase * 0.73).sin()),
            _ => (
                (phase.sin() + (phase * 2.31).sin()) * 0.5,
                ((phase * 1.17).sin() + (phase * 3.73).sin()) * 0.5,
            ),
        };
        [
            self.amplitude[0] * (x * gain) as f32,
            self.amplitude[1] * (y * gain) as f32,
        ]
    }
}

impl State {
    pub fn shake(&mut self, op: u32) -> Result<(), EngineError> {
        let global = matches!(op, 0x340 | 0x341);
        let id = if global { -1 } else { self.word()? };
        if op == 0x341 {
            self.word()?;
        }
        self.shakes.retain(|q| match q.slot {
            None => !global,
            Some(slot) => global || (id >= 0 && slot.0 != id as u32),
        });
        if matches!(op, 0x341 | 0x272) {
            return Ok(());
        }
        let [x, y, period, duration, delay, mode] = match op {
            0x340 => {
                let [x, y, period, cycles, delay] = self.words()?;
                // SHOK's sign reverses the phase. Only STQK uses a negative
                // lifetime for an unbounded effect.
                let sign = cycles.signum();
                [
                    x.saturating_mul(sign),
                    y.saturating_mul(sign),
                    period,
                    period.saturating_mul(cycles.saturating_abs()),
                    delay,
                    2,
                ]
            }
            0x274 => [7, 2, 1500, -1, 0, 1],
            _ => self.words()?,
        };
        if period <= 0 || duration == 0 || (x == 0 && y == 0) {
            return Ok(());
        }
        let mut start = |slot| {
            self.shakes.push(Shake {
                slot,
                amplitude: [x as f32, y as f32].map(|v| if global { v * 4. } else { v }),
                period_ms: period as u32,
                lifetime_ms: (duration > 0).then_some(duration as u64),
                delay_ms: delay.max(0) as u32,
                elapsed: Duration::ZERO,
                mode,
            })
        };
        if global {
            start(None);
        } else if id < 0 {
            for l in &self.scene.layers {
                start(Some(l.id));
            }
        } else {
            start(Some(LayerId(id as u32)));
        }
        Ok(())
    }

    pub fn tick_shakes(&mut self, dt: Duration) {
        self.shakes.retain_mut(|q| {
            q.elapsed = q.elapsed.saturating_add(dt);
            q.lifetime_ms
                .is_none_or(|end| q.elapsed.as_millis() < u128::from(end) + u128::from(q.delay_ms))
        });
    }

    pub fn snapshot(&self) -> SceneSnapshot {
        let mut scene = self.scene.clone();
        // Fold only the topmost centered full-screen solid into the overlay.
        // A solid used as a background or inside a blend group must stay put.
        if scene.fade_overlay.a == 0.
            && let Some(layer) = scene
                .layers
                .iter_mut()
                .rev()
                .find(|l| l.visible && l.opacity > 0.)
            && layer.blend == BlendMode::Normal
            && layer.transform.rotation_rad == 0.
            && let Some(sprite) = self.sprites.get(&layer.id.0)
            && [layer.transform.anchor_x, layer.transform.anchor_y]
                == pivot("CC", sprite.geometry.canvas, sprite.geometry.extent)
            && layer.transform.scale_x >= 1.
            && layer.transform.scale_y >= 1.
            && (layer.transform.x - 960.).abs() <= 1.
            && (layer.transform.y - 540.).abs() <= 4.
            && let Some(color) = match layer.texture.as_str().trim_end_matches(".mzp") {
                "white" | "img2376" => Some(layer.tint),
                "black" | "img0408" => Some(ColorRgba::BLACK),
                _ => None,
            }
        {
            scene.fade_overlay = ColorRgba {
                a: layer.opacity * layer.tint.a,
                ..color
            };
            layer.visible = false;
        }
        for shake in &self.shakes {
            let [dx, dy] = shake.offset();
            for layer in &mut scene.layers {
                if shake.slot.is_none_or(|id| id == layer.id) {
                    layer.transform.x += dx;
                    layer.transform.y += dy;
                }
            }
        }
        scene
    }
}
