//! Window-independent input mapping (keyboard / mouse → host actions), unit tested.

use mahoyo_core::{Choice, Language, RunStatus};
use winit::keyboard::{Key, NamedKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Advance,
    /// Select the choice at this *position* in `SceneSnapshot::choices`.
    Select(usize),
    SkipMovie,
    CycleLanguage,
    QuickSave,
    QuickLoad,
    ToggleAuto,
    SkipHeld(bool),
    ToggleFullscreen,
    ToggleHint,
    ToggleHideUi,
    ToggleBacklog,
    ScrollBacklog(isize),
    TogglePause,
}

/// `zh-Hans → ja → en → zh-Hant → zh-Hans`.
pub fn next_language(lang: Language) -> Language {
    match lang {
        Language::ZhHans => Language::Ja,
        Language::Ja => Language::En,
        Language::En => Language::ZhHant,
        Language::ZhHant => Language::ZhHans,
    }
}

pub fn parse_language(s: &str) -> Result<Language, String> {
    match s.to_ascii_lowercase().replace('_', "-").as_str() {
        "zh-hans" | "zh-cn" | "zhs" | "zc" | "zh" => Ok(Language::ZhHans),
        "zh-hant" | "zh-tw" | "zht" | "zt" => Ok(Language::ZhHant),
        "ja" | "jp" | "ja-jp" => Ok(Language::Ja),
        "en" | "en-us" => Ok(Language::En),
        _ => Err(format!(
            "unknown language `{s}` (expected zh-Hans, zh-Hant, ja, en)"
        )),
    }
}

fn pick(choices: &[Choice], pos: usize) -> Option<Action> {
    choices
        .get(pos)
        .filter(|c| c.enabled)
        .map(|_| Action::Select(pos))
}

/// Primary "confirm" (left click / Space / Enter) given the current status.
pub fn confirm_action(
    status: RunStatus,
    choices: &[Choice],
    hovered: Option<usize>,
) -> Option<Action> {
    match status {
        RunStatus::PlayingMovie => Some(Action::SkipMovie),
        RunStatus::WaitingForChoice => hovered.and_then(|p| pick(choices, p)),
        RunStatus::Finished => None,
        RunStatus::Running | RunStatus::WaitingForInput => Some(Action::Advance),
    }
}

