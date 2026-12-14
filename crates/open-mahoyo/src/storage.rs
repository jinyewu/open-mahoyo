//! Launcher preferences, Steam installation discovery, and save files.

use crate::state::{
    AppConfig, BacklogRecord, ChapterEntry, GameDirStatus, NUM_SAVE_SLOTS, ProgressData,
    SaveSlotInfo,
};
use mahoyo_assets::SteamAssetSource;
use mahoyo_core::{Language, SceneSnapshot};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn app_data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = tests::TEST_DIR.with_borrow(Clone::clone) {
        return dir;
    }

    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|home| home.join("Library/Application Support"));
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(any(target_os = "macos", windows)))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")));

    base.filter(|path| path.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join("open-mahoyo")
}

pub fn saves_dir() -> PathBuf {
    app_data_dir().join("saves")
}

pub fn save_path(name: &str) -> PathBuf {
    saves_dir().join(format!("{name}.sav"))
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn progress_path() -> PathBuf {
    app_data_dir().join("progress.json")
}

pub fn backlog_path_for(save_file: &Path) -> PathBuf {
    save_file.with_extension("backlog.json")
}

pub fn load_backlog(save_file: &Path) -> Vec<BacklogRecord> {
    read_json(&backlog_path_for(save_file)).unwrap_or_default()
}

pub fn write_backlog(save_file: &Path, entries: &[BacklogRecord]) -> Result<(), String> {
    let path = backlog_path_for(save_file);
    match write_json(&path, &entries) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Never leave a stale backlog sidecar paired with a newly overwritten save file.
            let _ = fs::remove_file(&path);
            Err(err)
        }
    }
}

pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let error = |e: io::Error| format!("{}: {e}", path.display());
    let dir = path
        .parent()
        .ok_or_else(|| error(io::ErrorKind::InvalidInput.into()))?;
    fs::create_dir_all(dir).map_err(error)?;
    let (tmp, mut file) = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".open-mahoyo-{}-{id}.tmp", std::process::id()));
        match File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(error(e)),
        }
    };
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    // std::fs::rename replaces existing files on Windows too. Never unlink the target first.
    if let Err(e) = result.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(error(e));
    }
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    write_file_atomic(path, &bytes)
}

fn clamp_volumes(mut cfg: AppConfig) -> AppConfig {
    for volume in [
        &mut cfg.bgm_volume,
        &mut cfg.se_volume,
        &mut cfg.voice_volume,
    ] {
        *volume = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
    }
    cfg
}

pub fn load_config() -> AppConfig {
    clamp_volumes(read_json(&config_path()).unwrap_or_default())
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    write_json(&config_path(), &clamp_volumes(cfg.clone()))
}

pub fn detect_steam_game_dir() -> Option<PathBuf> {
    const APP_ID: u32 = 2_052_410;
    let steam = steamlocate::SteamDir::locate()
        .ok()
        .and_then(|steam| steam.find_app(APP_ID).ok().flatten())
        .map(|(app, library)| library.resolve_app_dir(&app));
    let fallback = std::env::home_dir().map(|home| home.join("Games/WITCH ON THE HOLY NIGHT"));
    steam
        .into_iter()
        .chain(fallback)
        .find(|path| validate_game_dir(path).is_valid())
}

// The index has no public archive count outside inspect(), which parses every script.
// Match SteamAssetSource's recursive scan, including nested archives but not symlinks.
fn count_archives(dir: &Path) -> io::Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            count += count_archives(&entry.path())?;
        } else if kind.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("hfa"))
        {
            count += 1;
        }
    }
    Ok(count)
}

/// Count indexed CHS entries, checking only until one actually parses.
pub fn validate_game_dir(path: &Path) -> GameDirStatus {
    let invalid = |reason| GameDirStatus::Invalid {
        path: path.to_owned(),
        reason,
    };
    let source = match SteamAssetSource::open(path) {
        Ok(source) => source,
        Err(e) => return invalid(e.to_string()),
    };
    let hfa_count = match count_archives(path) {
        Ok(0) => return invalid("No HFA archives found".into()),
        Ok(count) => count,
        Err(e) => return invalid(e.to_string()),
    };
    let chs_count = source.script_names().count();
    if !source
        .script_names()
        .any(|name| source.load_script(name).is_ok())
    {
        return invalid("No readable CHS scripts found".into());
    }
    GameDirStatus::Valid {
        path: path.to_owned(),
        hfa_count,
        chs_count,
    }
}

