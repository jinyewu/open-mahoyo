//! Audio mixer (Ogg Vorbis via lewton + cpal) and video playback bridge.
//! Owned by Claude.
//!
//! [`MediaPlayer`] consumes the one-shot [`MediaCommand`]s from each engine step and yields
//! completion [`InputEvent`]s (`VoiceFinished`, `MovieFinished`) to feed back into the VM.
//! Audio failures (no device, decode errors) degrade to silence with a `tracing` warning.

pub mod decode;
pub mod mixer;
pub mod movie;

pub use mixer::{Bus, ClipData, Mixer, Slot};
pub use movie::{DEFAULT_MOVIE_TIMEOUT, MovieBridge, MovieState};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use orrery_core::{AssetId, AssetSource, InputEvent, MediaCommand};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use thiserror::Error;
use tracing::{debug, info, warn};

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("audio decode failed: {0}")]
    Decode(String),
    #[error("no audio output device")]
    NoDevice,
    #[error("audio stream error: {0}")]
    Stream(String),
}

/// Decoded clips cache budget, in f32 samples (~96 MiB).
const CACHE_BUDGET_SAMPLES: usize = 24 * 1024 * 1024;
const FALLBACK_RATE: u32 = 48_000;

type Shared<T> = Arc<Mutex<T>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
struct ClipCache {
    clips: HashMap<AssetId, ClipData>,
    samples: usize,
}

impl ClipCache {
    fn insert(&mut self, id: AssetId, clip: ClipData) {
        if self.samples + clip.len() > CACHE_BUDGET_SAMPLES {
            self.clips.clear();
            self.samples = 0;
        }
        self.samples += clip.len();
        self.clips.insert(id, clip);
    }
}

/// Opens the default output device and a mixer running at its native sample rate.
fn open_stream() -> Result<(cpal::Stream, Shared<Mixer>), MediaError> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or(MediaError::NoDevice)?;
    let supported = device
        .default_output_config()
        .map_err(|e| MediaError::Stream(e.to_string()))?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let mixer = Arc::new(Mutex::new(Mixer::new(config.sample_rate.0)));
    let mixer_ref = &mixer;
    info!(
        device = %device.name().unwrap_or_default(),
        rate = config.sample_rate.0,
        channels = config.channels,
        ?format,
        "audio output opened"
    );
    let stream = match format {
        cpal::SampleFormat::F32 => build_stream::<f32>(&device, &config, mixer_ref),
        cpal::SampleFormat::I16 => build_stream::<i16>(&device, &config, mixer_ref),
        cpal::SampleFormat::U16 => build_stream::<u16>(&device, &config, mixer_ref),
        cpal::SampleFormat::I32 => build_stream::<i32>(&device, &config, mixer_ref),
        other => {
            return Err(MediaError::Stream(format!(
                "unsupported sample format {other:?}"
            )));
        }
    }?;
    stream
        .play()
        .map_err(|e| MediaError::Stream(e.to_string()))?;
    Ok((stream, mixer))
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mixer: &Shared<Mixer>,
) -> Result<cpal::Stream, MediaError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = config.channels as usize;
    let mixer = Arc::clone(mixer);
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                scratch.resize(data.len(), 0.0);
                lock(&mixer).mix(&mut scratch, channels);
                for (d, s) in data.iter_mut().zip(&scratch) {
                    *d = T::from_sample(*s);
                }
            },
            |err| warn!(%err, "audio stream error"),
            None,
        )
        .map_err(|e| MediaError::Stream(e.to_string()))
}

/// Owns the cpal stream (if any), shared mixer, async decode and clip cache.
pub struct AudioPlayer {
    mixer: Shared<Mixer>,
    cache: Shared<ClipCache>,
    source: Arc<dyn AssetSource>,
    stream: Option<cpal::Stream>,
}

impl AudioPlayer {
    /// Opens the default CoreAudio output; falls back to a silent (disabled) player.
    pub fn new(source: Arc<dyn AssetSource>) -> Self {
        let mut player = Self::disabled(source);
        match open_stream() {
            Ok((stream, mixer)) => {
                player.stream = Some(stream);
                player.mixer = mixer;
            }
            Err(err) => warn!(%err, "audio disabled; continuing without sound"),
        }
        player
    }

