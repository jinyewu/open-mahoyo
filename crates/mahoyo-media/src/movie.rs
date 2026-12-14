//! Zero-disk streaming video playback bridge powered by local `ffmpeg` (H.264/MP4 → RGBA frames
//! + optional embedded audio track).
//!
//! When [`AssetSource::open_slice`] returns an archive byte range (e.g. `logo.mp4` or
//! `opening_zc.mp4` inside a Steam 1.1 `.hfa` archive — both have `moov` at byte 28), bytes are
//! streamed directly from the archive file into `ffmpeg -i pipe:0` in 64 KiB chunks with zero
//! temporary files and zero full-movie RAM buffering. Falls back cleanly to `read_bytes` piping,
//! and finally to a timed skippable placeholder if `ffmpeg` or the movie bytes are unavailable.

use mahoyo_core::{AssetId, AssetSlice, AssetSource, InputEvent, RgbaImage};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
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
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieState {
    Idle,
    Playing { asset: AssetId, elapsed: Duration },
}

#[derive(Clone)]
enum MovieInput {
    Slice(AssetSlice),
    Bytes(Arc<[u8]>),
}

impl MovieInput {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::Slice(_) => "zero-disk HFA stream",
            Self::Bytes(_) => "in-memory pipe",
        }
    }

    /// Streams raw MP4 bytes into `writer`, aborting early if `cancel` is set or the pipe closes.
    fn feed_into(&self, mut writer: impl Write, cancel: &AtomicBool) {
        match self {
            Self::Slice(slice) => {
                let Ok(mut file) = File::open(&slice.path) else {
                    return;
                };
                if file.seek(SeekFrom::Start(slice.offset)).is_err() {
                    return;
                }
                let mut remaining = slice.len;
                let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
                while remaining > 0 && !cancel.load(Ordering::Relaxed) {
                    let want = (remaining as usize).min(buf.len());
                    match file.read(&mut buf[..want]) {
                        Ok(0) => break,
                        Ok(n) => {
                            if writer.write_all(&buf[..n]).is_err() {
                                break;
                            }
                            remaining -= n as u64;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            Self::Bytes(bytes) => {
                for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
                    if cancel.load(Ordering::Relaxed) || writer.write_all(chunk).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = writer.flush();
    }
}

/// Active background `ffmpeg` streaming decoder session.
struct FfmpegSession {
    cancel: Arc<AtomicBool>,
    frames: Option<Receiver<RgbaImage>>,
    /// Receives decoded stereo `f32` PCM once if the MP4 has an embedded audio stream.
    audio: Option<Receiver<Arc<[f32]>>>,
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Arc<Mutex<Option<Child>>>,
    worker: Option<JoinHandle<()>>,
    audio_worker: Option<JoinHandle<()>>,
    frame_accumulator: Duration,
    received_any_frame: bool,
    eof: bool,
}

impl FfmpegSession {
    fn spawn(
        input: MovieInput,
        asset: AssetId,
        audio_sample_rate: Option<u32>,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (frame_tx, frame_rx) = mpsc::sync_channel::<RgbaImage>(4);
        let video_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let audio_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let video_input = input.clone();
        let video_cancel = Arc::clone(&cancel);
        let video_asset = asset.clone();
        let video_slot = Arc::clone(&video_child);
        let worker = std::thread::Builder::new()
            .name("open-mahoyo-movie-video".into())
            .spawn(move || {
                run_video_decoder(
                    video_input,
                    &video_asset,
                    &video_cancel,
                    video_slot,
                    frame_tx,
                );
            })
            .map_err(|e| format!("spawn video worker: {e}"))?;

        let (audio, audio_worker) = if let Some(rate) = audio_sample_rate {
            let (audio_tx, audio_rx) = mpsc::sync_channel::<Arc<[f32]>>(1);
            let audio_cancel = Arc::clone(&cancel);
            let audio_slot = Arc::clone(&audio_child);
            let handle = std::thread::Builder::new()
                .name("open-mahoyo-movie-audio".into())
                .spawn(move || {
                    run_audio_decoder(input, &asset, rate, &audio_cancel, audio_slot, audio_tx);
                })
                .ok();
            (Some(audio_rx), handle)
        } else {
            (None, None)
        };

        Ok(Self {
            cancel,
            frames: Some(frame_rx),
            audio,
            video_child,
            audio_child,
            worker: Some(worker),
            audio_worker,
            frame_accumulator: Duration::ZERO,
            received_any_frame: false,
            eof: false,
        })
    }

    fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Disconnect receivers first so any blocked `SyncSender::send` unblocks immediately.
        self.frames = None;
        self.audio = None;
        // Terminate any active/stalled ffmpeg child so `stdout.read()` and `stdin.write_all()` wake immediately.
        kill_shared_child(&self.video_child);
        kill_shared_child(&self.audio_child);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_worker.take() {
            let _ = h.join();
        }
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

fn kill_shared_child(slot: &Mutex<Option<Child>>) {
    if let Ok(mut guard) = slot.lock()
        && let Some(child) = guard.as_mut()
    {
        let _ = child.kill();
    }
}

fn wait_shared_child(slot: &Mutex<Option<Child>>) {
    let child = slot.lock().ok().and_then(|mut guard| guard.take());
    if let Some(mut child) = child {
        let _ = child.wait();
    }
}

fn run_video_decoder(
    input: MovieInput,
    asset: &AssetId,
    cancel: &Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    tx: mpsc::SyncSender<RgbaImage>,
) {
    let filter = format!(
        "scale={VIDEO_WIDTH}:{VIDEO_HEIGHT}:force_original_aspect_ratio=decrease,\
         pad={VIDEO_WIDTH}:{VIDEO_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
    );
    let mut child = match Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            "pipe:0",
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
        .stdin(Stdio::piped())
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

    let Some(stdin) = child.stdin.take() else {
        kill_child(&mut child);
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        drop(stdin);
        kill_child(&mut child);
        return;
    };
    if let Ok(mut guard) = child_slot.lock() {
        *guard = Some(child);
    }
    if cancel.load(Ordering::Relaxed) {
        drop(stdin);
        drop(stdout);
        kill_shared_child(&child_slot);
        wait_shared_child(&child_slot);
        return;
    }

    let feeder_cancel = Arc::clone(cancel);
    let feeder = std::thread::Builder::new()
        .name("open-mahoyo-movie-feed".into())
        .spawn(move || {
            input.feed_into(stdin, &feeder_cancel);
        })
        .ok();

    let mut frame_count: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_shared_child(&child_slot);
            break;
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
                    kill_shared_child(&child_slot);
                    read = 0;
                    break;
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
            kill_shared_child(&child_slot);
            break;
        }
    }
    drop(stdout);
    wait_shared_child(&child_slot);
    if let Some(h) = feeder {
        let _ = h.join();
    }
    debug!(%asset, frames = frame_count, "ffmpeg video decoder finished");
}

fn run_audio_decoder(
    input: MovieInput,
    asset: &AssetId,
    sample_rate: u32,
    cancel: &Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    tx: mpsc::SyncSender<Arc<[f32]>>,
) {
    let mut child = match Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            "pipe:0",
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return,
    };

    let Some(stdin) = child.stdin.take() else {
        kill_child(&mut child);
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        drop(stdin);
        kill_child(&mut child);
        return;
    };
    if let Ok(mut guard) = child_slot.lock() {
        *guard = Some(child);
    }
    if cancel.load(Ordering::Relaxed) {
        drop(stdin);
        drop(stdout);
        kill_shared_child(&child_slot);
        wait_shared_child(&child_slot);
        return;
    }

    let feeder_cancel = Arc::clone(cancel);
    let feeder = std::thread::Builder::new()
        .name("open-mahoyo-movie-af".into())
        .spawn(move || {
            input.feed_into(stdin, &feeder_cancel);
        })
        .ok();

    const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 32 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_shared_child(&child_slot);
            break;
        }
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_AUDIO_BYTES.saturating_sub(raw.len()));
                raw.extend_from_slice(&chunk[..take]);
                if raw.len() >= MAX_AUDIO_BYTES {
                    kill_shared_child(&child_slot);
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                kill_shared_child(&child_slot);
                break;
            }
        }
    }
    drop(stdout);
    wait_shared_child(&child_slot);
    if let Some(h) = feeder {
        let _ = h.join();
    }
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

    /// Starts real `ffmpeg` streaming from `source` (`open_slice` zero-disk first, else
    /// `read_bytes`), falling back gracefully to [`Self::play`].
    pub fn play_from_source(
        &mut self,
        asset: AssetId,
        source: &dyn AssetSource,
        audio_sample_rate: Option<u32>,
    ) {
        self.clear_session();
        let input = if let Some(slice) = source.open_slice(&asset)
            && slice.len > 0
        {
            MovieInput::Slice(slice)
        } else {
            match source.read_bytes(&asset) {
                Ok(b) if !b.is_empty() => MovieInput::Bytes(b),
                Ok(_) => {
                    warn!(%asset, "movie asset is empty; falling back to placeholder");
                    return self.play(asset);
                }
                Err(err) => {
                    warn!(%asset, %err, "movie asset unavailable; falling back to placeholder");
                    return self.play(asset);
                }
            }
        };
        if !self.has_ffmpeg() {
            warn!(%asset, "ffmpeg not found on PATH; falling back to placeholder");
            return self.play(asset);
        }
        let mode = input.mode_label();
        match FfmpegSession::spawn(input, asset.clone(), audio_sample_rate) {
            Ok(session) => {
                info!(movie = %asset, mode, "starting ffmpeg H.264/MP4 playback");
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
            while !session.eof
                && (!session.received_any_frame || session.frame_accumulator >= FRAME_INTERVAL)
            {
                let Some(rx) = &session.frames else {
                    session.eof = true;
                    break;
                };
                match rx.try_recv() {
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
                if received {
                    self.state = MovieState::Idle;
                    info!(movie = %asset, "ffmpeg movie finished");
                    return Some(InputEvent::MovieFinished(asset));
                }
                warn!(
                    movie = %asset,
                    timeout_ms = self.timeout.as_millis() as u64,
                    "ffmpeg decoder produced zero frames; falling back to timed placeholder"
                );
                self.state = MovieState::Playing {
                    asset,
                    elapsed: Duration::ZERO,
                };
                return None;
            }
            return None;
        }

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
    use mahoyo_core::AssetError;
    use std::path::Path;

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

    fn find_hfa_slice(hfa: &Path, target: &str) -> Option<AssetSlice> {
        let mut f = File::open(hfa).ok()?;
        let mut hdr = [0u8; 16];
        f.read_exact(&mut hdr).ok()?;
        let count = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
        let base = 16 + (count as u64) * 128;
        for _ in 0..count {
            let mut rec = [0u8; 128];
            f.read_exact(&mut rec).ok()?;
            let end = rec[..96].iter().position(|&b| b == 0).unwrap_or(96);
            let name = String::from_utf8_lossy(&rec[..end]);
            if name.eq_ignore_ascii_case(target) {
                let off = u32::from_le_bytes(rec[96..100].try_into().unwrap()) as u64;
                let sz = u32::from_le_bytes(rec[100..104].try_into().unwrap()) as u64;
                return Some(AssetSlice {
                    path: hfa.to_path_buf(),
                    offset: base + off,
                    len: sz,
                });
            }
        }
        None
    }

    struct SliceOnlySource(AssetSlice);
    impl AssetSource for SliceOnlySource {
        fn read_bytes(&self, _: &AssetId) -> Result<Arc<[u8]>, AssetError> {
            panic!("zero-disk stream must not call read_bytes");
        }
        fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
            Err(AssetError::NotFound(id.0.clone()))
        }
        fn exists(&self, _: &AssetId) -> bool {
            true
        }
        fn open_slice(&self, _: &AssetId) -> Option<AssetSlice> {
            Some(self.0.clone())
        }
    }

    #[test]
    #[ignore = "requires local Steam 1.1 data00400.hfa and ffmpeg"]
    fn decodes_real_steam_logo_mp4() {
        let path = Path::new("/Users/sober/Games/WITCH ON THE HOLY NIGHT/data00400.hfa");
        let Some(slice) = find_hfa_slice(path, "logo.mp4") else {
            return;
        };
        let src = SliceOnlySource(slice);
        let mut m = MovieBridge::new(Duration::from_secs(5));
        let id = AssetId::new("logo.mp4");
        m.play_from_source(id.clone(), &src, Some(48_000));
        assert!(
            m.is_decoding(),
            "ffmpeg session started via zero-disk slice"
        );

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

    #[test]
    #[ignore = "requires local Steam 1.1 data02900.hfa and ffmpeg"]
    fn streams_real_steam_opening_zc_zero_disk() {
        let path = Path::new("/Users/sober/Games/WITCH ON THE HOLY NIGHT/data02900.hfa");
        let Some(slice) = find_hfa_slice(path, "opening_zc.mp4") else {
            return;
        };
        let src = SliceOnlySource(slice);
        let mut m = MovieBridge::new(Duration::from_secs(5));
        let id = AssetId::new("opening_zc.mp4");
        m.play_from_source(id.clone(), &src, None);
        assert!(m.is_decoding());

        let mut decoded = 0;
        for _ in 0..120 {
            std::thread::sleep(Duration::from_millis(16));
            let _ = m.update(Duration::from_millis(34));
            if m.take_video_frame().is_some() {
                decoded += 1;
            }
            if decoded >= 5 {
                break;
            }
        }
        assert!(decoded >= 5, "streamed {decoded} opening_zc.mp4 frames");
        assert_eq!(m.skip(), Some(InputEvent::MovieFinished(id)));
    }
}