/// Maps a key event. `pressed == false` is a release (only matters for skip).
pub fn key_action(
    key: &Key,
    pressed: bool,
    repeat: bool,
    status: RunStatus,
    choices: &[Choice],
    hovered: Option<usize>,
) -> Option<Action> {
    if let Key::Named(NamedKey::Control) = key {
        return (!repeat).then_some(Action::SkipHeld(pressed));
    }
    if !pressed || repeat {
        return None;
    }
    match key {
        Key::Named(NamedKey::Space | NamedKey::Enter) => confirm_action(status, choices, hovered),
        Key::Named(NamedKey::Escape) => Some(Action::TogglePause),
        Key::Named(NamedKey::ArrowUp) => Some(Action::ScrollBacklog(1)),
        Key::Named(NamedKey::ArrowDown) => Some(Action::ScrollBacklog(-1)),
        Key::Named(NamedKey::PageUp) => Some(Action::ScrollBacklog(4)),
        Key::Named(NamedKey::PageDown) => Some(Action::ScrollBacklog(-4)),
        Key::Named(NamedKey::F5) => Some(Action::QuickSave),
        Key::Named(NamedKey::F9) => Some(Action::QuickLoad),
        Key::Named(NamedKey::F11) => Some(Action::ToggleFullscreen),
        Key::Character(s) => match s.as_str() {
            "l" | "L" => Some(Action::CycleLanguage),
            "a" | "A" => Some(Action::ToggleAuto),
            "f" | "F" => Some(Action::ToggleFullscreen),
            "h" | "H" => Some(Action::ToggleHint),
            "v" | "V" => Some(Action::ToggleHideUi),
            "b" | "B" => Some(Action::ToggleBacklog),
            d if status == RunStatus::WaitingForChoice => d
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=9).contains(n))
                .and_then(|n| pick(choices, n - 1)),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices() -> Vec<Choice> {
        vec![
            Choice {
                index: 10,
                label: "A".into(),
                enabled: true,
            },
            Choice {
                index: 11,
                label: "B".into(),
                enabled: false,
            },
            Choice {
                index: 12,
                label: "C".into(),
                enabled: true,
            },
        ]
    }

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    #[test]
    fn language_cycle_order() {
        let mut l = Language::ZhHans;
        let mut seen = vec![l];
        for _ in 0..4 {
            l = next_language(l);
            seen.push(l);
        }
        assert_eq!(
            seen,
            [
                Language::ZhHans,
                Language::Ja,
                Language::En,
                Language::ZhHant,
                Language::ZhHans
            ]
        );
    }

    #[test]
    fn parses_cli_language_tags() {
        assert_eq!(parse_language("zh-Hans"), Ok(Language::ZhHans));
        assert_eq!(parse_language("zh-Hant"), Ok(Language::ZhHant));
        assert_eq!(parse_language("JA"), Ok(Language::Ja));
        assert_eq!(parse_language("en"), Ok(Language::En));
        assert!(parse_language("fr").is_err());
    }

    #[test]
    fn confirm_depends_on_status() {
        let c = choices();
        assert_eq!(
            confirm_action(RunStatus::WaitingForInput, &c, None),
            Some(Action::Advance)
        );
        assert_eq!(
            confirm_action(RunStatus::PlayingMovie, &c, None),
            Some(Action::SkipMovie)
        );
        assert_eq!(confirm_action(RunStatus::WaitingForChoice, &c, None), None);
        assert_eq!(
            confirm_action(RunStatus::WaitingForChoice, &c, Some(2)),
            Some(Action::Select(2))
        );
        assert_eq!(
            confirm_action(RunStatus::WaitingForChoice, &c, Some(1)),
            None,
            "disabled"
        );
        assert_eq!(confirm_action(RunStatus::Finished, &c, None), None);
    }

    #[test]
    fn digit_keys_select_choices_only_when_waiting() {
        let c = choices();
        let wait = RunStatus::WaitingForChoice;
        assert_eq!(
            key_action(&ch("1"), true, false, wait, &c, None),
            Some(Action::Select(0))
        );
        assert_eq!(
            key_action(&ch("2"), true, false, wait, &c, None),
            None,
            "disabled choice"
        );
        assert_eq!(
            key_action(&ch("3"), true, false, wait, &c, None),
            Some(Action::Select(2))
        );
        assert_eq!(key_action(&ch("9"), true, false, wait, &c, None), None);
        assert_eq!(
            key_action(&ch("1"), true, false, RunStatus::WaitingForInput, &c, None),
            None
        );
    }

    #[test]
    fn hotkeys_and_repeat_filtering() {
        let s = RunStatus::WaitingForInput;
        let k = |key: Key| key_action(&key, true, false, s, &[], None);
        assert_eq!(k(Key::Named(NamedKey::Space)), Some(Action::Advance));
        assert_eq!(k(Key::Named(NamedKey::Enter)), Some(Action::Advance));
        assert_eq!(k(Key::Named(NamedKey::Escape)), Some(Action::TogglePause));
        assert_eq!(k(Key::Named(NamedKey::F5)), Some(Action::QuickSave));
        assert_eq!(k(Key::Named(NamedKey::F9)), Some(Action::QuickLoad));
        assert_eq!(k(ch("L")), Some(Action::CycleLanguage));
        assert_eq!(
            key_action(&Key::Named(NamedKey::Space), true, true, s, &[], None),
            None,
            "repeat ignored"
        );
        assert_eq!(
            key_action(&Key::Named(NamedKey::Space), false, false, s, &[], None),
            None,
            "release ignored"
        );
        let ctrl = Key::Named(NamedKey::Control);
        assert_eq!(
            key_action(&ctrl, true, false, s, &[], None),
            Some(Action::SkipHeld(true))
        );
        assert_eq!(
            key_action(&ctrl, false, false, s, &[], None),
            Some(Action::SkipHeld(false))
        );
    }
}
