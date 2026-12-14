//! Device-independent software mixer: BGM (crossfade, loop), numbered SE channels, voice
//! (interrupting, with BGM ducking), per-bus volumes. Driven by the cpal callback in
//! production and directly by unit tests.

use orrery_core::AssetId;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Interleaved stereo `f32` samples at the mixer sample rate.
pub type ClipData = Arc<[f32]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bus {
    Bgm,
    Se,
    Voice,
}

/// Playback slot used for generation tracking (async decode vs. later stop/replace).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    Bgm,
    Se(u8),
    Voice,
}

/// Minimum fade to avoid clicks on hard cuts.
const DECLICK_MS: u32 = 8;
/// BGM gain while a voice line plays.
const VOICE_DUCK: f32 = 0.7;

#[derive(Debug, Clone)]
struct Track {
    asset: AssetId,
    data: ClipData,
    frame: usize,
    looping: bool,
    volume: f32,
    gain: f32,
    target: f32,
    step: f32,
    stop_when_silent: bool,
}

impl Track {
    fn new(asset: AssetId, data: ClipData, looping: bool, volume: f32) -> Self {
        Self {
            asset,
            data,
            frame: 0,
            looping,
            volume: volume.clamp(0.0, 1.0),
            gain: 1.0,
            target: 1.0,
            step: 0.0,
            stop_when_silent: false,
        }
    }

    fn frames(&self) -> usize {
        self.data.len() / 2
    }

    fn fade_to(&mut self, target: f32, frames: usize, stop: bool) {
        self.target = target;
        self.stop_when_silent = stop;
        if frames == 0 {
            self.gain = target;
            self.step = 0.0;
        } else {
            self.step = (target - self.gain).abs() / frames as f32;
        }
    }

    /// Next stereo frame scaled by gain/volume, or `None` when the track has ended.
    #[inline]
    fn next(&mut self) -> Option<(f32, f32)> {
        if self.frame >= self.frames() {
            if self.looping && self.frames() > 0 {
                self.frame = 0;
            } else {
                return None;
            }
        }
        if self.gain != self.target {
            self.gain = if self.gain < self.target {
                (self.gain + self.step).min(self.target)
            } else {
                (self.gain - self.step).max(self.target)
            };
        } else if self.stop_when_silent && self.gain <= 0.0 {
            return None;
        }
        let g = self.gain * self.volume;
        let i = self.frame * 2;
        self.frame += 1;
        Some((self.data[i] * g, self.data[i + 1] * g))
    }
}

#[derive(Debug)]
pub struct Mixer {
    sample_rate: u32,
    bgm: Option<Track>,
    bgm_fading: Vec<Track>,
    se: BTreeMap<u8, Track>,
    voice: Option<Track>,
    bus: [f32; 3],
    master: f32,
    duck: f32,
    generations: HashMap<Slot, u64>,
    finished_voices: Vec<AssetId>,
}

fn bus_index(bus: Bus) -> usize {
    match bus {
        Bus::Bgm => 0,
        Bus::Se => 1,
        Bus::Voice => 2,
    }
}

impl Mixer {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            bgm: None,
            bgm_fading: Vec::new(),
            se: BTreeMap::new(),
            voice: None,
            bus: [1.0; 3],
            master: 1.0,
            duck: 1.0,
            generations: HashMap::new(),
            finished_voices: Vec::new(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn ms_to_frames(&self, ms: u32) -> usize {
        (self.sample_rate as u64 * ms as u64 / 1000) as usize
    }

    /// Invalidates in-flight requests for `slot` and returns the new generation.
    pub fn reserve(&mut self, slot: Slot) -> u64 {
        let g = self.generations.entry(slot).or_insert(0);
        *g += 1;
        *g
    }

    fn is_current(&self, slot: Slot, generation: u64) -> bool {
        self.generations.get(&slot).copied().unwrap_or(0) == generation
    }

    pub fn current_bgm(&self) -> Option<&AssetId> {
        self.bgm.as_ref().map(|t| &t.asset)
    }

    pub fn voice_playing(&self) -> Option<&AssetId> {
        self.voice.as_ref().map(|t| &t.asset)
    }

    pub fn se_channels(&self) -> Vec<u8> {
        self.se.keys().copied().collect()
    }

    /// Number of tracks currently producing sound (including fading-out BGM).
    pub fn active_tracks(&self) -> usize {
        self.bgm.iter().count() + self.bgm_fading.len() + self.se.len() + self.voice.iter().count()
    }

    pub fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        self.bus[bus_index(bus)] = volume.clamp(0.0, 1.0);
    }

    pub fn bus_volume(&self, bus: Bus) -> f32 {
        self.bus[bus_index(bus)]
    }

    pub fn set_master(&mut self, volume: f32) {
        self.master = volume.clamp(0.0, 1.0);
    }

    /// Adjusts the volume of the current BGM without restarting it.
    pub fn set_bgm_volume(&mut self, volume: f32) {
        if let Some(t) = &mut self.bgm {
            t.volume = volume.clamp(0.0, 1.0);
        }
    }

