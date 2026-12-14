use super::*;
use InputEvent::{Advance, MovieFinished, QuickLoad, QuickSave, SelectChoice, SetLanguage};
use mahoyo_core::*;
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
    assert!(bytes.starts_with(b"OPEN_MAHOYO_SAV_V1"));
    for data in [
        &b"OPEN_MAHOYO_SAV_V2\n{}"[..],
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
    use mahoyo_assets::SteamAssetSource;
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
    let root = std::env::temp_dir().join(format!("open-mahoyo-steam-{}", std::process::id()));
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

#[test]
#[ignore = "needs the user's original Steam 1.1 install"]
fn steam_chapter_one() {
    use mahoyo_assets::SteamAssetSource;
    use std::{collections::BTreeSet, sync::Arc};
    let source =
        Arc::new(SteamAssetSource::open("/Users/sober/Games/WITCH ON THE HOLY NIGHT").unwrap());
    let report = source.inspect();
    assert!(report.exe_matches_steam11);
    assert_eq!(
        (
            report.hfa_count,
            report.total_entries,
            report.chs_parsed,
            report.chs_failed
        ),
        (52, 34893, 250, 0)
    );
    let mut vm = MahoyoRuntime::from_steam(source.clone(), Language::ZhHans).unwrap();
    let mut events = vec![];
    let mut scripts = Vec::new();
    let mut images = BTreeSet::new();
    let mut voices = BTreeSet::new();
    let mut sounds = BTreeSet::new();
    let mut music = BTreeSet::new();
    let mut movies = Vec::new();
    let mut messages = 0;
    let mut stacked = false;
    let mut seen_ops = BTreeSet::new();
    let mut spoken = false;
    let mut chinese = false;
    let mut bookmark = None;
    for _ in 0..10000 {
        let name = vm.state.scene.script_name.clone();
        if scripts.last() != Some(&name) {
            eprintln!("enter {name}, {messages} messages");
            if name == "1_3.chs" {
                break;
            }
            scripts.push(name);
            seen_ops.extend(vm.script.instructions().iter().map(|i| i.opcode()));
        }
        let out = vm
            .step(Duration::from_millis(500), &events)
            .unwrap_or_else(|e| {
                panic!(
                    "{} pc {}: {e}",
                    vm.state.scene.script_name, vm.state.scene.pc
                )
            });
        if matches!(events.as_slice(), [MovieFinished(id)] if id.as_str() == "opening_zc.mp4") {
            assert!(
                out.media
                    .iter()
                    .any(|cmd| matches!(cmd, MediaCommand::StopBgm { .. })),
                "OP music not stopped on movie completion: {:?}",
                out.media
            );
        }
        events.clear();
        assert!(
            vm.state.stack.is_empty(),
            "unbalanced operands at {} pc {}: {}",
            out.scene.script_name,
            out.scene.pc,
            vm.state.stack.len()
        );
        for layer in &out.scene.layers {
            assert!(source.exists(&layer.texture), "{}", layer.texture);
            images.insert(layer.texture.clone());
            if !stacked && layer.uv_rect == Some([0., 0.5, 1., 0.75]) {
                stacked = true;
                for (lang, v) in [
                    (Language::Ja, 0.),
                    (Language::En, 0.25),
                    (Language::ZhHant, 0.75),
                    (Language::ZhHans, 0.5),
                ] {
                    let localized = frame(&mut vm, 0, &[SetLanguage(lang)]);
                    let crop = localized
                        .scene
                        .layers
                        .iter()
                        .find(|l| l.id == layer.id)
                        .unwrap()
                        .uv_rect;
                    assert_eq!(crop, Some([0., v, 1., v + 0.25]));
                    assert!(localized.media.is_empty());
                }
            }
        }
        for cmd in out.media {
            match cmd {
                MediaCommand::PlayVoice { asset, .. } => {
                    assert!(voices.insert(asset.clone()), "duplicate {asset}");
                }
                MediaCommand::PlaySe { asset, .. } => {
                    sounds.insert(asset);
                }
                MediaCommand::PlayBgm { asset, .. } => {
                    eprintln!("BGM {asset}");
                    music.insert(asset);
                }
                MediaCommand::PlayMovie { asset } => {
                    check_movie_slice(&source, &asset);
                    movies.push(asset);
                }
                _ => {}
            }
        }
        match out.status {
            RunStatus::WaitingForInput => {
                let line = out.scene.dialogue.unwrap();
                assert_eq!(line.language, Language::ZhHans);
                chinese |= line.text.chars().any(|c| ('一'..='鿿').contains(&c));
                if !spoken && line.speaker.is_some() && line.voice_id.is_some() {
                    spoken = true;
                    let mut translations = BTreeSet::new();
                    for lang in Language::all() {
                        let switched = frame(&mut vm, 0, &[SetLanguage(lang)]);
                        assert!(switched.media.is_empty());
                        let d = switched.scene.dialogue.unwrap();
                        assert!(d.speaker.is_some());
                        assert_eq!(d.language, lang);
                        translations.insert(d.text);
                    }
                    assert!(translations.len() >= 2);
                    frame(&mut vm, 0, &[SetLanguage(Language::ZhHans)]);
                }
                if bookmark.is_none() && out.scene.script_name == "1_1.chs" {
                    bookmark = Some((vm.save_state().unwrap(), vm.current_snapshot()));
                }
                if line.reveal_progress == 1. {
                    messages += 1;
                    events.push(Advance);
                }
            }
            RunStatus::PlayingMovie if matches!(vm.state.wait, crate::vm::Wait::Movie) => {
                let id = out.scene.active_movie.unwrap();
                if id.as_str() == "opening_zc.mp4" {
                    assert!(music.contains(&AssetId::new("m01s.hw")));
                }
                events.push(MovieFinished(id));
            }
            RunStatus::Finished => panic!(
                "unexpected end {} pc {} {:?}",
                out.scene.script_name,
                out.scene.pc,
                out.scene.dialogue.map(|d| d.speaker)
            ),
            _ => {}
        }
    }
    eprintln!(
        "{} distinct opcodes, {messages} messages, {} images, {} SE, {} voices, stacked={stacked}",
        seen_ops.len(),
        images.len(),
        sounds.len(),
        voices.len()
    );
    assert_eq!(
        scripts,
        [
            "start_script.chs",
            "1_0.chs",
            "1_1.chs",
            "opening.chs",
            "1_2.chs"
        ]
    );
    assert_eq!(vm.state.scene.script_name, "1_3.chs");
    eprintln!(
        "{} opcodes executed, unvisited {:x?}",
        seen_ops.intersection(&vm.executed).count(),
        seen_ops.difference(&vm.executed).collect::<Vec<_>>()
    );
    assert!(spoken && chinese);
    let (save, snapshot) = bookmark.unwrap();
    vm.load_state(&save).unwrap();
    assert!(vm.current_snapshot() == snapshot);
    assert!(frame(&mut vm, 0, &[]).media.is_empty());
    let mut direct =
        MahoyoRuntime::from_steam_script(source.clone(), Language::En, Some("1_1.chs")).unwrap();
    assert_eq!(direct.current_snapshot().script_name, "1_1.chs");
    assert!(frame(&mut direct, 0, &[]).scene.active_movie.is_none());
    for lang in Language::all() {
        let movie = AssetId::new(format!("opening_{}.mp4", lang.hunex_suffix()));
        let mut op =
            MahoyoRuntime::from_steam_script(source.clone(), lang, Some("OPENING")).unwrap();
        let start = frame(&mut op, 501, &[]);
        check_movie_slice(&source, &movie);
        assert_eq!(start.scene.active_movie.as_ref(), Some(&movie));
        let skip = frame(&mut op, 0, &[MovieFinished(movie)]);
        assert_eq!(skip.scene.script_name, "1_2.chs");
        assert!(
            skip.media
                .iter()
                .all(|cmd| !matches!(cmd, MediaCommand::PlayBgm { .. }))
        );
    }
    assert!(messages >= 500 && voices.len() > 100 && !sounds.is_empty() && stacked);
    assert_eq!(
        movies,
        [AssetId::new("logo.mp4"), AssetId::new("opening_zc.mp4")]
    );
    for id in voices.iter().chain(&music).chain(&sounds) {
        assert!(source.exists(id), "missing {id}");
    }
    for id in [
        voices.first().unwrap(),
        music.first().unwrap(),
        sounds.first().unwrap(),
    ] {
        let ogg = source.read_bytes(id).unwrap();
        assert!(ogg.starts_with(b"OggS"));
        eprintln!("Ogg {id}");
    }
    for id in &images {
        let img = source
            .load_image(id)
            .unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(img.width > 0 && img.height > 0);
        if matches!(
            id.as_str(),
            "img0408.mzp" | "yam_n_00_01_01.mzp" | "img0409.mzp"
        ) {
            eprintln!("{id} {}x{}", img.width, img.height);
        }
    }
    for name in ["IMG0408", "yam_n_00_01_01", "img0409", "black", "img5005"] {
        assert!(images.contains(&source.image_id(name).unwrap()));
    }
}

#[test]
fn stage_position_and_scale_tween_concurrently() {
    let mut vm = vm(
        "_STCH(1,sky,0,0,1000,255,1,,CC);_STCL(0,1,0,0,240,136,800,0);_STZ4(1,1000,1000,2000,3000,800,0,0);_STCF(1,3);_MSAD(done);",
    );
    let mid = frame(&mut vm, 400, &[]);
    let t = mid.scene.layers[0].transform;
    assert_eq!(mid.status, RunStatus::Running);
    assert_eq!((t.x, t.y, t.scale_x, t.scale_y), (480., 272., 1.5, 2.));
    let end = frame(&mut vm, 400, &[]);
    let t = end.scene.layers[0].transform;
    assert_eq!((t.x, t.y, t.scale_x), (960., 544., 2.));
    assert!((t.scale_y - 3.).abs() < 1e-6);
    assert_eq!(end.status, RunStatus::WaitingForInput);
}

#[test]
fn deferred_effect_preserves_stack_and_strict_mode_reports_it() {
    let mut vm = raw_vm(&[0, 17, 0, 0, 0x391, 9, 1, 0x1b]);
    assert!(matches!(
        vm.step(Duration::ZERO, &[]),
        Err(EngineError::UnimplementedOpcode { opcode: 0x391, .. })
    ));
    vm.set_strict_opcodes(false);
    assert_eq!(frame(&mut vm, 0, &[]).status, RunStatus::Finished);
    assert_eq!(vm.state.registers[&1], 17);
}

#[test]
fn dialogue_strips_controls_and_renders_ruby_base() {
    assert_eq!(
        crate::dialogue::plain_text("@x<星|ほし>^a@@b@o@n"),
        "星\na@b"
    );
    assert_eq!(
        crate::dialogue::speaker(&AssetId::new("unknown_00.hw"), Language::En),
        None
    );
}

#[test]
fn delayed_se_stop_runs_once_and_new_request_supersedes_it() {
    let mut vm = raw_vm(&[0, 120, 0, 40, 0, 0, 0, 4, 0x195, 0x1b]);
    assert!(frame(&mut vm, 0, &[]).media.is_empty());
    assert!(frame(&mut vm, 119, &[]).media.is_empty());
    let stop = MediaCommand::StopSe { channel: Some(4) };
    assert_eq!(frame(&mut vm, 1, &[]).media, std::slice::from_ref(&stop));
    assert!(frame(&mut vm, 1, &[]).media.is_empty());
    let mut vm = raw_vm(&[
        0, 120, 0, 40, 0, 0, 0, 4, 0x195, 0, 0, 0, 0, 0, 4, 0x194, 0x1b,
    ]);
    assert_eq!(frame(&mut vm, 0, &[]).media, [stop]);
    assert!(frame(&mut vm, 120, &[]).media.is_empty());
}

fn check_movie_slice(source: &mahoyo_assets::SteamAssetSource, id: &AssetId) {
    use std::io::{Read, Seek, SeekFrom};
    let slice = source.open_slice(id).unwrap();
    let archive = if id.as_str() == "logo.mp4" {
        "data00400.hfa"
    } else {
        "data02900.hfa"
    };
    assert!(slice.path.ends_with(archive));
    let mut file = std::fs::File::open(&slice.path).unwrap();
    assert!(slice.offset + slice.len <= file.metadata().unwrap().len());
    file.seek(SeekFrom::Start(slice.offset)).unwrap();
    let mut header = [0; 36];
    file.take(slice.len).read_exact(&mut header).unwrap();
    assert_eq!(&header[4..8], b"ftyp");
    let next = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    assert_eq!(&header[next + 4..next + 8], b"moov");
    eprintln!("{id} {archive} offset={} bytes={}", slice.offset, slice.len);
}

#[test]
#[ignore = "needs the user's original Steam 1.1 install"]
fn steam_corpus() {
    use mahoyo_assets::SteamAssetSource;
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::Arc,
    };
    let source =
        Arc::new(SteamAssetSource::open("/Users/sober/Games/WITCH ON THE HOLY NIGHT").unwrap());
    let mut counts = BTreeMap::new();
    let mut executed = BTreeSet::new();
    let mut choices = 0;
    let mut named = 0;
    let mut voices = 0;
    let mut path = vec![String::from("start_script.chs")];
    let mut lines = 0;
    let mut white = 0;
    let mut black = 0;
    let mut shakes = 0;
    assert_eq!(source.script_names().count(), 250);
    for name in source.script_names() {
        let main = name == "start_script.chs";
        let mut vm = MahoyoRuntime::from_steam_script(
            source.clone(),
            Language::ZhHans,
            (!main).then_some(name),
        )
        .unwrap();
        for (pc, ins) in vm.script.instructions().iter().enumerate() {
            *counts.entry(ins.opcode()).or_insert(0usize) += 1;
            if matches!(ins.opcode(), 0x1a0 | 0x1a8) {
                let voice = vm.script.string(&vm.script.instructions()[pc - 1]).unwrap();
                voices += 1;
                if crate::dialogue::speaker(&AssetId::new(voice), Language::ZhHans).is_some() {
                    named += 1;
                }
            }
        }
        // Follow the entire default route, and independently run every other
        // entry to its first transfer or termination. Do not loop through WIK.
        let mut events = Vec::new();
        let mut budget = if main { 100000 } else { 5000 };
        loop {
            let scene = &vm.state.scene;
            assert!(
                budget > 0,
                "stalled in {} pc {}",
                scene.script_name,
                scene.pc
            );
            budget -= 1;
            let out = vm
                .step(Duration::from_secs(60), &events)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(
                vm.state.stack.is_empty(),
                "stack imbalance {name} pc {}",
                out.scene.pc
            );
            if main {
                let overlay = out.scene.fade_overlay;
                white += usize::from(overlay.a > 0. && overlay.r == 1.);
                black += usize::from(overlay.a > 0. && overlay.r == 0.);
                shakes += usize::from(!vm.state.shakes.is_empty());
                if path.last() != Some(&out.scene.script_name) {
                    path.push(out.scene.script_name.clone());
                }
            } else if out.scene.script_name != name {
                break;
            }
            events.clear();
            match out.status {
                RunStatus::WaitingForInput => {
                    if main {
                        lines += 1;
                    }
                    events.push(Advance);
                }
                RunStatus::WaitingForChoice => {
                    choices += 1;
                    if matches!(name, "wik_select_v.chs" | "wik_select_y.chs") {
                        assert_eq!(out.scene.choices.len(), 14);
                        let portraits = out
                            .scene
                            .layers
                            .iter()
                            .filter(|l| l.id.0 >= 64)
                            .collect::<Vec<_>>();
                        assert_eq!(portraits.len(), 14);
                        if name == "wik_select_v.chs" {
                            for layer in portraits {
                                source.load_image(&layer.texture).unwrap();
                            }
                        }
                        events.push(SelectChoice(2));
                    } else {
                        assert!(!out.scene.choices.is_empty());
                        events.push(SelectChoice(0));
                    }
                }
                RunStatus::PlayingMovie => {
                    events.push(MovieFinished(out.scene.active_movie.unwrap()))
                }
                RunStatus::Finished => {
                    assert!(
                        !out.scene
                            .dialogue
                            .is_some_and(|d| d.speaker.as_deref() == Some("CHS")),
                        "unknown {name} pc {}",
                        out.scene.pc
                    );
                    break;
                }
                RunStatus::Running => {}
            }
        }
        executed.extend(vm.executed);
    }
    let unvisited = counts
        .keys()
        .copied()
        .filter(|op| !executed.contains(op))
        .collect::<Vec<_>>();
    let deferred = counts
        .iter()
        .filter(|(op, _)| crate::opcodes::deferred_arity(**op).is_some())
        .collect::<Vec<_>>();
    eprintln!(
        "Main route: {} scripts, {} messages, last {:?}, {white} white, {black} black, {shakes} shaking snapshots",
        path.len(),
        lines,
        path.last()
    );
    eprintln!(
        "{} scripts, {} opcodes, {} instructions, {} executed kinds, unvisited {unvisited:x?}, {} deferred kinds ({} instructions); {choices} choices, {named}/{voices} named voice requests",
        source.script_names().count(),
        counts.len(),
        counts.values().sum::<usize>(),
        executed.len(),
        deferred.len(),
        deferred.iter().map(|(_, n)| **n).sum::<usize>()
    );
    assert_eq!(counts.len(), 106);
    assert!(white > 0 && black > 0 && shakes > 0 && lines > 16000);
    assert!(unvisited.iter().all(|op| matches!(op, 0xf9 | 0x12c)));
    assert!(choices >= 25 && named > 8500);
    for chapter in [
        "1_3.chs",
        "2_5.chs",
        "3_1.chs",
        "5b_16.chs",
        "c_15.chs",
        "d_9.chs",
        "staffroll.chs",
    ] {
        assert!(path.iter().any(|n| n == chapter), "didn't reach {chapter}");
    }
}

