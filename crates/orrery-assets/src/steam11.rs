//! Read-only data tables for the SHA-pinned Steam 1.1 executable.
//! Table layout references: hunex-tools MPLY, and SteamMetadata.java in
//! david419kr/mahoyo-steam-android-port. No executable code is loaded.
use super::{
    AssetError, AssetId, File, HashMap, Language, Read, Seek, SeekFrom, decode_error, io_error,
};
use std::path::Path;

#[derive(Debug, Default)]
pub(super) struct Metadata {
    pub images: HashMap<String, Layout>,
    pub music: HashMap<i32, AssetId>,
}

#[derive(Debug)]
pub(super) struct Layout {
    pub primary: Option<String>,
    pub size: [u32; 2],
}

impl Metadata {
    // Only called after verifying the SHA. Both .data and .rdata have the
    // same RVA-to-file delta in this build.
    pub fn read(path: &Path) -> Result<Self, AssetError> {
        let mut file = File::open(path).map_err(io_error)?;
        let mut table = |rva: u64, n: usize| -> Result<Vec<u8>, AssetError> {
            file.seek(SeekFrom::Start(rva - 0x1800)).map_err(io_error)?;
            let mut buf = vec![0; n];
            file.read_exact(&mut buf).map_err(io_error)?;
            Ok(buf)
        };
        const STRINGS: u64 = 0x220000;
        let names = table(STRINGS, 0x70000)?;
        let name = |pointer: &[u8], wide: bool| -> Result<String, AssetError> {
            let address = u64::from_le_bytes(pointer.try_into().unwrap());
            let index = address.wrapping_sub(0x140000000 + STRINGS) as usize;
            let bytes = names
                .get(index..)
                .ok_or_else(|| decode_error("invalid resource name pointer"))?;
            Ok(bytes
                .iter()
                .step_by(if wide { 2 } else { 1 })
                .take(96)
                .take_while(|&&b| b != 0)
                .map(|b| b.to_ascii_lowercase() as char)
                .collect())
        };
        let mut data = Self::default();
        for (slot, ptr) in table(0x5806d0, 66 * 8)?
            .as_chunks::<8>()
            .0
            .iter()
            .enumerate()
        {
            if *ptr != [0; 8] {
                data.music
                    .insert(slot as i32, AssetId::new(name(ptr, true)?));
            }
        }
        for row in table(0x2f5308, 10856 * 72)?.as_chunks::<72>().0 {
            if row[..8] == [0; 8] {
                continue;
            }
            let base = name(&row[..8], false)?;
            let (id, primary) = if row[8..16] == [0; 8] {
                (base, None)
            } else {
                (name(&row[8..16], false)?, Some(base))
            };
            let size = [36, 38].map(|i| 3 * u16::from_le_bytes([row[i], row[i + 1]]) as u32);
            data.images.insert(id, Layout { primary, size });
        }
        Ok(data)
    }
}

/// Canvas dimensions include tile padding. The stage origin uses the logical
/// layout extent, while the renderer samples a single language slice.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ImageGeometry {
    pub canvas: [u32; 2],
    pub extent: [u32; 2],
    pub stacked: bool,
}
impl ImageGeometry {
    pub fn uv_rect(self, language: Language) -> Option<[f32; 4]> {
        if !self.stacked {
            return None;
        }
        let v = match language {
            Language::Ja => 0.,
            Language::En => 0.25,
            Language::ZhHans => 0.5,
            Language::ZhHant => 0.75,
        };
        Some([0., v, 1., v + 0.25])
    }
}