macro_rules! chapter {
    ($script:literal, $number:literal) => {
        ChapterEntry {
            script: $script,
            zh_hans: concat!("第 ", $number, " 章"),
            zh_hant: concat!("第 ", $number, " 章"),
            ja: concat!("第", $number, "章"),
            en: concat!("Chapter ", $number),
        }
    };
}

/// Steam 1.1 main route in playback order. Only some chapters have a scene zero.
pub const CHAPTERS: &[ChapterEntry] = &[
    ChapterEntry {
        script: "start_script.chs",
        zh_hans: "序章",
        zh_hant: "序章",
        ja: "プロローグ",
        en: "Prologue",
    },
    chapter!("1_0.chs", 1),
    ChapterEntry {
        script: "opening.chs",
        zh_hans: "片头",
        zh_hant: "片頭",
        ja: "オープニング",
        en: "Opening",
    },
    ChapterEntry {
        script: "1_2.chs",
        zh_hans: "第 1 章 · 学校",
        zh_hant: "第 1 章 · 學校",
        ja: "第1章・学校",
        en: "Chapter 1 · School",
    },
    chapter!("2_1.chs", 2),
    chapter!("3_1.chs", 3),
    chapter!("4_1.chs", 4),
    chapter!("5a_1.chs", 5),
    chapter!("6_1.chs", 6),
    chapter!("7_1.chs", 7),
    chapter!("8_1.chs", 8),
    chapter!("9_0.chs", 9),
    chapter!("a_0.chs", 10),
    chapter!("b_1.chs", 11),
    chapter!("c_0.chs", 12),
    chapter!("d_1.chs", 13),
];

pub fn available_chapters(source: &SteamAssetSource) -> Vec<ChapterEntry> {
    let names: HashSet<_> = source.script_names().collect();
    CHAPTERS
        .iter()
        .copied()
        .filter(|entry| names.contains(entry.script))
        .collect()
}

/// Maps any scene script (e.g. `8_4.chs`, `5b_16.chs`) to its canonical [`CHAPTERS`] entry.
pub fn chapter_entry_for_script(script: &str) -> Option<ChapterEntry> {
    let name = script.to_ascii_lowercase();
    let stem = name.strip_suffix(".chs").unwrap_or(&name);
    let exact = CHAPTERS
        .iter()
        .find(|entry| entry.script.strip_suffix(".chs") == Some(stem));
    // Saves may be in later scenes, including the second half of chapter 5.
    exact
        .or_else(|| {
            let (chapter, scene) = stem.split_once('_')?;
            if !scene.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            if chapter == "1" {
                let scene_num: u32 = scene
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                let target = if scene_num >= 2 { "1_2.chs" } else { "1_0.chs" };
                return CHAPTERS.iter().find(|entry| entry.script == target);
            }
            let chapter = if chapter == "5b" { "5a" } else { chapter };
            CHAPTERS.iter().find(|entry| {
                entry
                    .script
                    .split_once('_')
                    .is_some_and(|(id, _)| id == chapter)
            })
        })
        .copied()
}

pub fn script_belongs_to_chapter(script: &str, chapter_script: &str) -> bool {
    chapter_entry_for_script(script)
        .is_some_and(|entry| entry.script.eq_ignore_ascii_case(chapter_script))
}

pub fn chapter_label_for_script(script: &str, lang: Language) -> String {
    chapter_entry_for_script(script)
        .map_or(script, |entry| entry.label(lang))
        .to_owned()
}

/// In-memory view of `progress.json` (unlocked chapters + furthest reached dialogue per chapter).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgressState {
    pub unlocked: HashSet<String>,
    pub chapter_progress: BTreeMap<String, (String, usize)>,
}

pub fn save_progress_state(progress: &ProgressState) -> Result<(), String> {
    let mut list: Vec<String> = progress.unlocked.iter().cloned().collect();
    list.sort();
    write_json(
        &progress_path(),
        &ProgressData {
            unlocked_chapters: list,
            chapter_progress: progress.chapter_progress.clone(),
        },
    )
}