    /// Starts BGM (crossfading any current one) if `generation` is still current.
    /// Returns whether it started.
    pub fn play_bgm(
        &mut self,
        generation: u64,
        asset: AssetId,
        data: ClipData,
        looping: bool,
        volume: f32,
        fade_ms: u32,
    ) -> bool {
        if !self.is_current(Slot::Bgm, generation) {
            return false;
        }
        let fade = self.ms_to_frames(fade_ms.max(DECLICK_MS));
        if let Some(mut old) = self.bgm.take() {
            old.fade_to(0.0, fade, true);
            self.bgm_fading.push(old);
        }
        let mut track = Track::new(asset, data, looping, volume);
        if fade_ms > 0 {
            track.gain = 0.0;
            track.fade_to(1.0, self.ms_to_frames(fade_ms), false);
        }
        self.bgm = Some(track);
        true
    }

    pub fn stop_bgm(&mut self, fade_ms: u32) {
        let fade = self.ms_to_frames(fade_ms.max(DECLICK_MS));
        if let Some(mut old) = self.bgm.take() {
            old.fade_to(0.0, fade, true);
            self.bgm_fading.push(old);
        }
    }

    /// Plays a one-shot SE on `channel`, replacing whatever that channel was playing.
    pub fn play_se(
        &mut self,
        generation: u64,
        channel: u8,
        asset: AssetId,
        data: ClipData,
        volume: f32,
    ) -> bool {
        if !self.is_current(Slot::Se(channel), generation) {
            return false;
        }
        self.se
            .insert(channel, Track::new(asset, data, false, volume));
        true
    }

    pub fn stop_se(&mut self, channel: Option<u8>) {
        match channel {
            Some(c) => {
                self.se.remove(&c);
            }
            None => self.se.clear(),
        }
    }

    /// Plays a voice line, interrupting the previous one (which is *not* reported finished).
    pub fn play_voice(
        &mut self,
        generation: u64,
        asset: AssetId,
        data: ClipData,
        volume: f32,
    ) -> bool {
        if !self.is_current(Slot::Voice, generation) {
            return false;
        }
        self.voice = Some(Track::new(asset, data, false, volume));
        true
    }

    pub fn stop_voice(&mut self) {
        self.voice = None;
    }

    /// Records a voice as finished without playing it (decode failure / no device).
    pub fn mark_voice_finished(&mut self, asset: AssetId) {
        self.finished_voices.push(asset);
    }

    pub fn take_finished_voices(&mut self) -> Vec<AssetId> {
        std::mem::take(&mut self.finished_voices)
    }