#[test]
fn speaker_families_are_localized_without_guessing_ambient_voices() {
    use crate::dialogue::speaker;
    for prefix in [
        "a10", "a11", "a20", "a21", "a30", "a40", "a50", "b10", "b11", "b20", "b30", "b40", "b41",
        "b50", "b60", "b70", "b80", "b81", "b90", "ba0",
    ] {
        let voice = AssetId::new(format!("{prefix}_test.hw"));
        for lang in Language::all() {
            assert!(speaker(&voice, lang).is_some());
        }
    }
    let voice = AssetId::new("data.hfa/B70_TEST.HW");
    assert_eq!(
        Language::all().map(|lang| speaker(&voice, lang).unwrap()),
        ["鳶丸", "Tobimaru", "鸢丸", "鳶丸"]
    );
    assert_eq!(speaker(&AssetId::new("x80_test.hw"), Language::Ja), None);
}

#[test]
fn centered_solids_fade_once_above_the_scene() {
    for (name, color) in [
        ("white", ColorRgba::WHITE),
        ("img2376", ColorRgba::WHITE),
        ("img0408", ColorRgba::BLACK),
    ] {
        let mut vm = vm(&format!(
            "_STCH(0,sky);_STCH(1,{name},960,540,1000,255,2,,CC);_STGS(1,255,0,800,0);_STCF(1,8);_MSAD(end);"
        ));
        let mid = frame(&mut vm, 400, &[]).scene;
        assert_eq!(mid.fade_overlay, ColorRgba { a: 0.5, ..color });
        assert!(!mid.layers[1].visible && vm.state.scene.layers[1].visible);
        assert_eq!(frame(&mut vm, 400, &[]).scene.fade_overlay.a, 0.);
    }
}

