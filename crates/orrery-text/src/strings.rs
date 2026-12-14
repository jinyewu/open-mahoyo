//! Localized UI chrome strings.

use orrery_core::Language;

pub fn language_label(lang: Language) -> &'static str {
    match lang {
        Language::ZhHans => "简体中文",
        Language::ZhHant => "繁體中文",
        Language::Ja => "日本語",
        Language::En => "English",
    }
}

pub fn hint_text(lang: Language) -> &'static str {
    match lang {
        Language::ZhHans => "L 切换语言 · F5 快存 · F9 快读 · Esc 退出",
        Language::ZhHant => "L 切換語言 · F5 快存 · F9 快讀 · Esc 離開",
        Language::Ja => "L 言語切替 · F5 セーブ · F9 ロード · Esc 終了",
        Language::En => "L Language · F5 Save · F9 Load · Esc Quit",
    }
}

/// Transient host notifications shown as a toast under the hint pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiMessage {
    QuickSaved,
    QuickLoaded,
    NoQuickSave,
    SaveFailed,
    LoadFailed,
    LanguageChanged,
    AutoToggled,
    EngineError,
}

impl UiMessage {
    pub fn text(self, lang: Language) -> &'static str {
        use Language::*;
        use UiMessage::*;
        match (self, lang) {
            (QuickSaved, ZhHans) => "已快速存档",
            (QuickSaved, ZhHant) => "已快速存檔",
            (QuickSaved, Ja) => "クイックセーブしました",
            (QuickSaved, En) => "Quick saved",
            (QuickLoaded, ZhHans) => "已读取快速存档",
            (QuickLoaded, ZhHant) => "已讀取快速存檔",
            (QuickLoaded, Ja) => "クイックロードしました",
            (QuickLoaded, En) => "Quick loaded",
            (NoQuickSave, ZhHans) => "没有快速存档",
            (NoQuickSave, ZhHant) => "沒有快速存檔",
            (NoQuickSave, Ja) => "クイックセーブがありません",
            (NoQuickSave, En) => "No quick save yet",
            (SaveFailed, ZhHans) => "存档失败",
            (SaveFailed, ZhHant) => "存檔失敗",
            (SaveFailed, Ja) => "セーブに失敗しました",
            (SaveFailed, En) => "Save failed",
            (LoadFailed, ZhHans) => "读档失败",
            (LoadFailed, ZhHant) => "讀檔失敗",
            (LoadFailed, Ja) => "ロードに失敗しました",
            (LoadFailed, En) => "Load failed",
            (LanguageChanged, l) => language_label(l),
            (AutoToggled, ZhHans) => "自动模式切换",
            (AutoToggled, ZhHant) => "自動模式切換",
            (AutoToggled, Ja) => "オートモード切替",
            (AutoToggled, En) => "Auto mode toggled",
            (EngineError, ZhHans) => "脚本执行出错（详见日志）",
            (EngineError, ZhHant) => "腳本執行出錯（詳見日誌）",
            (EngineError, Ja) => "スクリプトエラー（ログ参照）",
            (EngineError, En) => "Script error (see log)",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_strings() {
        for lang in Language::all() {
            assert!(!language_label(lang).is_empty());
            assert!(hint_text(lang).contains("F5"));
            assert!(!UiMessage::QuickSaved.text(lang).is_empty());
        }
        assert_eq!(UiMessage::LanguageChanged.text(Language::Ja), "日本語");
    }
}
