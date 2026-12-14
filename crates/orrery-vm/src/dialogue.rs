//! The Steam tables hold prose and inline markup. They have no separate
//! speaker column. Only use identified voice families, never guess a narrator.
use orrery_core::{AssetId, Language};

pub fn speaker(voice: &AssetId, language: Language) -> Option<&'static str> {
    let family = voice.as_str().split_once('_')?.0;
    let en = language == Language::En;
    Some(match family {
        "a10" | "a11" => {
            if en {
                "Aoko"
            } else {
                "青子"
            }
        }
        "a30" => {
            if en {
                "Soujyuro"
            } else {
                "草十郎"
            }
        }
        "a40" => {
            if en {
                "Alice"
            } else {
                "有珠"
            }
        }
        "b60" => {
            if en {
                "Yamasiro"
            } else {
                "山城"
            }
        }
        _ => return None,
    })
}

// Render ruby bases as plain text until the text contract supports annotation runs.
pub fn plain_text(mut raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    while !raw.is_empty() {
        if let Some(rest) = raw.strip_prefix('<')
            && let Some((tag, tail)) = rest.split_once('>')
        {
            if let Some((base, _)) = tag.split_once('|') {
                out.push_str(base);
                raw = tail;
                continue;
            }
            if matches!(tag, "i" | "/i" | "I" | "/I" | "fr") {
                raw = tail;
                continue;
            }
        }
        if let Some(rest) = raw.strip_prefix('@') {
            match rest.as_bytes() {
                [b'@', ..] => {
                    out.push('@');
                    raw = &rest[1..];
                    continue;
                }
                [b'n' | b'x' | b'o' | b'i' | b'r' | b'z', ..] => {
                    raw = &rest[1..];
                    continue;
                }
                [b'c' | b'a', b'0'..=b'9', ..] => {
                    raw = &rest[2..];
                    continue;
                }
                _ => {}
            }
        }
        let c = raw.chars().next().unwrap();
        out.push(if c == '^' { '\n' } else { c });
        raw = &raw[c.len_utf8()..];
    }
    out
}
