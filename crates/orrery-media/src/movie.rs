//! Video playback bridge powered by local `ffmpeg` (H.264/MP4 → RGBA frames + optional embedded
//! audio track). Degrades gracefully to a timed skippable placeholder when `ffmpeg` is absent or
//! when synthetic/missing movie assets cannot be decoded, so unit tests and headless runs never
//! deadlock in `PlayingMovie`.

use orrery_core::{AssetId, AssetSource, InputEvent, RgbaImage};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use tracing::{debug, info, warn};

/// Placeholder duration before a movie auto-finishes if `ffmpeg` decoding is unavailable.
pub const DEFAULT_MOVIE_TIMEOUT: Duration = Duration::from_secs(3);

/// Decoded video frame resolution (16:9 HD, ~3.68 MiB/frame, smooth at 30 fps on Apple Silicon).
pub const VIDEO_WIDTH: u32 = 1280;
pub const VIDEO_HEIGHT: u32 = 720;
const VIDEO_FPS: u32 = 30;
const FRAME_BYTES: usize = (VIDEO_WIDTH as usize) * (VIDEO_HEIGHT as usize) * 4;
const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / VIDEO_FPS as u64);

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieState {
    Idle,
    Playing { asset: AssetId, elapsed: Duration },
}

/// Active background `ffmpeg` decoder session. Dropping it signals shutdown, kills the child
/// process, and deletes the temporary MP4 file.
struct FfmpegSession {
    cancel: Arc<AtomicBool>,
    frames: Receiver<RgbaImage>,
    /// Receives decoded stereo `f32` PCM once if the MP4 has an embedded audio stream.
    audio: Option<Receiver<Arc<[f32]>>>,
    worker: Option<JoinHandle<()>>,
    audio_worker: Option<JoinHandle<()>>,
    tmp_path: PathBuf,
    frame_accumulator: Duration,
    received_any_frame: bool,
    eof: bool,
}

impl FfmpegSession {
    fn spawn(
        bytes: Arc<[u8]>,
        asset: AssetId,
        audio_sample_rate: Option<u32>,
    ) -> Result<Self, String> {
        let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp_path =
            std::env::temp_dir().join(format!("orrery-movie-{}-{id}.mp4", std::process::id()));
        std::fs::write(&tmp_path, &bytes).map_err(|e| format!("write temp movie: {e}"))?;

        let cancel = Arc::new(AtomicBool::new(false));
        let (frame_tx, frame_rx) = mpsc::sync_channel::<RgbaImage>(4);

        let video_path = tmp_path.clone();
        let video_cancel = Arc::clone(&cancel);
        let video_asset = asset.clone();
        let worker = std::thread::Builder::new()
            .name("orrery-movie-video".into())
            .spawn(move || {
                run_video_decoder(&video_path, &video_asset, &video_cancel, frame_tx);
            })
            .map_err(|e| format!("spawn video worker: {e}"))?;

        let (audio, audio_worker) = if let Some(rate) = audio_sample_rate {
            let (audio_tx, audio_rx) = mpsc::sync_channel::<Arc<[f32]>>(1);
            let audio_path = tmp_path.clone();
            let audio_cancel = Arc::clone(&cancel);
            let audio_asset = asset;
            let handle = std::thread::Builder::new()
                .name("orrery-movie-audio".into())
                .spawn(move || {
                    run_audio_decoder(&audio_path, &audio_asset, rate, &audio_cancel, audio_tx);
                })
                .ok();
            (Some(audio_rx), handle)
        } else {
            (None, None)
        };

        Ok(Self {
            cancel,
            frames: frame_rx,
            audio,
            worker: Some(worker),
            audio_worker,
            tmp_path,
            frame_accumulator: Duration::ZERO,
            received_any_frame: false,
            eof: false,
        })
    }

    fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Drain any buffered frame so a blocked `sync_channel::send` unblocks immediately.
        while self.frames.try_recv().is_ok() {}
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_worker.take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.tmp_path);
    }
}