    /// Player without an output device: commands are tracked, nothing is decoded, voices
    /// finish immediately (so the VM never waits on audio).
    pub fn disabled(source: Arc<dyn AssetSource>) -> Self {
        Self {
            mixer: Arc::new(Mutex::new(Mixer::new(FALLBACK_RATE))),
            cache: Arc::default(),
            source,
            stream: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.stream.is_some()
    }

    pub fn mixer(&self) -> MutexGuard<'_, Mixer> {
        lock(&self.mixer)
    }

    pub fn set_bus_volume(&self, bus: Bus, volume: f32) {
        self.mixer().set_bus_volume(bus, volume);
    }

    /// Loads (cached or async-decoded) `asset` then calls `start` under the mixer lock.
    /// `on_fail` runs under the lock if loading fails.
    fn load_then(
        &self,
        asset: AssetId,
        start: impl FnOnce(&mut Mixer, ClipData) + Send + 'static,
        on_fail: impl FnOnce(&mut Mixer) + Send + 'static,
    ) {
        if !self.is_enabled() {
            on_fail(&mut self.mixer());
            return;
        }
        if let Some(clip) = lock(&self.cache).clips.get(&asset).cloned() {
            start(&mut self.mixer(), clip);
            return;
        }
        let (mixer, cache, source) = (
            Arc::clone(&self.mixer),
            Arc::clone(&self.cache),
            Arc::clone(&self.source),
        );
        let rate = self.mixer().sample_rate();
        std::thread::spawn(move || {
            let result = source
                .read_bytes(&asset)
                .map_err(|e| MediaError::Decode(e.to_string()))
                .and_then(|bytes| decode::prepare_clip(&bytes, rate));
            match result {
                Ok(clip) => {
                    debug!(%asset, samples = clip.len(), "decoded audio");
                    lock(&cache).insert(asset, Arc::clone(&clip));
                    start(&mut lock(&mixer), clip);
                }
                Err(err) => {
                    warn!(%asset, %err, "audio load failed; skipping");
                    on_fail(&mut lock(&mixer));
                }
            }
        });
    }

    pub fn apply(&self, cmd: &MediaCommand) {
        match cmd.clone() {
            MediaCommand::PlayBgm {
                asset,
                loop_audio,
                volume,
                fade_ms,
            } => {
                let mut m = self.mixer();
                if m.current_bgm() == Some(&asset) {
                    m.set_bgm_volume(volume);
                    return;
                }
                let generation = m.reserve(Slot::Bgm);
                drop(m);
                let id = asset.clone();
                self.load_then(
                    asset,
                    move |m, clip| {
                        m.play_bgm(generation, id, clip, loop_audio, volume, fade_ms);
                    },
                    |_| {},
                );
            }
            MediaCommand::StopBgm { fade_ms } => {
                let mut m = self.mixer();
                m.reserve(Slot::Bgm);
                m.stop_bgm(fade_ms);
            }
            MediaCommand::PlaySe {
                channel,
                asset,
                volume,
            } => {
                let generation = self.mixer().reserve(Slot::Se(channel));
                let id = asset.clone();
                self.load_then(
                    asset,
                    move |m, clip| {
                        m.play_se(generation, channel, id, clip, volume);
                    },
                    |_| {},
                );
            }
            MediaCommand::StopSe { channel } => {
                let mut m = self.mixer();
                match channel {
                    Some(c) => {
                        m.reserve(Slot::Se(c));
                    }
                    None => {
                        for c in 0..=u8::MAX {
                            m.reserve(Slot::Se(c));
                        }
                    }
                }
                m.stop_se(channel);
            }
            MediaCommand::PlayVoice { asset, volume } => {
                let generation = self.mixer().reserve(Slot::Voice);
                let (id, failed_id) = (asset.clone(), asset.clone());
                self.load_then(
                    asset,
                    move |m, clip| {
                        m.play_voice(generation, id, clip, volume);
                    },
                    move |m| m.mark_voice_finished(failed_id),
                );
            }
            MediaCommand::StopVoice => {
                let mut m = self.mixer();
                m.reserve(Slot::Voice);
                m.stop_voice();
            }
            MediaCommand::PlayMovie { .. } | MediaCommand::StopMovie => {}
        }
    }
}

/// Audio + movie bridge facade used by the app.
pub struct MediaPlayer {
    audio: AudioPlayer,
    movie: MovieBridge,
}

