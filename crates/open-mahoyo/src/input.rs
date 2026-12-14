//! Window-independent input mapping (keyboard / mouse → host actions), unit tested.

use crate::state::{BindableAction, KeyBindings};
use mahoyo_core::{Choice, Language, RunStatus};
use winit::keyboard::{Key, NamedKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Advance,
    /// Select the choice at this *position* in `SceneSnapshot::choices`.
    Select(usize),
    /// Move keyboard selection among enabled choices (`-1` = previous, `+1` = next).
    MoveChoice(isize),
    SkipMovie,
    CycleLanguage,
    ToggleBilingual,
    QuickSave,
    QuickLoad,
    ToggleAuto,
    SkipHeld(bool),
    AdjustSkipSpeed(isize),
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

/// Converts a `winit` logical key to a canonical bindable key name (e.g. `"Space"`, `"Ctrl"`, `"F5"`, `"L"`).
///
/// Returns `None` for keys reserved for UI navigation/cancel (`Escape`, arrow keys, OS modifiers).
pub fn key_to_binding(key: &Key) -> Option<String> {
    match key {
        Key::Named(NamedKey::Space) => Some("Space".into()),
        Key::Named(NamedKey::Enter) => Some("Enter".into()),
        Key::Named(NamedKey::Tab) => Some("Tab".into()),
        Key::Named(NamedKey::Backspace) => Some("Backspace".into()),
        Key::Named(NamedKey::Control) => Some("Ctrl".into()),
        Key::Named(NamedKey::Shift) => Some("Shift".into()),
        Key::Named(NamedKey::Alt) => Some("Alt".into()),
        Key::Named(NamedKey::F1) => Some("F1".into()),
        Key::Named(NamedKey::F2) => Some("F2".into()),
        Key::Named(NamedKey::F3) => Some("F3".into()),
        Key::Named(NamedKey::F4) => Some("F4".into()),
        Key::Named(NamedKey::F5) => Some("F5".into()),
        Key::Named(NamedKey::F6) => Some("F6".into()),
        Key::Named(NamedKey::F7) => Some("F7".into()),
        Key::Named(NamedKey::F8) => Some("F8".into()),
        Key::Named(NamedKey::F9) => Some("F9".into()),
        Key::Named(NamedKey::F10) => Some("F10".into()),
        Key::Named(NamedKey::F11) => Some("F11".into()),
        Key::Named(NamedKey::F12) => Some("F12".into()),
        Key::Character(s) => {
            let mut chars = s.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if ch.is_ascii_alphabetic() {
                Some(ch.to_ascii_uppercase().to_string())
            } else if ch.is_ascii_digit()
                || matches!(
                    ch,
                    '-' | '=' | '[' | ']' | ';' | '\'' | ',' | '.' | '/' | '`'
                )
            {
                Some(ch.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Maps a key event using `bindings`. `pressed == false` is a release (only matters for skip).
pub fn key_action(
    key: &Key,
    pressed: bool,
    repeat: bool,
    status: RunStatus,
    choices: &[Choice],
    hovered: Option<usize>,
    bindings: &KeyBindings,
) -> Option<Action> {
    let bound = key_to_binding(key).and_then(|name| bindings.action_for(&name));
    if bound == Some(BindableAction::Skip) {
        return (!repeat).then_some(Action::SkipHeld(pressed));
    }
    if !pressed || repeat {
        return None;
    }
    match key {
        Key::Named(NamedKey::Escape) => return Some(Action::TogglePause),
        Key::Named(NamedKey::ArrowUp) => {
            return Some(if status == RunStatus::WaitingForChoice {
                Action::MoveChoice(-1)
            } else {
                Action::ScrollBacklog(1)
            });
        }
        Key::Named(NamedKey::ArrowDown) => {
            return Some(if status == RunStatus::WaitingForChoice {
                Action::MoveChoice(1)
            } else {
                Action::ScrollBacklog(-1)
            });
        }
        Key::Named(NamedKey::ArrowLeft) => return Some(Action::AdjustSkipSpeed(-1)),
        Key::Named(NamedKey::ArrowRight) => return Some(Action::AdjustSkipSpeed(1)),
        Key::Named(NamedKey::PageUp) => return Some(Action::ScrollBacklog(4)),
        Key::Named(NamedKey::PageDown) => return Some(Action::ScrollBacklog(-4)),
        _ => {}
    }

    if let Some(action) = bound {
        return match action {
            BindableAction::Advance => confirm_action(status, choices, hovered),
            BindableAction::CycleLanguage => Some(Action::CycleLanguage),
            BindableAction::ToggleBilingual => Some(Action::ToggleBilingual),
            BindableAction::Backlog => Some(Action::ToggleBacklog),
            BindableAction::HideUi => Some(Action::ToggleHideUi),
            BindableAction::ToggleHint => Some(Action::ToggleHint),
            BindableAction::Auto => Some(Action::ToggleAuto),
            BindableAction::Skip => None,
            BindableAction::QuickSave => Some(Action::QuickSave),
            BindableAction::QuickLoad => Some(Action::QuickLoad),
            BindableAction::Fullscreen => Some(Action::ToggleFullscreen),
        };
    }

    match key {
        Key::Named(NamedKey::Enter) => confirm_action(status, choices, hovered),
        Key::Named(NamedKey::F11) => Some(Action::ToggleFullscreen),
        Key::Character(s) if status == RunStatus::WaitingForChoice => s
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=9).contains(n))
            .and_then(|n| pick(choices, n - 1)),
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
        let b = KeyBindings::default();
        let wait = RunStatus::WaitingForChoice;
        assert_eq!(
            key_action(&ch("1"), true, false, wait, &c, None, &b),
            Some(Action::Select(0))
        );
        assert_eq!(
            key_action(&ch("2"), true, false, wait, &c, None, &b),
            None,
            "disabled choice"
        );
        assert_eq!(
            key_action(&ch("3"), true, false, wait, &c, None, &b),
            Some(Action::Select(2))
        );
        assert_eq!(key_action(&ch("9"), true, false, wait, &c, None, &b), None);
        assert_eq!(
            key_action(
                &ch("1"),
                true,
                false,
                RunStatus::WaitingForInput,
                &c,
                None,
                &b
            ),
            None
        );
        assert_eq!(
            key_action(
                &Key::Named(NamedKey::ArrowUp),
                true,
                false,
                wait,
                &c,
                None,
                &b
            ),
            Some(Action::MoveChoice(-1))
        );
        assert_eq!(
            key_action(
                &Key::Named(NamedKey::ArrowDown),
                true,
                false,
                wait,
                &c,
                None,
                &b
            ),
            Some(Action::MoveChoice(1))
        );
    }

    #[test]
    fn hotkeys_and_repeat_filtering() {
        let s = RunStatus::WaitingForInput;
        let b = KeyBindings::default();
        let k = |key: Key| key_action(&key, true, false, s, &[], None, &b);
        assert_eq!(k(Key::Named(NamedKey::Space)), Some(Action::Advance));
        assert_eq!(k(Key::Named(NamedKey::Enter)), Some(Action::Advance));
        assert_eq!(k(Key::Named(NamedKey::Escape)), Some(Action::TogglePause));
        assert_eq!(k(Key::Named(NamedKey::F5)), Some(Action::QuickSave));
        assert_eq!(k(Key::Named(NamedKey::F9)), Some(Action::QuickLoad));
        assert_eq!(k(ch("L")), Some(Action::CycleLanguage));
        assert_eq!(
            key_action(&Key::Named(NamedKey::Space), true, true, s, &[], None, &b),
            None,
            "repeat ignored"
        );
        assert_eq!(
            key_action(&Key::Named(NamedKey::Space), false, false, s, &[], None, &b),
            None,
            "release ignored"
        );
        let ctrl = Key::Named(NamedKey::Control);
        assert_eq!(
            key_action(&ctrl, true, false, s, &[], None, &b),
            Some(Action::SkipHeld(true))
        );
        assert_eq!(
            key_action(&ctrl, false, false, s, &[], None, &b),
            Some(Action::SkipHeld(false))
        );
    }

    #[test]
    fn custom_keybindings_and_conflict_swap() {
        let mut b = KeyBindings::default();
        // Swapping Backlog ("B") with Auto ("A") preserves both without duplicates.
        b.set(BindableAction::Backlog, "A".into());
        assert_eq!(b.backlog, "A");
        assert_eq!(b.auto, "B");
        b.set(BindableAction::Skip, "Shift".into());

        let s = RunStatus::WaitingForInput;
        assert_eq!(
            key_action(&ch("a"), true, false, s, &[], None, &b),
            Some(Action::ToggleBacklog)
        );
        assert_eq!(
            key_action(&ch("b"), true, false, s, &[], None, &b),
            Some(Action::ToggleAuto)
        );
        assert_eq!(
            key_action(&Key::Named(NamedKey::Shift), true, false, s, &[], None, &b),
            Some(Action::SkipHeld(true))
        );
        assert_eq!(
            key_action(&Key::Named(NamedKey::Shift), false, false, s, &[], None, &b),
            Some(Action::SkipHeld(false))
        );
        assert_eq!(
            key_action(
                &Key::Named(NamedKey::Control),
                true,
                false,
                s,
                &[],
                None,
                &b
            ),
            None
        );
        assert_eq!(key_to_binding(&Key::Named(NamedKey::Escape)), None);
        assert_eq!(key_to_binding(&Key::Named(NamedKey::ArrowUp)), None);
    }
}