/// Loads unlocked chapters and per-chapter progress from `progress.json`. On first migration
/// (when `progress.json` does not exist yet), seeds chapters up to the furthest existing save.
pub fn load_progress_state() -> ProgressState {
    if let Some(data) = read_json::<ProgressData>(&progress_path()) {
        let mut unlocked: HashSet<String> = data.unlocked_chapters.into_iter().collect();
        if unlocked.is_empty()
            && let Some(first) = CHAPTERS.first()
        {
            unlocked.insert(first.script.to_owned());
        }
        return ProgressState {
            unlocked,
            chapter_progress: data.chapter_progress,
        };
    }

    let mut highest_idx = 0usize;
    let mut check_info = |info: &SaveSlotInfo| {
        if let Some(entry) = chapter_entry_for_script(&info.script_name)
            && let Some(idx) = CHAPTERS.iter().position(|c| c.script == entry.script)
        {
            highest_idx = highest_idx.max(idx);
        }
    };
    if let Some(auto) = load_auto_save_meta() {
        check_info(&auto);
    }
    for info in list_save_slots().into_iter().flatten() {
        check_info(&info);
    }
    let unlocked: HashSet<String> = CHAPTERS
        .iter()
        .take(highest_idx + 1)
        .map(|c| c.script.to_owned())
        .collect();
    let state = ProgressState {
        unlocked,
        chapter_progress: BTreeMap::new(),
    };
    let _ = save_progress_state(&state);
    state
}

/// Marks the chapter owning `script` as unlocked and persists `progress.json` if newly added.
pub fn unlock_chapter_for_script(progress: &mut ProgressState, script: &str) -> bool {
    let Some(entry) = chapter_entry_for_script(script) else {
        return false;
    };
    if progress.unlocked.insert(entry.script.to_owned()) {
        let _ = save_progress_state(progress);
        return true;
    }
    false
}

/// Returns `true` if any chapter strictly after `chapter_script` in [`CHAPTERS`] is unlocked.
pub fn has_later_unlocked_chapter(unlocked: &HashSet<String>, chapter_script: &str) -> bool {
    let Some(idx) = CHAPTERS
        .iter()
        .position(|c| c.script.eq_ignore_ascii_case(chapter_script))
    else {
        return false;
    };
    CHAPTERS
        .iter()
        .skip(idx + 1)
        .any(|c| unlocked.contains(c.script))
}

fn script_scene_order(script: &str) -> Option<(u8, u32)> {
    let lower = script.to_ascii_lowercase();
    let stem = lower.strip_suffix(".chs").unwrap_or(&lower);
    let (prefix, scene) = stem.split_once('_')?;
    let sub_rank = if prefix.ends_with('b') { 1 } else { 0 };
    let digits: String = scene.chars().take_while(|c| c.is_ascii_digit()).collect();
    let num: u32 = digits.parse().ok()?;
    Some((sub_rank, num))
}

fn is_progress_ahead(existing: &(String, usize), candidate: &(String, usize)) -> bool {
    if existing.0.eq_ignore_ascii_case(&candidate.0) {
        return candidate.1 > existing.1;
    }
    match (
        script_scene_order(&existing.0),
        script_scene_order(&candidate.0),
    ) {
        (Some(a), Some(b)) => b > a,
        _ => true,
    }
}

/// Updates the in-memory furthest dialogue `(script, pc)` reached for the chapter owning `script`.
/// Returns `true` if the recorded progress advanced.
pub fn record_chapter_progress(progress: &mut ProgressState, script: &str, pc: usize) -> bool {
    let Some(entry) = chapter_entry_for_script(script) else {
        return false;
    };
    let candidate = (script.to_owned(), pc);
    let should_update = progress
        .chapter_progress
        .get(entry.script)
        .is_none_or(|existing| is_progress_ahead(existing, &candidate));
    if should_update {
        progress
            .chapter_progress
            .insert(entry.script.to_owned(), candidate);
        true
    } else {
        false
    }
}

pub fn slot_save_path(slot: usize) -> PathBuf {
    save_path(&format!("slot-{slot:02}"))
}

