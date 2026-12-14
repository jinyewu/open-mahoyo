use super::*;
use InputEvent::{Advance, MovieFinished, QuickLoad, QuickSave, SelectChoice, SetLanguage};
use orrery_core::*;
use std::time::Duration;

#[test]
fn demo_starts() {
    let vm = DemoEngine::new(Language::En);
    let scene = vm.current_snapshot();
    assert_eq!(scene.layers[0].texture.as_str(), "bg/starry_mansion");
    assert!(scene.dialogue.unwrap().text.contains("midnight"));
}

fn compile(src: &str) -> hunex_chs::Script {
    let statements = hunex_chs::source::parse(src).unwrap();
    let compiled = hunex_chs::compile::compile(&statements, &[]).unwrap();
    let bytes = compiled.program().lower().unwrap().encode();
    hunex_chs::Script::parse(&bytes).unwrap()
}

fn vm(src: &str) -> MahoyoRuntime {
    MahoyoRuntime::new("test.chs".into(), compile(src), Language::En, None)
}

fn frame(vm: &mut impl Engine, ms: u64, events: &[InputEvent]) -> FrameOutput {
    vm.step(Duration::from_millis(ms), events).unwrap()
}

fn reach_choice(vm: &mut DemoEngine) -> FrameOutput {
    for _ in 0..3 {
        let line = frame(vm, 5000, &[]);
        assert_eq!(line.status, RunStatus::WaitingForInput);
        assert_eq!(line.scene.dialogue.unwrap().reveal_progress, 1.);
        frame(vm, 0, &[Advance]);
    }
    let choice = frame(vm, 0, &[]);
    assert_eq!(choice.status, RunStatus::WaitingForChoice);
    assert_eq!(choice.scene.choices.len(), 2);
    choice
}

#[test]
fn demo_typewriter_and_live_languages() {
    let mut vm = DemoEngine::new(Language::ZhHans);
    let a = frame(&mut vm, 170, &[]).scene.dialogue.unwrap();
    assert!(a.reveal_progress > 0. && a.reveal_progress < 1.);
    for lang in Language::all() {
        let b = frame(&mut vm, 0, &[SetLanguage(lang)])
            .scene
            .dialogue
            .unwrap();
        assert_eq!(b.language, lang);
        assert_eq!(b.reveal_progress, a.reveal_progress);
        assert_eq!(b.text, crate::demo::line(0, lang).unwrap());
    }
    let shown = frame(&mut vm, 0, &[Advance]);
    assert_eq!(shown.scene.dialogue.unwrap().reveal_progress, 1.);
    let next = frame(&mut vm, 0, &[Advance]);
    assert_eq!(next.scene.dialogue.unwrap().speaker.as_deref(), Some("燼"));
    assert_eq!(next.scene.layers[1].texture.as_str(), "char/aoko_01");
}

#[test]
fn both_demo_routes_finish_after_seven_messages() {
    let mut vm = DemoEngine::new(Language::En);
    let choice = reach_choice(&mut vm);
    assert_eq!(frame(&mut vm, 0, &[SelectChoice(2)]), choice);
    let japanese = frame(&mut vm, 0, &[SetLanguage(Language::Ja)]);
    assert_ne!(japanese.scene.choices, choice.scene.choices);
    frame(&mut vm, 0, &[SetLanguage(Language::En), QuickSave(7)]);
    for (index, bg, character, keyword) in [
        (0, "bg/moonlit_hill", "char/aoko_01", "puddle"),
        (1, "bg/starry_mansion", "char/alice_01", "tide"),
    ] {
        assert_eq!(frame(&mut vm, 0, &[QuickLoad(7)]), choice);
        let fade = frame(&mut vm, 150, &[SelectChoice(index)]);
        assert_eq!(fade.status, RunStatus::Running);
        assert_eq!(fade.scene.fade_overlay.a, 0.5);
        assert!(fade.scene.choices.is_empty());
        let saved = vm.save_state().unwrap();
        let mid = frame(&mut vm, 340, &[]);
        assert_eq!(mid.scene.fade_overlay.a, 0.5);
        vm.load_state(&saved).unwrap();
        assert_eq!(frame(&mut vm, 340, &[]), mid);
        let mut scene = frame(&mut vm, 5000, &[]);
        assert_eq!(scene.scene.layers[0].texture.as_str(), bg);
        assert_eq!(scene.scene.layers[1].texture.as_str(), character);
        assert!(
            scene
                .scene
                .dialogue
                .as_ref()
                .unwrap()
                .text
                .contains(keyword)
        );
        for _ in 0..4 {
            assert_eq!(scene.status, RunStatus::WaitingForInput);
            scene = frame(&mut vm, 5000, &[Advance]);
        }
        assert_eq!(scene.status, RunStatus::Finished);
        assert_eq!(scene.scene.fade_overlay.a, 1.);
    }
}

