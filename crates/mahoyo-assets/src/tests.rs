use super::*;
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "open-mahoyo-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn archive(&self, name: &str, items: Vec<(&str, Vec<u8>)>) {
        let entries = items
            .into_iter()
            .map(|(name, data)| hunex_hfa::Entry::new(name.into(), Cow::Owned(data)))
            .collect();
        let bytes = hunex_hfa::Archive::new(entries).write().unwrap();
        fs::write(self.0.join(name), bytes).unwrap();
    }
    fn open(&self) -> SteamAssetSource {
        SteamAssetSource::open(&self.0).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn payload_is_read_at_request_time_and_duplicates_are_addressable() {
    let dir = Fixture::new();
    fs::create_dir(dir.0.join("data")).unwrap();
    dir.archive(
        "a.hfa",
        vec![("skip", vec![0; 123]), ("Scene", vec![1, 2, 3])],
    );
    dir.archive("data/b.HFA", vec![("scene", vec![9])]);
    let source = dir.open();
    dir.archive(
        "a.hfa",
        vec![("skip", vec![0; 123]), ("Scene", vec![4, 5, 6])],
    );
    assert_eq!(
        &*source.read_bytes(&AssetId::new("SCENE")).unwrap(),
        &[4, 5, 6]
    );
    assert_eq!(
        source
            .read_stored(&AssetId::new("data/b.hfa/scene"))
            .unwrap(),
        [9]
    );
    assert_eq!(source.inspect().total_entries, 3);
    fs::write(dir.0.join("a.hfa"), b"short").unwrap();
    assert!(matches!(
        source.read_bytes(&AssetId::new("scene")),
        Err(AssetError::Io(_))
    ));
    assert!(SteamAssetSource::open(&dir.0).is_err());
}

#[test]
fn inspect_chs_sha_and_localized_tables() {
    let dir = Fixture::new();
    fs::write(dir.0.join("WoH.exe"), b"abc").unwrap();
    let mut chs = b"HunexCompiledScriptVer1.00\0".to_vec();
    for word in [8u32, 0, 0x1b] {
        chs.extend(word.to_le_bytes());
    }
    let mut items = vec![
        ("1_0.chs", hunex_lenzu::compress(&chs)),
        ("broken.chs", vec![8]),
    ];
    for (name, word) in [
        ("script_text_ja.ctd", "月"),
        ("en.ctd", "moon"),
        ("text_zc.ctd", "蓝"),
        ("text_zt.ctd", "藍"),
    ] {
        let mut table = hunex_ctd::Text::new();
        table.push_line(word).unwrap();
        items.push((name, table.to_stored()));
    }
    dir.archive("first.hfa", items);
    let source = dir.open();
    let report = source.inspect();
    assert_eq!(
        (report.hfa_count, report.chs_parsed, report.chs_failed),
        (1, 1, 1)
    );
    assert!(report.exe_found && !report.exe_matches_steam11);
    assert_eq!(
        report.exe_sha256.unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(report.languages_detected, Language::all());
    for (language, word) in Language::all().into_iter().zip(["月", "moon", "蓝", "藍"]) {
        assert_eq!(source.lookup_text(language, "$000000").unwrap(), word);
        assert!(source.lookup_text(language, "$000001").is_err());
    }
    let name = source.first_script_name().unwrap();
    assert_eq!(source.load_script(&name).unwrap().encode(), chs);
    assert_eq!(&*source.read_bytes(&AssetId::new(name)).unwrap(), chs);
}

fn cbg() -> Vec<u8> {
    let header = hunex_cbg::Header {
        width: 96,
        height: 120,
        bits_per_pixel: 32,
        stripe_height: 60,
    };
    hunex_cbg::encode(&hunex_cbg::Image {
        header,
        rgba: [90, 71, 23, 157].repeat(96 * 120),
    })
    .unwrap()
}

#[test]
fn image_round_trips_include_standalone_tile() {
    let dir = Fixture::new();
    let rgba = [85, 148, 199, 255].repeat(512 * 256);
    let mzp = hunex_image::encode_mzp(&rgba, 512, 256, None).unwrap();
    let tile = hunex_mzp::parse(&mzp).unwrap().entries[1].to_vec();
    let hep = hunex_mzx::decompress(&tile).unwrap();
    dir.archive(
        "images.hfa",
        vec![
            ("bad.cbg", vec![0]),
            ("good.cbg", hunex_lenzu::compress(&cbg())),
            ("sky.mzp", mzp),
            ("tile.mzx", tile),
            ("tile.hep", hep),
        ],
    );
    let source = dir.open();
    let first = source.first_image_asset().unwrap();
    assert_eq!(first.as_str(), "good.cbg");
    let bg = source.load_image(&first).unwrap();
    assert_eq!(&*bg.pixels, [90, 71, 23, 157].repeat(96 * 120));
    for name in ["sky", "tile.mzx", "tile.hep"] {
        let img = source.load_image(&source.image_id(name).unwrap()).unwrap();
        assert_eq!((img.width, img.height), (512, 256));
        assert_eq!(&*img.pixels, rgba);
    }
}

#[test]
fn ccit_uses_index_cell_and_utf8_character() {
    let dir = Fixture::new();
    let table = hunex_ccit::Table::from_parts(
        vec![hunex_ccit::Record {
            code: hunex_ccit::code_of('星'),
            index: 0,
        }],
        Some(vec![hunex_ccit::Coord {
            page: 0,
            x: 73,
            y: 0,
            width: 42,
            height: 73,
        }]),
    )
    .unwrap();
    dir.archive(
        "font.hfa",
        vec![
            ("test.ccit", hunex_lenzu::compress(&table.to_bytes())),
            ("atlas.cbg", cbg()),
        ],
    );
    let font = dir
        .open()
        .load_font_atlas(&AssetId::new("test.ccit"), &AssetId::new("atlas.cbg"), 0)
        .unwrap();
    let glyph = font.glyphs[0];
    assert_eq!(
        (glyph.codepoint, glyph.x, glyph.advance),
        ('星' as u32, 0, 42)
    );
}

#[test]
fn extracts_hw_vorbis_payload() {
    // A single Ogg page with a synthetic Vorbis identification packet.
    let mut ogg = vec![0u8; 58];
    ogg[..6].copy_from_slice(b"OggS\0\x02");
    ogg[26..35].copy_from_slice(b"\x01\x1e\x01vorbis");
    ogg[39] = 2;
    ogg[40..44].copy_from_slice(&48000u32.to_le_bytes());
    ogg[56] = 0xb8;
    ogg[57] = 1;
    let mut crc = 0u32;
    for &byte in &ogg {
        crc ^= (byte as u32) << 24;
        for _ in 0..8 {
            crc = if crc >> 31 == 1 {
                (crc << 1) ^ 0x04c11db7
            } else {
                crc << 1
            };
        }
    }
    ogg[22..26].copy_from_slice(&crc.to_le_bytes());
    let dir = Fixture::new();
    let plain = hunex_hw::wrap(&ogg).unwrap();
    let mut looped = plain.clone();
    // Steam 1.1 looping BGM tracks carry (loop_flag=1, loop_start, loop_end) at 0x18..0x24.
    looped[0x18..0x1C].copy_from_slice(&1u32.to_le_bytes());
    looped[0x1C..0x20].copy_from_slice(&58_946u32.to_le_bytes());
    looped[0x20..0x24].copy_from_slice(&6_058_948u32.to_le_bytes());
    dir.archive("sound.hfa", vec![("echo.hw", plain), ("m19.hw", looped)]);
    let source = dir.open();
    let id = AssetId::new("echo.hw");
    assert_eq!(&*source.read_bytes(&id).unwrap(), ogg);
    assert_eq!(&source.read_stored(&id).unwrap()[4..8], b"hw  ");
    assert_eq!(&*source.read_bytes(&AssetId::new("m19.hw")).unwrap(), ogg);
}

#[test]
fn synthetic_images_have_straight_alpha_and_are_cached() {
    let source = SyntheticAssetSource::new();
    for name in [
        "bg/starry_mansion",
        "bg/moonlit_hill",
        "char/aoko_01",
        "char/alice_01",
    ] {
        let id = AssetId::new(name);
        let img = source.load_image(&id).unwrap();
        assert!(source.exists(&id));
        assert!(Arc::ptr_eq(&img.pixels, &source.read_bytes(&id).unwrap()));
        if name.starts_with("bg/") {
            assert_eq!((img.width, img.height), (1920, 1080));
            assert!(img.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        } else {
            assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
            assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] == 255));
        }
    }
}

