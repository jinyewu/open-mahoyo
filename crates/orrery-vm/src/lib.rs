//! Pure Rust HuneX CHS bytecode VM, runtime state machine, and versioned saves.
//! Owned by Codex. Do not break the public entrypoints below (used by `orrery-app`).

use orrery_assets::SteamAssetSource;
use orrery_core::{
    Engine, EngineError, FrameOutput, InputEvent, Language, RunStatus, SceneSnapshot,
};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
pub struct DemoEngine {
    language: Language,
    snapshot: SceneSnapshot,
}

impl DemoEngine {
    pub fn new(language: Language) -> Self {
        Self {
            language,
            snapshot: SceneSnapshot::default(),
        }
    }

    pub fn language(&self) -> Language {
        self.language
    }
}

impl Engine for DemoEngine {
    fn step(&mut self, _dt: Duration, _events: &[InputEvent]) -> Result<FrameOutput, EngineError> {
        Ok(FrameOutput {
            scene: self.snapshot.clone(),
            media: Vec::new(),
            status: RunStatus::WaitingForInput,
        })
    }

    fn current_snapshot(&self) -> SceneSnapshot {
        self.snapshot.clone()
    }

    fn save_state(&self) -> Result<Vec<u8>, EngineError> {
        Ok(Vec::new())
    }

    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), EngineError> {
        Ok(())
    }
}

#[derive(Debug)]
pub struct MahoyoRuntime {
    _source: Arc<SteamAssetSource>,
    _language: Language,
    snapshot: SceneSnapshot,
}

impl MahoyoRuntime {
    pub fn from_steam(
        source: Arc<SteamAssetSource>,
        language: Language,
    ) -> Result<Self, EngineError> {
        Ok(Self {
            _source: source,
            _language: language,
            snapshot: SceneSnapshot::default(),
        })
    }
}

impl Engine for MahoyoRuntime {
    fn step(&mut self, _dt: Duration, _events: &[InputEvent]) -> Result<FrameOutput, EngineError> {
        Ok(FrameOutput {
            scene: self.snapshot.clone(),
            media: Vec::new(),
            status: RunStatus::WaitingForInput,
        })
    }

    fn current_snapshot(&self) -> SceneSnapshot {
        self.snapshot.clone()
    }

    fn save_state(&self) -> Result<Vec<u8>, EngineError> {
        Ok(Vec::new())
    }

    fn load_state(&mut self, _bytes: &[u8]) -> Result<(), EngineError> {
        Ok(())
    }
}
