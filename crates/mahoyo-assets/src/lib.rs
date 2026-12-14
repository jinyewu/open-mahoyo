//! Read-only Steam HFA index and original, procedurally drawn demo textures.
mod image;
mod steam11;
mod synthetic;
mod tiles;
pub use steam11::ImageGeometry;
#[cfg(test)]
mod tests;

use mahoyo_core::{
    AssetError, AssetId, AssetSlice, AssetSource, FontAtlasData, InspectionReport, Language,
    RgbaImage,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
pub use synthetic::SyntheticAssetSource;

pub const STEAM11_EXE_SHA256: &str =
    "7a718cfca3fccafd9d7984e41206473a6152098d6e0f7374c52abf1581b6ad9a";

fn io_error(e: io::Error) -> AssetError {
    AssetError::Io(e.to_string())
}
fn decode_error(e: impl std::fmt::Display) -> AssetError {
    AssetError::Decode(e.to_string())
}
fn key(s: &str) -> String {
    s.replace('\\', "/").to_ascii_lowercase()
}

#[derive(Debug)]
struct Entry {
    name: String,
    path: Arc<Path>,
    offset: u64,
    size: usize,
}

impl Entry {
    fn read(&self) -> Result<Vec<u8>, AssetError> {
        let mut file = File::open(&self.path).map_err(io_error)?;
        file.seek(SeekFrom::Start(self.offset)).map_err(io_error)?;
        let mut bytes = vec![0; self.size];
        file.read_exact(&mut bytes).map_err(io_error)?;
        Ok(bytes)
    }

    fn decoded(&self) -> Result<Vec<u8>, AssetError> {
        let data = self.read()?;
        if hunex_lenzu::is_lenzu(&data) {
            hunex_lenzu::decompress(&data).map_err(decode_error)
        } else {
            Ok(data)
        }
    }
}

fn index_hfa(path: &Path) -> Result<Vec<Entry>, AssetError> {
    let mut file = File::open(path).map_err(io_error)?;
    let len = file.metadata().map_err(io_error)?.len() as usize;
    let mut table = vec![0; 16];
    file.read_exact(&mut table).map_err(io_error)?;
    let start = hunex_hfa::table_len(&table).map_err(decode_error)?;
    if start > len {
        return Err(decode_error("truncated HFA table"));
    }
    table.resize(start, 0);
    file.read_exact(&mut table[16..]).map_err(io_error)?;
    let toc = hunex_hfa::read_toc(&table, len - start).map_err(decode_error)?;
    let path: Arc<Path> = path.into();
    Ok(toc
        .into_iter()
        .map(|item| Entry {
            name: key(&item.name),
            path: path.clone(),
            offset: (start + item.offset) as u64,
            size: item.size,
        })
        .collect())
}

fn scan(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for child in fs::read_dir(dir)? {
        let child = child?;
        let kind = child.file_type()?;
        if kind.is_dir() {
            scan(&child.path(), files)?;
        } else if kind.is_file() {
            let name = child.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "woh.exe" || name.ends_with(".hfa") || name.ends_with(".mp4") {
                files.push(child.path());
            }
        }
    }
    Ok(())
}

fn text_language(name: &str) -> Option<Language> {
    let stem = name.strip_suffix(".ctd")?;
    Language::all()
        .into_iter()
        .find(|lang| stem.ends_with(lang.hunex_suffix()))
}

#[derive(Debug)]
struct Dictionary {
    entry: usize,
    text: OnceLock<hunex_ctd::Text>,
}

#[derive(Debug)]
pub struct SteamAssetSource {
    root: PathBuf,
    entries: Vec<Entry>,
    names: HashMap<String, usize>,
    dictionaries: HashMap<Language, Dictionary>,
    movies: HashMap<String, PathBuf>,
    exe_sha256: Option<String>,
    hfa_count: usize,
    metadata: steam11::Metadata,
}

impl SteamAssetSource {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, AssetError> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(AssetError::InvalidGameDir(root.display().to_string()));
        }
        let mut files = Vec::new();
        scan(&root, &mut files).map_err(io_error)?;
        files.sort();
        let mut entries = Vec::new();
        let mut names = HashMap::new();
        let mut dictionaries = HashMap::new();
        let mut movies = HashMap::new();
        let mut exe_sha256 = None;
        let mut hfa_count = 0;
        let mut metadata = steam11::Metadata::default();
        for path in files {
            let name = key(&path.file_name().unwrap().to_string_lossy());
            if name == "woh.exe" {
                let mut hash = Sha256::new();
                io::copy(&mut File::open(&path).map_err(io_error)?, &mut hash).map_err(io_error)?;
                exe_sha256 = Some(format!("{:x}", hash.finalize()));
                if exe_sha256.as_deref() == Some(STEAM11_EXE_SHA256) {
                    metadata = steam11::Metadata::read(&path)?;
                }
            } else if name.ends_with(".mp4") {
                movies.insert(name, path);
            } else {
                let archive = key(&path.strip_prefix(&root).unwrap().to_string_lossy());
                let items = index_hfa(&path)
                    .map_err(|e| AssetError::InvalidGameDir(format!("{archive}: {e}")))?;
                hfa_count += 1;
                for item in items {
                    let index = entries.len();
                    // A duplicate remains reachable by archive-relative path.
                    names.insert(format!("{archive}/{}", item.name), index);
                    names.entry(item.name.clone()).or_insert(index);
                    if let Some(lang) = text_language(&item.name) {
                        let dict = Dictionary {
                            entry: index,
                            text: OnceLock::new(),
                        };
                        if item
                            .name
                            .ends_with(&format!("script_text_{}.ctd", lang.hunex_suffix()))
                        {
                            dictionaries.insert(lang, dict);
                        } else {
                            dictionaries.entry(lang).or_insert(dict);
                        }
                    }
                    entries.push(item);
                }
            }
        }
        Ok(Self {
            root,
            entries,
            names,
            dictionaries,
            movies,
            exe_sha256,
            hfa_count,
            metadata,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entry(&self, name: &str) -> Result<&Entry, AssetError> {
        let id = key(name);
        self.names
            .get(&id)
            .or_else(|| {
                [".hw", ".mzp", ".cbg", ".mzx", ".mzx0", ".hep"]
                    .into_iter()
                    .find_map(|ext| self.names.get(&format!("{id}{ext}")))
            })
            .map(|&i| &self.entries[i])
            .ok_or_else(|| AssetError::NotFound(name.into()))
    }

    /// Original stored bytes, including LenZu or HW headers.
    pub fn read_stored(&self, id: &AssetId) -> Result<Vec<u8>, AssetError> {
        if let Some(path) = self.movie_path(id) {
            return fs::read(path).map_err(io_error);
        }
        self.entry(id.as_str())?.read()
    }

    /// Loose movies may be streamed directly by the host.
    pub fn movie_path(&self, id: &AssetId) -> Option<&Path> {
        self.movies.get(&key(id.as_str())).map(PathBuf::as_path)
    }

    pub fn load_script(&self, name: &str) -> Result<hunex_chs::Script, AssetError> {
        hunex_chs::Script::parse(&self.entry(name)?.decoded()?).map_err(decode_error)
    }

    pub fn load_text(&self, language: Language) -> Result<&hunex_ctd::Text, AssetError> {
        let dict = self.dictionaries.get(&language).ok_or_else(|| {
            AssetError::NotFound(format!("script_text_{}.ctd", language.hunex_suffix()))
        })?;
        if let Some(text) = dict.text.get() {
            return Ok(text);
        }
        let text =
            hunex_ctd::Text::from_bytes(&self.entries[dict.entry].read()?).map_err(decode_error)?;
        Ok(dict.text.get_or_init(|| text))
    }

    pub fn lookup_text(&self, language: Language, id: &str) -> Result<&str, AssetError> {
        self.load_text(language)?
            .lookup(id)
            .ok_or_else(|| AssetError::NotFound(format!("{language} {id}")))
    }

    pub fn load_font_atlas(
        &self,
        table: &AssetId,
        atlas: &AssetId,
        page: u32,
    ) -> Result<FontAtlasData, AssetError> {
        let table = hunex_ccit::Table::parse(&self.entry(table.as_str())?.decoded()?)
            .map_err(decode_error)?;
        image::font_page(&table, self.load_image(atlas)?, page)
    }

    pub fn inspect(&self) -> InspectionReport {
        let mut report = InspectionReport {
            game_root: self.root.display().to_string(),
            exe_found: self.exe_sha256.is_some(),
            exe_sha256: self.exe_sha256.clone(),
            exe_matches_steam11: self.exe_sha256.as_deref() == Some(STEAM11_EXE_SHA256),
            hfa_count: self.hfa_count,
            total_entries: self.entries.len(),
            chs_parsed: 0,
            chs_failed: 0,
            languages_detected: Language::all()
                .into_iter()
                .filter(|lang| {
                    self.dictionaries.contains_key(lang)
                        || self.entries.iter().any(|entry| {
                            entry
                                .name
                                .split(['_', '.', '-', '/'])
                                .any(|part| part == lang.hunex_suffix())
                        })
                })
                .collect(),
            sample_entries: self
                .entries
                .iter()
                .take(12)
                .map(|e| e.name.clone())
                .collect(),
            notes: Vec::new(),
        };
        if report.exe_found && !report.exe_matches_steam11 {
            report
                .notes
                .push("WoH.exe SHA-256 differs from Steam 1.1".into());
        }
        for entry in self.entries.iter().filter(|e| e.name.ends_with(".chs")) {
            match entry
                .decoded()
                .and_then(|bytes| hunex_chs::Script::parse(&bytes).map_err(decode_error))
            {
                Ok(_) => report.chs_parsed += 1,
                Err(error) => {
                    report.chs_failed += 1;
                    report.notes.push(format!("{}: {error}", entry.name));
                }
            }
        }
        report
    }

    pub fn first_image_asset(&self) -> Option<AssetId> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| image::is_image(&e.name))
            .map(|(i, e)| {
                if self.names.get(&e.name) == Some(&i) {
                    AssetId::new(&e.name)
                } else {
                    AssetId::new(format!(
                        "{}/{}",
                        key(&e.path.strip_prefix(&self.root).unwrap().to_string_lossy()),
                        e.name
                    ))
                }
            })
            .find(|id| self.load_image(id).is_ok())
    }

    pub fn script_names(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .map(|e| e.name.as_str())
            .filter(|name| name.ends_with(".chs"))
    }

    pub fn first_script_name(&self) -> Option<String> {
        self.script_names().next().map(str::to_owned)
    }

    pub fn music_id(&self, slot: i32) -> Result<AssetId, AssetError> {
        self.metadata
            .music
            .get(&slot)
            .cloned()
            .ok_or_else(|| AssetError::NotFound(format!("BGM slot {slot}")))
    }

    pub fn audio_id(&self, name: &str) -> Result<AssetId, AssetError> {
        let name = key(name);
        let id = if name.ends_with(".hw") || name.ends_with(".ogg") {
            name
        } else {
            format!("{name}.hw")
        };
        self.entry(&id).map(|e| AssetId::new(&e.name))
    }

    /// Read only the MZP header, never decompress pixels on the VM thread.
    pub fn image_geometry(&self, id: &AssetId) -> Result<ImageGeometry, AssetError> {
        let entry = self.entry(id.as_str())?;
        let layout = self.metadata.images.get(&entry.name);
        let image = match layout.and_then(|l| l.primary.as_ref()) {
            Some(primary) => self.entry(primary)?,
            None => entry,
        };
        if !image.name.ends_with(".mzp") || image.size < 12 {
            return Err(decode_error("no MZP layout"));
        }
        let mut file = File::open(&image.path).map_err(io_error)?;
        file.seek(SeekFrom::Start(image.offset)).map_err(io_error)?;
        let mut header = [0; 8];
        file.read_exact(&mut header).map_err(io_error)?;
        let skip = 8 * u16::from_le_bytes([header[6], header[7]]) as usize;
        if !header.starts_with(hunex_mzp::MAGIC) || skip + 24 > image.size {
            return Err(decode_error("invalid MZP header"));
        }
        file.seek(SeekFrom::Current(skip as i64))
            .map_err(io_error)?;
        let mut descriptor = [0; 16];
        file.read_exact(&mut descriptor).map_err(io_error)?;
        let mut canvas = tiles::Grid::parse(&descriptor)?.canvas();
        let extent = layout.map_or(canvas, |l| l.size);
        // Do not split tall, full-body character art into quarters.
        let stacked = layout.is_some() && canvas[1] >= extent[1] * 4;
        if stacked {
            canvas[1] /= 4;
        }
        Ok(ImageGeometry {
            canvas,
            extent,
            stacked,
        })
    }

    /// Resolve an extensionless STCH resource name.
    pub fn image_id(&self, name: &str) -> Result<AssetId, AssetError> {
        let name = key(name);
        ["", ".mzp", ".cbg", ".mzx", ".mzx0", ".hep"]
            .into_iter()
            .map(|ext| format!("{name}{ext}"))
            .find(|id| self.names.contains_key(id))
            .map(AssetId::new)
            .ok_or(AssetError::NotFound(name))
    }
}