    /// Mixes into an interleaved buffer with `channels` output channels.
    pub fn mix(&mut self, out: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        let [bgm_v, se_v, voice_v] = self.bus;
        let duck_target = if self.voice.is_some() {
            VOICE_DUCK
        } else {
            1.0
        };
        let duck_step = 1.0 / self.ms_to_frames(120).max(1) as f32;
        for frame in out.chunks_mut(channels) {
            self.duck += (duck_target - self.duck).clamp(-duck_step, duck_step);
            let (mut l, mut r) = (0.0f32, 0.0f32);
            let mut add = |s: (f32, f32), v: f32| {
                l += s.0 * v;
                r += s.1 * v;
            };
            let bgm_gain = bgm_v * self.duck;
            if let Some(t) = &mut self.bgm {
                match t.next() {
                    Some(s) => add(s, bgm_gain),
                    None => self.bgm = None,
                }
            }
            self.bgm_fading.retain_mut(|t| match t.next() {
                Some(s) => {
                    add(s, bgm_gain);
                    true
                }
                None => false,
            });
            self.se.retain(|_, t| match t.next() {
                Some(s) => {
                    add(s, se_v);
                    true
                }
                None => false,
            });
            if let Some(t) = &mut self.voice {
                match t.next() {
                    Some(s) => add(s, voice_v),
                    None => {
                        let done = self.voice.take().map(|t| t.asset);
                        self.finished_voices.extend(done);
                    }
                }
            }
            let (l, r) = (
                (l * self.master).clamp(-1.0, 1.0),
                (r * self.master).clamp(-1.0, 1.0),
            );
            match frame.len() {
                1 => frame[0] = (l + r) * 0.5,
                _ => {
                    frame[0] = l;
                    frame[1] = r;
                    frame[2..].fill(0.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000; // 1 frame per ms keeps fade math readable

    fn clip(frames: usize, value: f32) -> ClipData {
        vec![value; frames * 2].into()
    }

    fn id(s: &str) -> AssetId {
        AssetId::new(s)
    }

    fn run(m: &mut Mixer, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        m.mix(&mut out, 2);
        out
    }

    #[test]
    fn mixes_buses_with_independent_volumes() {
        let mut m = Mixer::new(RATE);
        let g = m.reserve(Slot::Bgm);
        assert!(m.play_bgm(g, id("bgm"), clip(100, 0.2), true, 1.0, 0));
        let g = m.reserve(Slot::Se(0));
        assert!(m.play_se(g, 0, id("se"), clip(100, 0.1), 1.0));
        m.set_bus_volume(Bus::Se, 0.5);
        let out = run(&mut m, 4);
        assert!((out[0] - 0.25).abs() < 1e-5, "{}", out[0]);
        m.set_master(0.0);
        assert_eq!(run(&mut m, 1), vec![0.0, 0.0]);
    }

    #[test]
    fn bgm_loops_and_oneshots_end() {
        let mut m = Mixer::new(RATE);
        let g = m.reserve(Slot::Bgm);
        m.play_bgm(g, id("bgm"), clip(10, 0.5), true, 1.0, 0);
        let g = m.reserve(Slot::Se(3));
        m.play_se(g, 3, id("se"), clip(10, 0.5), 1.0);
        let out = run(&mut m, 25);
        assert!(
            out.iter().all(|&s| s > 0.4),
            "looping bgm never goes silent"
        );
        assert_eq!(m.current_bgm(), Some(&id("bgm")));
        assert!(m.se_channels().is_empty(), "one-shot SE removed after end");
    }

    #[test]
    fn bgm_crossfade_and_fade_out_stop() {
        let mut m = Mixer::new(RATE);
        let g = m.reserve(Slot::Bgm);
        m.play_bgm(g, id("a"), clip(10_000, 1.0), true, 1.0, 0);
        let g = m.reserve(Slot::Bgm);
        m.play_bgm(g, id("b"), clip(10_000, 1.0), true, 1.0, 100);
        assert_eq!(m.active_tracks(), 2, "old bgm fading out alongside new");
        let out = run(&mut m, 50);
        assert!(
            (out[98] - 1.0).abs() < 0.05,
            "equal-sum crossfade midpoint: {}",
            out[98]
        );
        run(&mut m, 60);
        assert_eq!(m.active_tracks(), 1);
        assert_eq!(m.current_bgm(), Some(&id("b")));
        m.stop_bgm(20);
        run(&mut m, 30);
        assert_eq!(m.active_tracks(), 0);
        assert_eq!(m.current_bgm(), None);
    }

    #[test]
    fn stale_generation_is_ignored() {
        let mut m = Mixer::new(RATE);
        let old = m.reserve(Slot::Bgm);
        let new = m.reserve(Slot::Bgm);
        // Slow decode of `old` finishes after `new` was requested → dropped.
        assert!(!m.play_bgm(old, id("old"), clip(10, 1.0), true, 1.0, 0));
        assert!(m.play_bgm(new, id("new"), clip(10, 1.0), true, 1.0, 0));
        // StopVoice issued while a voice was still decoding.
        let v = m.reserve(Slot::Voice);
        m.reserve(Slot::Voice);
        assert!(!m.play_voice(v, id("v"), clip(10, 1.0), 1.0));
        assert_eq!(m.voice_playing(), None);
    }

    #[test]
    fn voice_interrupts_reports_finish_and_ducks_bgm() {
        let mut m = Mixer::new(RATE);
        let g = m.reserve(Slot::Bgm);
        m.play_bgm(g, id("bgm"), clip(10_000, 1.0), true, 1.0, 0);
        let g = m.reserve(Slot::Voice);
        m.play_voice(g, id("v1"), clip(1000, 0.0), 1.0);
        let g = m.reserve(Slot::Voice);
        m.play_voice(g, id("v2"), clip(300, 0.0), 1.0);
        let out = run(&mut m, 200);
        assert!(
            (out[398] - VOICE_DUCK).abs() < 0.01,
            "bgm ducked under voice: {}",
            out[398]
        );
        run(&mut m, 200);
        assert_eq!(
            m.take_finished_voices(),
            vec![id("v2")],
            "interrupted v1 not reported"
        );
        assert!(m.take_finished_voices().is_empty());
        let out = run(&mut m, 300);
        assert!((out[598] - 1.0).abs() < 0.01, "duck released after voice");
    }

    #[test]
    fn se_channels_replace_and_stop() {
        let mut m = Mixer::new(RATE);
        for (ch, name) in [(1, "a"), (1, "b"), (2, "c")] {
            let g = m.reserve(Slot::Se(ch));
            m.play_se(g, ch, id(name), clip(100, 0.1), 1.0);
        }
        assert_eq!(m.se_channels(), vec![1, 2]);
        m.stop_se(Some(1));
        assert_eq!(m.se_channels(), vec![2]);
        m.stop_se(None);
        assert_eq!(m.active_tracks(), 0);
    }

    #[test]
    fn output_is_clamped_and_supports_mono_and_surround() {
        let mut m = Mixer::new(RATE);
        for ch in 0..4 {
            let g = m.reserve(Slot::Se(ch));
            m.play_se(g, ch, id("loud"), clip(10, 0.9), 1.0);
        }
        let mut mono = vec![0.0; 2];
        m.mix(&mut mono, 1);
        assert_eq!(mono, vec![1.0, 1.0]);
        let mut surround = vec![9.0; 6];
        m.mix(&mut surround, 6);
        assert_eq!(surround, vec![1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
    }
}