#[test]
fn indexed_tiles_clip_padding_and_remove_duplicate_edges() {
    let mut header = Vec::new();
    for n in [8u16, 4, 4, 4, 2, 1] {
        header.extend(n.to_le_bytes());
    }
    header.extend([1, 0, 0x11, 1]);
    header.resize(16 + 1024 + 2, 0);
    let slot = 16 + 16 * 4;
    header[slot..slot + 4].copy_from_slice(&[1, 2, 3, 0x80]);
    let left = hunex_mzx::compress(&[8; 16]);
    let right = hunex_mzx::compress(&[0; 16]);
    let bytes = hunex_mzp::write(&[&header, &left, &right]).unwrap();
    let img = image::decode(&bytes).unwrap();
    assert_eq!((img.width, img.height), (6, 4));
    for row in img.pixels.as_chunks::<24>().0 {
        assert_eq!(&row[..12], [1, 2, 3, 255].repeat(3));
        assert_eq!(row[12..], [0; 12]);
    }
}

#[test]
fn truecolor_planar_tiles_and_nonzero_patch_key() {
    let mut header = Vec::new();
    for n in [2u16, 1, 2, 1, 1, 1] {
        header.extend(n.to_le_bytes());
    }
    header.extend([11, 0, 20, 0, 1]);
    let pixels = hunex_mzx::compress(&[0, 0xf8, 0xe0, 0x07, 0x1f, 0xe0, 255, 128]);
    let mut img = tiles::decode(&[&header, &pixels]).unwrap();
    assert_eq!(&*img.pixels, [248, 3, 7, 255, 7, 252, 0, 128]);
    let patch = RgbaImage::new(2, 1, vec![0, 0, 0, 0, 10, 20, 30, 1]).unwrap();
    image::apply_patch(&mut img, &patch);
    assert_eq!(&*img.pixels, [248, 3, 7, 255, 10, 20, 30, 1]);
}