impl Drop for FfmpegSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn kill_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn run_video_decoder(
    path: &PathBuf,
    asset: &AssetId,
    cancel: &AtomicBool,
    tx: mpsc::SyncSender<RgbaImage>,
) {
    let filter = format!(
        "scale={VIDEO_WIDTH}:{VIDEO_HEIGHT}:force_original_aspect_ratio=decrease,\
         pad={VIDEO_WIDTH}:{VIDEO_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
    );
    let mut child = match Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-vf",
            &filter,
            "-r",
            &VIDEO_FPS.to_string(),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            warn!(%asset, %err, "failed to spawn ffmpeg video decoder");
            return;
        }
    };

    let Some(mut stdout) = child.stdout.take() else {
        kill_child(&mut child);
        return;
    };

    let mut frame_count: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_child(&mut child);
            return;
        }
        let mut buf = vec![0u8; FRAME_BYTES];
        let mut read = 0;
        while read < FRAME_BYTES {
            match stdout.read(&mut buf[read..]) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    warn!(%asset, %err, "ffmpeg stdout read error");
                    kill_child(&mut child);
                    return;
                }
            }
        }
        if read < FRAME_BYTES {
            break;
        }
        let Ok(img) = RgbaImage::new(VIDEO_WIDTH, VIDEO_HEIGHT, buf) else {
            break;
        };
        frame_count += 1;
        if tx.send(img).is_err() || cancel.load(Ordering::Relaxed) {
            kill_child(&mut child);
            return;
        }
    }
    let _ = child.wait();
    debug!(%asset, frames = frame_count, "ffmpeg video decoder finished");
}

fn run_audio_decoder(
    path: &PathBuf,
    asset: &AssetId,
    sample_rate: u32,
    cancel: &AtomicBool,
    tx: mpsc::SyncSender<Arc<[f32]>>,
) {
    let mut child = match Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-vn",
            "-map",
            "0:a:0",
            "-f",
            "f32le",
            "-ac",
            "2",
            "-ar",
            &sample_rate.to_string(),
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };

    let Some(mut stdout) = child.stdout.take() else {
        kill_child(&mut child);
        return;
    };

    // Cap embedded audio decode at 64 MiB (~8.5 min stereo 48kHz f32) for safety.
    const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 32 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_child(&mut child);
            return;
        }
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_AUDIO_BYTES.saturating_sub(raw.len()));
                raw.extend_from_slice(&chunk[..take]);
                if raw.len() >= MAX_AUDIO_BYTES {
                    kill_child(&mut child);
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                kill_child(&mut child);
                return;
            }
        }
    }
    let _ = child.wait();
    if raw.len() < 8 || cancel.load(Ordering::Relaxed) {
        debug!(%asset, "movie has no embedded audio track (expected for OP)");
        return;
    }
    let samples: Vec<f32> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f32::from_le_bytes(b))
        .collect();
    debug!(%asset, samples = samples.len(), "decoded embedded movie audio");
    let _ = tx.send(Arc::from(samples));
}

fn check_ffmpeg_sync() -> Option<String> {
    Command::new("ffmpeg")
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
        })
}

pub struct MovieBridge {
    state: MovieState,
    timeout: Duration,
    ffmpeg: Arc<OnceLock<Option<String>>>,
    session: Option<FfmpegSession>,
    latest_frame: Option<RgbaImage>,
    frame_dirty: bool,
    pending_audio: Option<(AssetId, Arc<[f32]>)>,
}

