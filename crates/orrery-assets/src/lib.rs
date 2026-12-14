//! Steam 1.1 HFA streaming asset source, HuneX decoders, and synthetic fixtures.
//! Owned by Codex. Do not break the public entrypoints below (used by `orrery-app`).

use orrery_core::{AssetError, AssetId, AssetSource, InspectionReport, Language, RgbaImage};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const STEAM11_EXE_SHA256: &str =
    "7a718cfca3fccafd9d7984e41206473a6152098d6e0f7374c52abf1581b6ad9a";

#[derive(Debug, Default)]
pub struct SyntheticAssetSource;

impl SyntheticAssetSource {
    pub fn new() -> Self {
        Self
    }
}

impl AssetSource for SyntheticAssetSource {
    fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
        Err(AssetError::NotFound(id.0.clone()))
    }

    fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
        Err(AssetError::NotFound(id.0.clone()))
    }

    fn exists(&self, _id: &AssetId) -> bool {
        false
    }
}

#[derive(Debug)]
pub struct SteamAssetSource {
    root: PathBuf,
}

impl SteamAssetSource {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, AssetError> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(AssetError::InvalidGameDir(root.display().to_string()));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn inspect(&self) -> InspectionReport {
        InspectionReport {
            game_root: self.root.display().to_string(),
            exe_found: false,
            exe_sha256: None,
            exe_matches_steam11: false,
            hfa_count: 0,
            total_entries: 0,
            chs_parsed: 0,
            chs_failed: 0,
            languages_detected: vec![Language::Ja],
            sample_entries: Vec::new(),
            notes: vec!["stub".into()],
        }
    }

    pub fn first_image_asset(&self) -> Option<AssetId> {
        None
    }

    pub fn first_script_name(&self) -> Option<String> {
        None
    }
}

impl AssetSource for SteamAssetSource {
    fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
        Err(AssetError::NotFound(id.0.clone()))
    }

    fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
        Err(AssetError::NotFound(id.0.clone()))
    }

    fn exists(&self, _id: &AssetId) -> bool {
        false
    }
}