impl AssetSource for SteamAssetSource {
    fn open_slice(&self, id: &AssetId) -> Option<AssetSlice> {
        if let Some(path) = self.movie_path(id) {
            return Some(AssetSlice {
                path: path.to_owned(),
                offset: 0,
                len: path.metadata().ok()?.len(),
            });
        }
        let entry = self.entry(id.as_str()).ok()?;
        // Only expose bytes the host can use without LenZu expansion or HW extraction.
        if entry.name.ends_with(".hw") {
            return None;
        }
        let mut file = File::open(&entry.path).ok()?;
        let len = entry.size as u64;
        if entry.offset.checked_add(len)? > file.metadata().ok()?.len() {
            return None;
        }
        let mut prefix = [0; hunex_lenzu::MAGIC.len()];
        if entry.size >= prefix.len() {
            file.seek(SeekFrom::Start(entry.offset)).ok()?;
            file.read_exact(&mut prefix).ok()?;
            if hunex_lenzu::is_lenzu(&prefix) {
                return None;
            }
        }
        Some(AssetSlice {
            path: entry.path.to_path_buf(),
            offset: entry.offset,
            len,
        })
    }

    /// Transparently expands LenZu and strips HW to yield playable Ogg Vorbis.
    fn read_bytes(&self, id: &AssetId) -> Result<Arc<[u8]>, AssetError> {
        if let Some(path) = self.movie_path(id) {
            return fs::read(path).map(Into::into).map_err(io_error);
        }
        let entry = self.entry(id.as_str())?;
        let bytes = entry.decoded()?;
        if entry.name.ends_with(".hw") {
            return Ok(extract_hw_payload(&bytes)?.into());
        }
        Ok(bytes.into())
    }