impl std::fmt::Debug for MovieBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MovieBridge")
            .field("state", &self.state)
            .field("timeout", &self.timeout)
            .field("has_session", &self.session.is_some())
            .field("has_frame", &self.latest_frame.is_some())
            .finish()
    }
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
            session: None,
            latest_frame: None,
            frame_dirty: false,
            pending_audio: None,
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

    /// True if an active `ffmpeg` decode session is running (vs timed placeholder).
    pub fn is_decoding(&self) -> bool {
        self.session.is_some()
    }

    /// Result of `ffmpeg -version` probe (`None` if not yet probed).
    pub fn ffmpeg_probe(&self) -> Option<Option<&str>> {
        self.ffmpeg.get().map(|v| v.as_deref())
    }

    fn has_ffmpeg(&self) -> bool {
        self.ffmpeg.get_or_init(check_ffmpeg_sync).is_some()
    }

    /// Returns the newest decoded RGBA frame when a new frame arrived since the last call.
    pub fn take_video_frame(&mut self) -> Option<RgbaImage> {
        if self.frame_dirty {
            self.frame_dirty = false;
            self.latest_frame.clone()
        } else {
            None
        }
    }

    /// Most recently decoded RGBA frame, if any.
    pub fn current_video_frame(&self) -> Option<&RgbaImage> {
        self.latest_frame.as_ref()
    }

    /// Takes newly decoded embedded movie audio once (consumed by `MediaPlayer`).
    pub(crate) fn take_decoded_audio(&mut self) -> Option<(AssetId, Arc<[f32]>)> {
        self.pending_audio.take()
    }

    /// Starts timed placeholder playback (no asset bytes).
    pub fn play(&mut self, asset: AssetId) {
        self.clear_session();
        if let Some(prev) = self.current() {
            warn!(previous = %prev, next = %asset, "movie replaced before finishing");
        }
        info!(movie = %asset, timeout_ms = self.timeout.as_millis() as u64, "movie requested (timed placeholder, skippable)");
        self.state = MovieState::Playing {
            asset,
            elapsed: Duration::ZERO,
        };
    }

    /// Starts real `ffmpeg` decoding from `source` when bytes and `ffmpeg` are available;
    /// otherwise falls back gracefully to [`Self::play`].
    pub fn play_from_source(
        &mut self,
        asset: AssetId,
        source: &dyn AssetSource,
        audio_sample_rate: Option<u32>,
    ) {
        self.clear_session();
        let bytes = match source.read_bytes(&asset) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                warn!(%asset, "movie asset is empty; falling back to placeholder");
                return self.play(asset);
            }
            Err(err) => {
                warn!(%asset, %err, "movie asset unavailable; falling back to placeholder");
                return self.play(asset);
            }
        };
        if !self.has_ffmpeg() {
            warn!(%asset, "ffmpeg not found on PATH; falling back to placeholder");
            return self.play(asset);
        }
        match FfmpegSession::spawn(bytes, asset.clone(), audio_sample_rate) {
            Ok(session) => {
                info!(movie = %asset, "starting ffmpeg H.264/MP4 playback");
                self.session = Some(session);
                self.state = MovieState::Playing {
                    asset,
                    elapsed: Duration::ZERO,
                };
            }
            Err(err) => {
                warn!(%asset, %err, "ffmpeg session init failed; falling back to placeholder");
                self.play(asset);
            }
        }
    }

    /// Starts `asset` unless it is already the active movie (e.g. after a save load).
    pub fn ensure_playing(&mut self, asset: &AssetId) {
        if self.current() != Some(asset) {
            self.play(asset.clone());
        }
    }

    pub fn ensure_playing_from_source(
        &mut self,
        asset: &AssetId,
        source: &dyn AssetSource,
        audio_sample_rate: Option<u32>,
    ) {
        if self.current() != Some(asset) {
            self.play_from_source(asset.clone(), source, audio_sample_rate);
        }
    }

    fn clear_session(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.shutdown();
        }
        self.latest_frame = None;
        self.frame_dirty = false;
        self.pending_audio = None;
    }

    /// Stops without emitting `MovieFinished` (the VM asked for it).
    pub fn stop(&mut self) {
        self.clear_session();
        self.state = MovieState::Idle;
    }

    /// User skip: finishes immediately.
    pub fn skip(&mut self) -> Option<InputEvent> {
        self.clear_session();
        match std::mem::replace(&mut self.state, MovieState::Idle) {
            MovieState::Playing { asset, .. } => {
                info!(movie = %asset, "movie skipped");
                Some(InputEvent::MovieFinished(asset))
            }
            MovieState::Idle => None,
        }
    }

    /// Advances playback; emits `MovieFinished` exactly once when video ends (or placeholder times out).
    pub fn update(&mut self, dt: Duration) -> Option<InputEvent> {
        let asset = match &mut self.state {
            MovieState::Playing { asset, elapsed } => {
                *elapsed += dt;
                asset.clone()
            }
            MovieState::Idle => return None,
        };

        if let Some(session) = &mut self.session {
            // Check for embedded audio once.
            if let Some(rx) = &session.audio {
                match rx.try_recv() {
                    Ok(pcm) => {
                        self.pending_audio = Some((asset.clone(), pcm));
                        session.audio = None;
                    }
                    Err(TryRecvError::Disconnected) => {
                        session.audio = None;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }

            session.frame_accumulator += dt;
            // Pull first frame as soon as ready; subsequent frames pace at 30 fps.
            while !session.eof
                && (!session.received_any_frame || session.frame_accumulator >= FRAME_INTERVAL)
            {
                match session.frames.try_recv() {
                    Ok(frame) => {
                        if session.received_any_frame {
                            session.frame_accumulator =
                                session.frame_accumulator.saturating_sub(FRAME_INTERVAL);
                        } else {
                            session.frame_accumulator = Duration::ZERO;
                        }
                        session.received_any_frame = true;
                        self.latest_frame = Some(frame);
                        self.frame_dirty = true;
                    }
                    Err(TryRecvError::Empty) => {
                        // Clamp accumulator while waiting on ffmpeg startup/seek so we don't fast-forward.
                        if session.frame_accumulator > FRAME_INTERVAL * 2 {
                            session.frame_accumulator = FRAME_INTERVAL;
                        }
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        session.eof = true;
                        break;
                    }
                }
            }

            if session.eof {
                let received = session.received_any_frame;
                self.clear_session();
                self.state = MovieState::Idle;
                info!(movie = %asset, decoded_frames = received, "ffmpeg movie finished");
                return Some(InputEvent::MovieFinished(asset));
            }
            return None;
        }

        // Timed placeholder fallback.
        let elapsed = match &self.state {
            MovieState::Playing { elapsed, .. } => *elapsed,
            MovieState::Idle => return None,
        };
        if elapsed >= self.timeout {
            self.state = MovieState::Idle;
            info!(movie = %asset, "movie placeholder finished");
            return Some(InputEvent::MovieFinished(asset));
        }
        None
    }
}

impl Drop for MovieBridge {
    fn drop(&mut self) {
        self.clear_session();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_core::AssetError;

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

    #[test]
    fn missing_movie_asset_falls_back_to_placeholder() {
        struct Empty;
        impl AssetSource for Empty {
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
        let mut m = MovieBridge::new(Duration::from_millis(80));
        m.play_from_source(op(), &Empty, None);
        assert!(m.is_playing());
        assert!(!m.is_decoding());
        assert_eq!(
            m.update(Duration::from_millis(100)),
            Some(InputEvent::MovieFinished(op()))
        );
    }

    #[test]
    #[ignore = "requires local Steam 1.1 data00400.hfa and ffmpeg"]
    fn decodes_real_steam_logo_mp4() {
        use std::io::Seek;
        let path = std::path::Path::new("/Users/sober/Games/WITCH ON THE HOLY NIGHT/data00400.hfa");
        if !path.is_file() {
            return;
        }
        let mut f = std::fs::File::open(path).unwrap();
        let mut hdr = [0u8; 16];
        f.read_exact(&mut hdr).unwrap();
        let count = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
        let mut rec = [0u8; 128];
        f.read_exact(&mut rec).unwrap();
        let off = u32::from_le_bytes(rec[96..100].try_into().unwrap()) as u64;
        let sz = u32::from_le_bytes(rec[100..104].try_into().unwrap()) as usize;
        let base = 16 + (count as u64) * 128;
        f.seek(std::io::SeekFrom::Start(base + off)).unwrap();
        let mut bytes = vec![0u8; sz];
        f.read_exact(&mut bytes).unwrap();

        struct SingleMp4(Arc<[u8]>);
        impl AssetSource for SingleMp4 {
            fn read_bytes(&self, _: &AssetId) -> Result<Arc<[u8]>, AssetError> {
                Ok(Arc::clone(&self.0))
            }
            fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
                Err(AssetError::NotFound(id.0.clone()))
            }
            fn exists(&self, _: &AssetId) -> bool {
                true
            }
        }

        let src = SingleMp4(Arc::from(bytes));
        let mut m = MovieBridge::new(Duration::from_secs(5));
        let id = AssetId::new("logo.mp4");
        m.play_from_source(id.clone(), &src, Some(48_000));
        assert!(m.is_decoding(), "ffmpeg session started");

        let mut decoded = 0;
        let mut got_audio = false;
        for _ in 0..120 {
            std::thread::sleep(Duration::from_millis(16));
            let _ = m.update(Duration::from_millis(34));
            if m.take_video_frame().is_some() {
                decoded += 1;
            }
            if m.take_decoded_audio().is_some() {
                got_audio = true;
            }
            if decoded >= 5 && got_audio {
                break;
            }
        }
        assert!(decoded >= 5, "decoded {decoded} real logo.mp4 frames");
        assert!(got_audio, "decoded embedded AAC audio from logo.mp4");
        assert_eq!(m.skip(), Some(InputEvent::MovieFinished(id)));
    }
}
