//! Video playback bridge. P0: no decoder yet — the bridge tracks movie state, probes for a
//! local `ffmpeg` asynchronously (for P1 wiring), and guarantees `MovieFinished` is emitted
//! on timeout or skip so the VM never deadlocks in `PlayingMovie`.

use orrery_core::{AssetId, InputEvent};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tracing::{info, warn};

/// Placeholder duration before a movie auto-finishes while video decode is not wired.
pub const DEFAULT_MOVIE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieState {
    Idle,
    Playing { asset: AssetId, elapsed: Duration },
}

#[derive(Debug)]
pub struct MovieBridge {
    state: MovieState,
    timeout: Duration,
    /// `Some(version line)` if `ffmpeg` is on PATH; `None` if absent. Unset while probing.
    ffmpeg: Arc<OnceLock<Option<String>>>,
    probe_started: bool,
}

impl Default for MovieBridge {
    fn default() -> Self {
        Self::new(DEFAULT_MOVIE_TIMEOUT)
    }
}

impl MovieBridge {
    pub fn new(timeout: Duration) -> Self {
        Self {
            state: MovieState::Idle,
            timeout,
            ffmpeg: Arc::new(OnceLock::new()),
            probe_started: false,
        }
    }

    pub fn state(&self) -> &MovieState {
        &self.state
    }

    pub fn current(&self) -> Option<&AssetId> {
        match &self.state {
            MovieState::Playing { asset, .. } => Some(asset),
            MovieState::Idle => None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.current().is_some()
    }

    /// Result of the background `ffmpeg -version` probe (`None` while still probing).
    pub fn ffmpeg_probe(&self) -> Option<Option<&str>> {
        self.ffmpeg.get().map(|v| v.as_deref())
    }

    fn start_probe(&mut self) {
        if std::mem::replace(&mut self.probe_started, true) {
            return;
        }
        let slot = Arc::clone(&self.ffmpeg);
        std::thread::spawn(move || {
            let found = Command::new("ffmpeg")
                .arg("-version")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .next()
                        .map(str::to_owned)
                });
            match &found {
                Some(v) => info!(version = %v, "ffmpeg found; movie decoding can be wired in P1"),
                None => info!("ffmpeg not found on PATH; movies use the timed placeholder"),
            }
            let _ = slot.set(found);
        });
    }

    pub fn play(&mut self, asset: AssetId) {
        self.start_probe();
        if let Some(prev) = self.current() {
            warn!(previous = %prev, next = %asset, "movie replaced before finishing");
        }
        info!(movie = %asset, timeout_ms = self.timeout.as_millis() as u64, "movie requested (P0 placeholder, skippable)");
        self.state = MovieState::Playing {
            asset,
            elapsed: Duration::ZERO,
        };
    }

    /// Starts `asset` unless it is already the active movie (e.g. after a save load).
    pub fn ensure_playing(&mut self, asset: &AssetId) {
        if self.current() != Some(asset) {
            self.play(asset.clone());
        }
    }

    /// Stops without emitting `MovieFinished` (the VM asked for it).
    pub fn stop(&mut self) {
        self.state = MovieState::Idle;
    }

    /// User skip: finishes immediately.
    pub fn skip(&mut self) -> Option<InputEvent> {
        match std::mem::replace(&mut self.state, MovieState::Idle) {
            MovieState::Playing { asset, .. } => {
                info!(movie = %asset, "movie skipped");
                Some(InputEvent::MovieFinished(asset))
            }
            MovieState::Idle => None,
        }
    }

    /// Advances time; emits `MovieFinished` exactly once when the timeout elapses.
    pub fn update(&mut self, dt: Duration) -> Option<InputEvent> {
        let MovieState::Playing { elapsed, .. } = &mut self.state else {
            return None;
        };
        *elapsed += dt;
        if *elapsed >= self.timeout {
            let MovieState::Playing { asset, .. } =
                std::mem::replace(&mut self.state, MovieState::Idle)
            else {
                unreachable!()
            };
            info!(movie = %asset, "movie placeholder finished");
            return Some(InputEvent::MovieFinished(asset));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op() -> AssetId {
        AssetId::new("movie/op")
    }

    #[test]
    fn timeout_emits_finished_exactly_once() {
        let mut m = MovieBridge::new(Duration::from_millis(100));
        m.play(op());
        assert!(m.is_playing());
        assert_eq!(m.update(Duration::from_millis(60)), None);
        assert_eq!(
            m.update(Duration::from_millis(60)),
            Some(InputEvent::MovieFinished(op()))
        );
        assert_eq!(m.update(Duration::from_millis(60)), None);
        assert!(!m.is_playing());
    }

    #[test]
    fn skip_finishes_immediately_and_stop_is_silent() {
        let mut m = MovieBridge::new(Duration::from_secs(60));
        assert_eq!(m.skip(), None);
        m.play(op());
        assert_eq!(m.skip(), Some(InputEvent::MovieFinished(op())));
        m.play(op());
        m.stop();
        assert_eq!(m.update(Duration::from_secs(120)), None);
        assert_eq!(m.skip(), None);
    }

    #[test]
    fn ensure_playing_does_not_restart_same_movie() {
        let mut m = MovieBridge::new(Duration::from_millis(100));
        m.ensure_playing(&op());
        m.update(Duration::from_millis(80));
        m.ensure_playing(&op());
        assert!(
            m.update(Duration::from_millis(30)).is_some(),
            "timer not reset"
        );
    }
}