#[test]
fn staged_voice_survives_wait_but_never_replays_on_redraw_or_load() {
    let mut vm = vm("_VPLY(Echo,0);_WTTM(100,1);_MSAD($000000);_MSAD(silent);");
    let before = frame(&mut vm, 50, &[]);
    assert!(before.media.is_empty());
    let pending = vm.save_state().unwrap();
    vm.load_state(&pending).unwrap();
    let shown = frame(&mut vm, 50, &[]);
    let asset = AssetId::new("echo.hw");
    assert_eq!(
        shown.media,
        [MediaCommand::PlayVoice {
            asset: asset.clone(),
            volume: 1.
        }]
    );
    assert_eq!(
        shown.scene.dialogue.as_ref().unwrap().voice_id.as_ref(),
        Some(&asset)
    );
    let saved = vm.save_state().unwrap();
    assert_eq!(vm.current_snapshot(), shown.scene);
    assert!(
        frame(&mut vm, 0, &[SetLanguage(Language::Ja)])
            .media
            .is_empty()
    );
    vm.load_state(&saved).unwrap();
    assert_eq!(vm.current_snapshot(), shown.scene);
    assert!(frame(&mut vm, 5000, &[]).media.is_empty());
    let next = frame(&mut vm, 0, &[Advance]);
    assert!(next.media.is_empty());
    assert_eq!(next.scene.dialogue.unwrap().voice_id, None);
}

#[test]
fn movie_resumes_only_on_matching_completion() {
    let mut vm = vm("_TOMP();_TOMW();_MSAD(done);");
    let movie = AssetId::new("opening_zt.mp4");
    let first = frame(&mut vm, 0, &[SetLanguage(Language::ZhHant)]);
    assert_eq!(
        first.media,
        [MediaCommand::PlayMovie {
            asset: movie.clone()
        }]
    );
    assert_eq!(first.status, RunStatus::PlayingMovie);
    assert_eq!(first.scene.active_movie.as_ref(), Some(&movie));
    let waiting = frame(
        &mut vm,
        5000,
        &[MovieFinished(AssetId::new("other")), Advance],
    );
    assert_eq!(waiting.status, RunStatus::PlayingMovie);
    assert!(waiting.media.is_empty());
    let done = frame(&mut vm, 0, &[MovieFinished(movie)]);
    assert_eq!(done.status, RunStatus::WaitingForInput);
    assert_eq!(done.scene.active_movie, None);
    assert!(done.media.is_empty());
}

#[test]
fn flags_conditional_and_unconditional_branches() {
    let mut vm = vm(
        "_WKST(F023,eq,1);_WKAD(F023,2);_IF__(F023,eq,3,BAD);_GOTO(PASS);
       _ZZ(BAD);_MSAD(fail);_ZZ(PASS);_IF__(F023,lt,0,DONE);_GOTO(BAD);_ZZ(DONE);_MSAD(pass);",
    );
    assert_eq!(frame(&mut vm, 0, &[]).scene.dialogue.unwrap().text, "pass");
    assert_eq!(vm.state.flags[&23], 3);
}