pub fn slot_meta_path(slot: usize) -> PathBuf {
    slot_save_path(slot).with_extension("meta.json")
}

pub fn auto_save_meta_path() -> PathBuf {
    save_path("game-auto").with_extension("meta.json")
}

pub fn list_save_slots() -> Vec<Option<SaveSlotInfo>> {
    (1..=NUM_SAVE_SLOTS)
        .map(|slot| {
            if !slot_save_path(slot).is_file() {
                return None;
            }
            read_json::<SaveSlotInfo>(&slot_meta_path(slot)).filter(|info| info.slot == slot)
        })
        .collect()
}

pub fn load_auto_save_meta() -> Option<SaveSlotInfo> {
    read_json(&auto_save_meta_path())
}

fn excerpt(text: &str) -> String {
    let mut chars = text
        .split(|ch: char| ch.is_whitespace() || ch.is_control())
        .filter(|word| !word.is_empty())
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1);
    let mut result: String = chars.by_ref().take(60).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

pub fn build_slot_info(slot: usize, scene: &SceneSnapshot, lang: Language) -> SaveSlotInfo {
    let dialogue = scene.dialogue.as_ref();
    SaveSlotInfo {
        slot,
        script_name: scene.script_name.clone(),
        chapter_label: chapter_label_for_script(&scene.script_name, lang),
        speaker: dialogue.and_then(|d| d.speaker.clone()),
        excerpt: dialogue
            .map(|d| excerpt(&mahoyo_text::sanitize_hunex_text(&d.text)))
            .unwrap_or_default(),
        language: lang,
        saved_at_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    }
}

fn check_slot(slot: usize) -> Result<(), String> {
    if !(1..=NUM_SAVE_SLOTS).contains(&slot) {
        return Err(format!("Save slot {slot} outside 1..={NUM_SAVE_SLOTS}"));
    }
    Ok(())
}

pub fn write_slot_save(slot: usize, bytes: &[u8], info: &SaveSlotInfo) -> Result<(), String> {
    check_slot(slot)?;
    if info.slot != slot {
        return Err(format!(
            "Metadata for slot {} cannot be used for slot {slot}",
            info.slot
        ));
    }
    write_file_atomic(&slot_save_path(slot), bytes)?;
    write_json(&slot_meta_path(slot), info)
}

pub fn read_slot_save(slot: usize) -> Result<Vec<u8>, String> {
    check_slot(slot)?;
    let path = slot_save_path(slot);
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn delete_slot_save(slot: usize) -> Result<(), String> {
    check_slot(slot)?;
    let sav = slot_save_path(slot);
    for path in [sav.clone(), slot_meta_path(slot), backlog_path_for(&sav)] {
        if let Err(e) = fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(format!("{}: {e}", path.display()));
        }
    }
    Ok(())
}

pub fn write_auto_save_meta(info: &SaveSlotInfo) -> Result<(), String> {
    write_json(&auto_save_meta_path(), info)
}

