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

    pub(super) fn show_layer(&mut self, clone: bool) -> Result<(), EngineError> {
        let s = &mut self.state;
        let slot = s.word()?;
        if !(0..64).contains(&slot) {
            return Err(s.error("invalid stage slot"));
        }
        let name = s.text()?.to_ascii_lowercase();
        let [x, y, zoom, alpha, z, _blend] = s.words()?;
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