#[test]
fn choice_writes_authored_value_not_row_index() {
    let mut vm = vm(
        "_SELR(7,first);_SELR(0,second);_SELD(_D000,);_GOTS(_D000,OK);_MSAD(fail);_ZZ(OK);_MSAD(pass);",
    );
    assert_eq!(frame(&mut vm, 0, &[]).status, RunStatus::WaitingForChoice);
    let shown = frame(&mut vm, 0, &[SelectChoice(1)]);
    assert_eq!(shown.scene.dialogue.unwrap().text, "pass");
}

#[test]
fn stage_priority_and_opacity_barrier() {
    let mut vm = vm(
        "_STCH(3,cloud,55,60,500,255,2,,CC);_STCH(4,star);_STCP(4,3);
                   _STGS(3,,0,800,0);_STCF(3,8);_STCC(4);_MSAD(done);",
    );
    let middle = frame(&mut vm, 400, &[]);
    assert_eq!(middle.status, RunStatus::Running);
    let layer = &middle.scene.layers[0];
    assert_eq!(
        (
            layer.id,
            layer.transform.x,
            layer.transform.scale_x,
            layer.opacity
        ),
        (LayerId(3), 55., 0.5, 0.5)
    );
    let end = frame(&mut vm, 400, &[]);
    assert_eq!(end.status, RunStatus::WaitingForInput);
    assert_eq!(end.scene.layers.len(), 1);
    assert_eq!(end.scene.layers[0].opacity, 0.);
}

#[test]
fn corrupt_and_wrong_script_saves_are_rejected_atomically() {
    let mut demo = DemoEngine::new(Language::Ja);
    let before = demo.current_snapshot();
    let bytes = demo.save_state().unwrap();
    assert!(bytes.starts_with(b"ORRERY_SAV_V1"));
    for data in [
        &b"ORRERY_SAV_V2\n{}"[..],
        &bytes[..bytes.len() - 3],
        &vm("_MSAD(a);").save_state().unwrap(),
    ] {
        assert!(matches!(demo.load_state(data), Err(EngineError::Save(_))));
        assert_eq!(demo.current_snapshot(), before);
    }
    let mut fresh = DemoEngine::new(Language::En);
    fresh.load_state(&bytes).unwrap();
    assert_eq!(fresh.language(), Language::Ja);
    assert_eq!(fresh.current_snapshot(), before);
}

fn raw_vm(words: &[u32]) -> MahoyoRuntime {
    let mut data = b"HunexCompiledScriptVer1.00\0".to_vec();
    for word in [8u32, 0].iter().chain(words) {
        data.extend(word.to_le_bytes());
    }
    MahoyoRuntime::new(
        "raw.chs".into(),
        hunex_chs::Script::parse(&data).unwrap(),
        Language::Ja,
        None,
    )
}

#[test]
fn registers_stack_and_bad_control_flow() {
    let mut runtime = raw_vm(&[0, 42, 9, 5, 8, 5, 0, 2, 0x21, 9, 7, 0x1b]);
    assert_eq!(frame(&mut runtime, 0, &[]).status, RunStatus::Finished);
    assert_eq!(runtime.state.registers[&7], 40);
    for mut invalid in [
        raw_vm(&[0x18, 0x1b]),
        raw_vm(&[1, 9, 0x18, 0x1b]),
        vm("_ZZ(LOOP);_GOTO(LOOP);"),
    ] {
        assert!(matches!(
            invalid.step(Duration::ZERO, &[]),
            Err(EngineError::Script { .. })
        ));
    }
}

#[test]
fn unknown_instruction_is_strict_or_visible() {
    let mut vm = raw_vm(&[0, 2, 0x10, 0x1b]);
    assert!(
        matches!(vm.step(Duration::ZERO,&[]),Err(EngineError::UnimplementedOpcode{script,pc:1,opcode:0x10}) if script=="raw.chs")
    );
    vm.set_strict_opcodes(false);
    let result = frame(&mut vm, 0, &[]);
    assert_eq!(result.status, RunStatus::Finished);
    assert!(result.scene.dialogue.unwrap().text.contains("0x0010"));
}