#[test]
fn steam_compositing_modes_and_relative_motion() {
    for (id, mode) in [
        (1, BlendMode::Add),
        (11, BlendMode::Add),
        (7, BlendMode::Multiply),
        (21, BlendMode::Multiply),
        (9, BlendMode::Screen),
        (23, BlendMode::Screen),
        (0, BlendMode::Normal),
    ] {
        let mut vm = vm(&format!(
            "_STCH(1,light,20,30);_STBR(1,{id});_STCL(1,1,-4,6,200,0,CC);_STCF(1,1);_MSAD(end);"
        ));
        let mid = frame(&mut vm, 100, &[]);
        let l = &mid.scene.layers[0];
        assert_eq!(l.blend, mode);
        assert_eq!((l.transform.x, l.transform.y), (12., 42.));
        assert_eq!(frame(&mut vm, 100, &[]).scene.layers[0].transform.x, 4.);
    }
}

#[test]
fn shakes_are_frame_partition_independent_and_do_not_drift() {
    let mut vm = vm(
        "_STCH(1,a,10,10);_STCH(2,b,10,10);_SHOK(10,5,100,3);_STQK(2,4,0,100,200,50,2);_WTTM(500,1);_MSAD(end);",
    );
    let start = frame(&mut vm, 25, &[]).scene;
    assert_ne!(start.layers[0].transform.x, 10.);
    assert_eq!(start.layers[0].transform, start.layers[1].transform);
    let save = vm.save_state().unwrap();
    let at75 = frame(&mut vm, 50, &[]).scene;
    assert_ne!(at75.layers[0].transform.x, at75.layers[1].transform.x);
    assert_eq!(vm.current_snapshot(), at75);
    vm.load_state(&save).unwrap();
    frame(&mut vm, 30, &[]);
    assert_eq!(frame(&mut vm, 20, &[]).scene, at75);
    let end = frame(&mut vm, 225, &[]).scene;
    assert!(vm.state.shakes.is_empty());
    for l in end.layers {
        assert_eq!((l.transform.x, l.transform.y), (10., 10.));
    }
}

