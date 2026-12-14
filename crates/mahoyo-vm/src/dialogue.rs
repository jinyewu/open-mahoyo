//! The Steam tables hold prose and inline markup. They have no separate
//! speaker column. Only use identified voice families, never guess a narrator.
use mahoyo_core::{AssetId, Language};

pub fn speaker(voice: &AssetId, language: Language) -> Option<&'static str> {
    let family = voice.as_str().rsplit('/').next()?.split_once('_')?.0;
    // VPLY families align with the aok/tou/sou/ari/... sprite changes.
    // Keep the displayed short names consistent with each Steam translation.
    let [ja, en, hans, hant] = match family.to_ascii_lowercase().as_str() {
        "a10" | "a11" => ["青子", "Aoko", "青子", "青子"],
        "a20" | "a21" => ["橙子", "Touko", "橙子", "橙子"],
        "a30" => ["草十郎", "Soujyuro", "草十郎", "草十郎"],
        "a40" => ["有珠", "Alice", "有珠", "有珠"],
        "a50" => ["ベオ", "Beo", "贝奥", "貝奧"],
        "b10" | "b11" => ["金鹿", "Kojika", "金鹿", "金鹿"],
        "b20" => ["唯架", "Yuika", "唯架", "唯架"],
        "b30" => ["律架", "Ritsuka", "律架", "律架"],
        "b40" | "b41" => ["詠梨", "Eiri", "咏梨", "詠梨"],
        "b50" => ["芳助", "Housuke", "芳助", "芳助"],
        "b60" => ["山城", "Yamasiro", "山城", "山城"],
        "b70" => ["鳶丸", "Tobimaru", "鸢丸", "鳶丸"],
        "b80" | "b81" => ["リデル", "Riddell", "莉黛尔", "莉黛爾"],
        "b90" => ["土桔", "Tokitsu", "土桔", "土桔"],
        "ba0" => ["ロビン", "Robin", "罗宾", "羅賓"],
        _ => return None,
    };
    Some(match language {
        Language::Ja => ja,
        Language::En => en,
        Language::ZhHans => hans,
        Language::ZhHant => hant,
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
                [b'e' | b'k' | b'n' | b'x' | b'o' | b'i' | b'r' | b'z', ..] => {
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