/// UTC, with Gregorian leap years. Skip complete 400-year cycles for large timestamps.
pub fn format_timestamp(unix_secs: u64) -> String {
    let days = unix_secs / 86_400;
    let mut year = 1970 + days / 146_097 * 400;
    let mut day = days % 146_097;
    let leap = loop {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let length = 365 + u64::from(leap);
        if day < length {
            break leap;
        }
        day -= length;
        year += 1;
    };
    let lengths = [
        31,
        28 + u64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while day >= lengths[month] {
        day -= lengths[month];
        month += 1;
    }
    let hour = unix_secs / 3600 % 24;
    let minute = unix_secs / 60 % 60;
    format!(
        "{year:04}-{:02}-{:02} {hour:02}:{minute:02}",
        month + 1,
        day + 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mahoyo_core::Dialogue;
    use std::cell::RefCell;

    // Keep parallel tests off the user's real saves without mutating process-wide HOME.
    thread_local! {
        pub(super) static TEST_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    struct Fixture;

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "open-mahoyo-storage-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            TEST_DIR.set(Some(dir));
            Self
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(TEST_DIR.take().unwrap()).unwrap();
        }
    }

    #[test]
    fn atomic_config_round_trip_and_clamping() {
        let _fixture = Fixture::new();
        assert_eq!(load_config(), AppConfig::default());
        let mut cfg = AppConfig {
            game_dir: Some("Games/Test".into()),
            language: Language::Ja,
            fullscreen: true,
            ..AppConfig::default()
        };
        save_config(&cfg).unwrap();
        assert_eq!(load_config(), cfg);
        cfg.bgm_volume = -0.5;
        cfg.voice_volume = 1.5;
        save_config(&cfg).unwrap();
        cfg.bgm_volume = 0.0;
        cfg.voice_volume = 1.0;
        assert_eq!(read_json(&config_path()), Some(cfg));
        assert_eq!(fs::read_dir(app_data_dir()).unwrap().count(), 1);
        fs::write(config_path(), r#"{"se_volume":3.0}"#).unwrap();
        assert_eq!(load_config().se_volume, 1.0);
        fs::write(config_path(), b"{").unwrap();
        assert_eq!(load_config(), AppConfig::default());
    }

    #[test]
    fn failed_rename_cleans_up_temp_file() {
        let _fixture = Fixture::new();
        fs::create_dir(config_path()).unwrap();
        assert!(write_file_atomic(&config_path(), b"test").is_err());
        assert!(config_path().is_dir());
        assert_eq!(fs::read_dir(app_data_dir()).unwrap().count(), 1);
    }

    #[test]
    fn slot_and_auto_save_round_trip() {
        let _fixture = Fixture::new();
        let scene = SceneSnapshot {
            script_name: "c_15.chs".into(),
            dialogue: Some(Dialogue {
                speaker: Some("Test".into()),
                text: format!("  Hello\n\t\0{} ", "雪".repeat(70)),
                language: Language::En,
                secondary_text: None,
                secondary_language: None,
                page_break: false,
                voice_id: None,
                reveal_progress: 1.0,
            }),
            ..SceneSnapshot::default()
        };
        let info = build_slot_info(1, &scene, Language::En);
        assert_eq!(info.excerpt, format!("Hello {}…", "雪".repeat(54)));
        assert_eq!(info.speaker.as_deref(), Some("Test"));
        assert_eq!(info.chapter_label, "Chapter 12");
        assert!(info.saved_at_secs > 0);
        assert_eq!(list_save_slots(), vec![None; NUM_SAVE_SLOTS]);
        assert!(slot_save_path(1).ends_with("saves/slot-01.sav"));
        assert!(slot_meta_path(1).ends_with("saves/slot-01.meta.json"));
        assert!(write_slot_save(2, b"wrong", &info).is_err());
        assert!(read_slot_save(0).is_err());
        assert!(delete_slot_save(NUM_SAVE_SLOTS + 1).is_err());
        write_slot_save(1, b"old", &info).unwrap();
        write_slot_save(1, b"new", &info).unwrap();
        assert_eq!(read_slot_save(1).unwrap(), b"new");
        let mut expected = vec![None; NUM_SAVE_SLOTS];
        expected[0] = Some(info.clone());
        assert_eq!(list_save_slots(), expected);
        write_auto_save_meta(&info).unwrap();
        delete_slot_save(1).unwrap();
        delete_slot_save(1).unwrap();
        assert!(!slot_save_path(1).exists());
        assert!(!slot_meta_path(1).exists());
        assert_eq!(list_save_slots(), vec![None; NUM_SAVE_SLOTS]);
        assert_eq!(load_auto_save_meta(), Some(info));
    }

    #[test]
    fn incomplete_or_corrupt_slots_do_not_break_listing() {
        let _fixture = Fixture::new();
        let info = build_slot_info(NUM_SAVE_SLOTS, &SceneSnapshot::default(), Language::Ja);
        write_slot_save(NUM_SAVE_SLOTS, b"last", &info).unwrap();
        assert_eq!(list_save_slots().last(), Some(&Some(info)));
        fs::remove_file(slot_save_path(NUM_SAVE_SLOTS)).unwrap();
        assert_eq!(list_save_slots(), vec![None; NUM_SAVE_SLOTS]);
        fs::write(slot_save_path(1), b"data").unwrap();
        fs::write(slot_meta_path(1), b"{").unwrap();
        assert_eq!(list_save_slots(), vec![None; NUM_SAVE_SLOTS]);
    }

    #[test]
    fn utc_timestamps() {
        assert_eq!(format_timestamp(0), "1970-01-01 00:00");
        assert_eq!(format_timestamp(86_399), "1970-01-01 23:59");
        assert_eq!(format_timestamp(951_827_696), "2000-02-29 12:34");
        assert_eq!(format_timestamp(4_107_542_400), "2100-03-01 00:00");
        assert_eq!(format_timestamp(13_574_563_200), "2400-02-29 00:00");
    }

    #[test]
    fn chapter_labels_cover_entries_and_later_scenes() {
        use Language::*;
        assert_eq!(chapter_label_for_script("start_script.chs", En), "Prologue");
        assert_eq!(
            chapter_label_for_script("1_2.chs", ZhHant),
            "第 1 章 · 學校"
        );
        assert_eq!(chapter_label_for_script("opening.chs", Ja), "オープニング");
        assert_eq!(chapter_label_for_script("2_1.chs", ZhHans), "第 2 章");
        assert_eq!(chapter_label_for_script("5b_16.chs", En), "Chapter 5");
        assert_eq!(chapter_label_for_script("D_9.CHS", En), "Chapter 13");
        assert_eq!(chapter_label_for_script("extra.chs", En), "extra.chs");
    }

    #[test]
    fn progress_seeds_from_existing_saves_and_unlocks_incrementally() {
        let _fixture = Fixture::new();
        // Existing auto-save at Chapter 3 should unlock Prologue..Chapter 3, not Chapter 4+.
        let scene = SceneSnapshot {
            script_name: "3_4.chs".into(),
            ..SceneSnapshot::default()
        };
        let info = build_slot_info(0, &scene, Language::ZhHans);
        write_auto_save_meta(&info).unwrap();

        let mut progress = load_progress_state();
        assert!(progress.unlocked.contains("start_script.chs"));
        assert!(progress.unlocked.contains("1_0.chs"));
        assert!(progress.unlocked.contains("3_1.chs"));
        assert!(!progress.unlocked.contains("4_1.chs"));
        assert!(!progress.unlocked.contains("d_1.chs"));
        assert!(has_later_unlocked_chapter(&progress.unlocked, "1_0.chs"));
        assert!(!has_later_unlocked_chapter(&progress.unlocked, "3_1.chs"));

        assert!(unlock_chapter_for_script(&mut progress, "4_2.chs"));
        assert!(!unlock_chapter_for_script(&mut progress, "4_5.chs"));
        assert!(load_progress_state().unlocked.contains("4_1.chs"));
        assert!(!load_progress_state().unlocked.contains("5a_1.chs"));

        // Chapter progress advances monotonically (including 5a -> 5b and 1_2 -> 1_10) and never regresses.
        assert!(record_chapter_progress(&mut progress, "1_2.chs", 50));
        assert!(!record_chapter_progress(&mut progress, "1_2.chs", 20));
        assert!(record_chapter_progress(&mut progress, "1_10.chs", 5));
        assert!(!record_chapter_progress(&mut progress, "1_2.chs", 999));
        assert_eq!(
            progress.chapter_progress.get("1_2.chs"),
            Some(&("1_10.chs".to_owned(), 5))
        );
        save_progress_state(&progress).unwrap();
        assert_eq!(
            load_progress_state().chapter_progress.get("1_2.chs"),
            Some(&("1_10.chs".to_owned(), 5))
        );
    }

    #[test]
    fn backlog_round_trips_alongside_save_file() {
        let _fixture = Fixture::new();
        let save = save_path("game-auto");
        let records = vec![BacklogRecord {
            script_name: "1_0.chs".into(),
            chapter_label: "第 1 章".into(),
            pc: 42,
            speaker: Some("苍崎青子".into()),
            text: "你好".into(),
            language: Language::ZhHans,
            secondary_text: Some("こんにちは".into()),
            secondary_language: Some(Language::Ja),
            voice_id: Some("a01_0001.hw".into()),
            snapshot: Some("OPEN_MAHOYO_SAV_V1\n{}".into()),
        }];
        write_backlog(&save, &records).unwrap();
        assert_eq!(load_backlog(&save), records);
    }
}