#[test]
fn steam_entrypoint_reads_archive_stages_image_and_translates_live() {
    use orrery_assets::SteamAssetSource;
    use std::{fs, sync::Arc};

    let chs = compile("_VPLY(VoiceA,0);_MSAD($000000^$000001);_STCH(2,sky);_MSAD($000001);");
    let mut en = hunex_ctd::Text::new();
    let mut ja = hunex_ctd::Text::new();
    for (english, japanese) in [("one", "一"), ("two", "二")] {
        en.push_line(english).unwrap();
        ja.push_line(japanese).unwrap();
    }
    // Single-pixel HEP and a minimal HFA directory. No extra VM dependencies.
    let mut hep = vec![0; 32 + 1 + 1024];
    hep[..4].copy_from_slice(b"HEP\0");
    hep[4..8].copy_from_slice(&1057u32.to_le_bytes());
    hep[20] = 1;
    hep[24] = 1;
    let entries = [
        ("intro.chs", chs.encode()),
        ("script_text_en.ctd", en.to_stored()),
        ("script_text_ja.ctd", ja.to_stored()),
        ("sky.hep", hep),
    ];
    let mut archive = b"HUNEXGGEFA10".to_vec();
    archive.extend((entries.len() as u32).to_le_bytes());
    let mut data = Vec::new();
    for (name, bytes) in entries {
        let mut record = [0; 128];
        record[..name.len()].copy_from_slice(name.as_bytes());
        record[96..100].copy_from_slice(&(data.len() as u32).to_le_bytes());
        record[100..104].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        archive.extend(record);
        data.extend(bytes);
    }
    archive.extend(data);
    let root = std::env::temp_dir().join(format!("orrery-steam-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("data.hfa"), archive).unwrap();
    let source = Arc::new(SteamAssetSource::open(&root).unwrap());
    let mut runtime = MahoyoRuntime::from_steam(source, Language::En).unwrap();
    let first = frame(&mut runtime, 5000, &[]);
    assert_eq!(first.scene.script_name, "intro.chs");
    assert_eq!(first.scene.layers[0].texture.as_str(), "sky.hep");
    assert_eq!(first.scene.dialogue.as_ref().unwrap().text, "one\ntwo");
    assert_eq!(
        first.media,
        [MediaCommand::PlayVoice {
            asset: AssetId::new("voicea.hw"),
            volume: 1.
        }]
    );
    assert!(
        runtime
            .step(Duration::ZERO, &[SetLanguage(Language::ZhHans)])
            .is_err()
    );
    assert_eq!(runtime.current_snapshot(), first.scene);
    let translated = frame(&mut runtime, 0, &[SetLanguage(Language::Ja)]);
    assert_eq!(translated.scene.dialogue.unwrap().text, "一\n二");
    assert!(translated.media.is_empty());
    let second = frame(&mut runtime, 0, &[Advance]);
    assert_eq!(second.scene.layers.len(), 2);
    assert_eq!(second.scene.dialogue.unwrap().text, "二");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn quick_load_restores_exact_reveal_and_synchronizes_movie_once() {
    let mut vm = vm("_MSAD(before);_TOMP();_MSAD(after);");
    let partial = frame(&mut vm, 50, &[]);
    frame(&mut vm, 0, &[QuickSave(1), Advance]);
    let movie = frame(&mut vm, 0, &[Advance]);
    frame(&mut vm, 0, &[QuickSave(2)]);
    let restored = frame(&mut vm, 80, &[QuickLoad(1)]);
    assert_eq!(restored.scene, partial.scene);
    assert_eq!(restored.media, [MediaCommand::StopMovie]);
    assert!(frame(&mut vm, 0, &[]).media.is_empty());
    assert_eq!(frame(&mut vm, 0, &[QuickLoad(2)]), movie);
    assert!(frame(&mut vm, 0, &[]).media.is_empty());
}
