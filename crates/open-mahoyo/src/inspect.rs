//! `--inspect <game_dir>` terminal report.

use mahoyo_core::InspectionReport;
use std::fmt::Write;

fn mark(ok: bool) -> &'static str {
    if ok { "✔" } else { "✘" }
}

pub fn format_report(r: &InspectionReport) -> String {
    let mut s = String::new();
    let langs = if r.languages_detected.is_empty() {
        "(none)".to_owned()
    } else {
        r.languages_detected
            .iter()
            .map(|l| l.code())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(s, "open-mahoyo · Steam 1.1 game directory inspection");
    let _ = writeln!(s, "────────────────────────────────────────────");
    let _ = writeln!(s, "  Game root        {}", r.game_root);
    let _ = writeln!(
        s,
        "  Executable       {} {}",
        mark(r.exe_found),
        if r.exe_found { "found" } else { "missing" }
    );
    let _ = writeln!(
        s,
        "  SHA-256          {}",
        r.exe_sha256.as_deref().unwrap_or("-")
    );
    let _ = writeln!(
        s,
        "  Steam 1.1 build  {} {}",
        mark(r.exe_matches_steam11),
        if r.exe_matches_steam11 {
            "verified"
        } else {
            "not verified"
        }
    );
    let _ = writeln!(s, "  HFA archives     {}", r.hfa_count);
    let _ = writeln!(s, "  Archive entries  {}", r.total_entries);
    let _ = writeln!(
        s,
        "  CHS scripts      {} parsed, {} failed {}",
        r.chs_parsed,
        r.chs_failed,
        mark(r.chs_failed == 0 && r.chs_parsed > 0)
    );
    let _ = writeln!(s, "  Languages        {langs}");
    if !r.sample_entries.is_empty() {
        let _ = writeln!(s, "  Sample entries");
        for e in &r.sample_entries {
            let _ = writeln!(s, "    · {e}");
        }
    }
    if !r.notes.is_empty() {
        let _ = writeln!(s, "  Notes");
        for n in &r.notes {
            let _ = writeln!(s, "    · {n}");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use mahoyo_core::Language;

    #[test]
    fn report_lists_key_facts() {
        let r = InspectionReport {
            game_root: "/games/mahoyo".into(),
            exe_found: true,
            exe_sha256: Some("abc".into()),
            exe_matches_steam11: true,
            hfa_count: 12,
            total_entries: 3456,
            chs_parsed: 100,
            chs_failed: 0,
            languages_detected: vec![Language::Ja, Language::ZhHans],
            sample_entries: vec!["bg/a.png".into()],
            notes: vec!["ok".into()],
        };
        let out = format_report(&r);
        for needle in [
            "/games/mahoyo",
            "✔ verified",
            "3456",
            "100 parsed, 0 failed",
            "ja, zh-Hans",
            "bg/a.png",
        ] {
            assert!(out.contains(needle), "missing {needle} in\n{out}");
        }
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"hfa_count\":12"));
    }
}