#[test]
fn indefinite_quakes_stop_independently() {
    let mut vm = vm(
        "_STCH(1,a,10,10);_SHOK(0,8,100,-3);_STQK(1,8,0,100,-1,0,2);_WTTM(125,1);_STQS(-1);_WTTM(100,1);_SHAF();_MSAD(end);",
    );
    let x = frame(&mut vm, 25, &[]).scene.layers[0].transform.x;
    assert_ne!(x, 10.);
    let global = frame(&mut vm, 100, &[]).scene.layers[0].transform;
    assert_eq!(global.x, 10.);
    assert!(global.y < 10.);
    assert_eq!(frame(&mut vm, 100, &[]).scene.layers[0].transform.y, 10.);
}

#[test]
fn wait_baseline_language_and_replay_predicates() {
    let mut runtime = raw_vm(&[
        0x112, 0, 0, 0, 1, 0, 60, 0x110, 0, 1, 0, 1, 0, 100, 0x110, 0x12f, 9, 0, 0x130, 9, 1,
        0x12c, 0x1b,
    ]);
    runtime.state.flags.insert(24, 1);
    assert_eq!(
        frame(&mut runtime, 99, &[SetLanguage(Language::ZhHant)]).status,
        RunStatus::Running
    );
    assert_eq!(frame(&mut runtime, 1, &[]).status, RunStatus::Finished);
    assert_eq!(runtime.state.registers[&0], 3);
    assert_eq!(runtime.state.registers[&1], 1);
    let mut error = raw_vm(&[0xf9, 0x1b]);
    error
        .state
        .stack
        .push(crate::vm::Value::Text("bad entry".to_string()));
    assert!(
        matches!(error.step(Duration::ZERO,&[]),Err(EngineError::Script{message,..}) if message=="bad entry")
    );
}