impl MediaPlayer {
    pub fn new(source: Arc<dyn AssetSource>) -> Self {
        Self {
            audio: AudioPlayer::new(source),
            movie: MovieBridge::default(),
        }
    }

    /// No audio device (tests, headless runs).
    pub fn disabled(source: Arc<dyn AssetSource>) -> Self {
        Self {
            audio: AudioPlayer::disabled(source),
            movie: MovieBridge::default(),
        }
    }

    pub fn with_movie_timeout(mut self, timeout: Duration) -> Self {
        self.movie = MovieBridge::new(timeout);
        self
    }

    pub fn audio(&self) -> &AudioPlayer {
        &self.audio
    }

    pub fn movie(&self) -> &MovieBridge {
        &self.movie
    }

    pub fn movie_mut(&mut self) -> &mut MovieBridge {
        &mut self.movie
    }

    pub fn apply(&mut self, cmds: &[MediaCommand]) {
        for cmd in cmds {
            debug!(?cmd, "media command");
            match cmd {
                MediaCommand::PlayMovie { asset } => self.movie.play(asset.clone()),
                MediaCommand::StopMovie => self.movie.stop(),
                other => self.audio.apply(other),
            }
        }
    }

    /// User skip (click / Enter / Esc while a movie plays).
    pub fn skip_movie(&mut self) -> Option<InputEvent> {
        self.movie.skip()
    }

    /// Advances media time; returns completion events for the engine.
    pub fn update(&mut self, dt: Duration) -> Vec<InputEvent> {
        let mut events: Vec<InputEvent> = self
            .audio
            .mixer()
            .take_finished_voices()
            .into_iter()
            .map(InputEvent::VoiceFinished)
            .collect();
        events.extend(self.movie.update(dt));
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_core::{AssetError, RgbaImage};

    struct NoAssets;

    impl AssetSource for NoAssets {
        fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
            Err(AssetError::NotFound(id.0.clone()))
        }
        fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
            Err(AssetError::NotFound(id.0.clone()))
        }
        fn exists(&self, _: &AssetId) -> bool {
            false
        }
    }

    fn player() -> MediaPlayer {
        MediaPlayer::disabled(Arc::new(NoAssets)).with_movie_timeout(Duration::from_millis(500))
    }

    #[test]
    fn movie_commands_produce_finished_event() {
        let mut p = player();
        let op = AssetId::new("movie/op");
        p.apply(&[MediaCommand::PlayMovie { asset: op.clone() }]);
        assert!(p.movie().is_playing());
        let mut events = Vec::new();
        for _ in 0..40 {
            events.extend(p.update(Duration::from_millis(16)));
        }
        assert_eq!(events, vec![InputEvent::MovieFinished(op.clone())]);
        p.apply(&[MediaCommand::PlayMovie { asset: op.clone() }]);
        assert_eq!(p.skip_movie(), Some(InputEvent::MovieFinished(op)));
        p.apply(&[MediaCommand::StopMovie]);
        assert!(p.update(Duration::from_secs(1)).is_empty());
    }

    #[test]
    fn disabled_audio_never_blocks_on_voice() {
        let mut p = player();
        assert!(!p.audio().is_enabled());
        let v = AssetId::new("voice/aoko_0001");
        p.apply(&[
            MediaCommand::PlayBgm {
                asset: AssetId::new("bgm/01"),
                loop_audio: true,
                volume: 0.8,
                fade_ms: 500,
            },
            MediaCommand::PlaySe {
                channel: 2,
                asset: AssetId::new("se/door"),
                volume: 1.0,
            },
            MediaCommand::PlayVoice {
                asset: v.clone(),
                volume: 1.0,
            },
            MediaCommand::StopSe { channel: None },
            MediaCommand::StopBgm { fade_ms: 0 },
        ]);
        assert_eq!(
            p.update(Duration::from_millis(16)),
            vec![InputEvent::VoiceFinished(v)]
        );
        assert_eq!(p.audio().mixer().active_tracks(), 0);
    }

    #[test]
    fn clip_cache_respects_budget() {
        let mut c = ClipCache::default();
        c.insert(AssetId::new("a"), vec![0.0; 10].into());
        assert_eq!(c.samples, 10);
        c.insert(AssetId::new("big"), vec![0.0; CACHE_BUDGET_SAMPLES].into());
        assert_eq!(c.clips.len(), 1, "cache flushed when over budget");
        assert!(c.clips.contains_key(&AssetId::new("big")));
    }
}