    fn load_image(&self, id: &AssetId) -> Result<RgbaImage, AssetError> {
        let image_id = self.image_id(id.as_str())?;
        let entry = self.entry(image_id.as_str())?;
        let patch =
            image::decode(&entry.decoded()?).map_err(|err| decode_error(format!("{id}: {err}")))?;
        if let Some(primary) = self
            .metadata
            .images
            .get(&entry.name)
            .and_then(|l| l.primary.as_ref())
        {
            let mut base = image::decode(&self.entry(primary)?.decoded()?)
                .map_err(|err| decode_error(format!("{primary}: {err}")))?;
            image::apply_patch(&mut base, &patch);
            return Ok(base);
        }
        Ok(patch)
    }

    fn exists(&self, id: &AssetId) -> bool {
        let name = key(id.as_str());
        self.entry(&name).is_ok() || self.movies.contains_key(&name)
    }
}

/// Extracts the raw Ogg Vorbis payload from a HuneX `.hw` container.
///
/// Steam 1.1 looping BGM tracks store loop metadata at `0x18..0x24` (`loop_flag = 1`,
/// `loop_start`, `loop_end`), which `hunex_hw::Hw::parse` rejects as non-zero padding.
fn extract_hw_payload(bytes: &[u8]) -> Result<&[u8], AssetError> {
    const HEADER_SIZE: usize = 0x40;
    if bytes.len() < HEADER_SIZE {
        return Err(decode_error(format!(
            "hw file truncated at 0x{:x}",
            bytes.len()
        )));
    }
    let header_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if header_len != HEADER_SIZE {
        return Err(decode_error(format!(
            "hw header length is 0x{header_len:x}, expected 0x40"
        )));
    }
    if &bytes[4..8] != b"hw  " {
        return Err(decode_error("hw tag is not `hw  `"));
    }
    let stored_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let payload = &bytes[HEADER_SIZE..];
    if stored_len != payload.len() {
        return Err(decode_error(format!(
            "hw payload length is {stored_len}, actual {}",
            payload.len()
        )));
    }
    if !payload.starts_with(b"OggS") {
        return Err(decode_error("hw payload does not start with OggS"));
    }
    Ok(payload)
}