#[test]
fn movie_reads_only_the_requested_archive_entry() {
    let dir = Fixture::new();
    let payload = b"\0\0\0\x18ftypisom".to_vec();
    dir.archive(
        "media.hfa",
        vec![
            ("before", vec![1; 4]),
            ("test.mp4", payload.clone()),
            ("after", vec![9; 16]),
        ],
    );
    let source = dir.open();
    assert_eq!(
        &*source.read_bytes(&AssetId::new("TEST.MP4")).unwrap(),
        payload
    );
}

#[test]
fn slices_match_raw_entries_and_exclude_transformed_payloads() {
    let dir = Fixture::new();
    dir.archive(
        "movies.hfa",
        vec![
            ("before", vec![11; 79]),
            ("op.mp4", (0..=255).collect()),
            ("next", vec![15; 3]),
            ("packed.mp4", hunex_lenzu::compress(&[7; 64])),
            ("voice.hw", vec![0; 64]),
        ],
    );
    let source = dir.open();
    let id = AssetId::new("MOVIES.HFA/OP.MP4");
    let slice = source.open_slice(&id).unwrap();
    assert_eq!(slice.path, dir.0.join("movies.hfa"));
    assert_eq!(slice.offset, 16 + 5 * 128 + 79);
    assert_eq!(slice.len, 256);
    for id in [id, AssetId::new("next")] {
        let slice = source.open_slice(&id).unwrap();
        let mut file = File::open(slice.path).unwrap();
        file.seek(SeekFrom::Start(slice.offset)).unwrap();
        let mut bytes = Vec::new();
        file.take(slice.len).read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, source.read_stored(&id).unwrap());
    }
    for name in ["packed.mp4", "voice", "absent.mp4"] {
        assert!(source.open_slice(&AssetId::new(name)).is_none());
    }
}
