//! Font-agnostic line wrapping for CJK / Japanese / English with basic kinsoku shori
//! (禁則処理): closing punctuation never starts a line (it hangs instead, ぶら下げ),
//! opening brackets never end a line.

/// A wrapped line as a char-index range `[start, end)` (trailing spaces excluded).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub start: usize,
    pub end: usize,
    pub width: f32,
}

/// Max consecutive punctuation marks allowed to hang past the right margin.
const MAX_HANG: usize = 2;

/// Characters that must not begin a line (行頭禁則).
pub fn is_line_start_forbidden(c: char) -> bool {
    matches!(
        c,
        '、' | '。'
            | '，'
            | '．'
            | '！'
            | '？'
            | '：'
            | '；'
            | '）'
            | '］'
            | '｝'
            | '」'
            | '』'
            | '】'
            | '〕'
            | '〉'
            | '》'
            | '〙'
            | '〗'
            | '”'
            | '’'
            | '・'
            | 'ー'
            | '々'
            | 'ゝ'
            | 'ゞ'
            | 'ヽ'
            | 'ヾ'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ヮ'
            | 'ヵ'
            | 'ヶ'
            | '〜'
            | '～'
            | '.'
            | ','
            | '!'
            | '?'
            | ':'
            | ';'
            | ')'
            | ']'
            | '}'
            | '%'
            | '…'
            | '‥'
    )
}

/// Characters that must not end a line (行末禁則).
pub fn is_line_end_forbidden(c: char) -> bool {
    matches!(
        c,
        '（' | '［'
            | '｛'
            | '「'
            | '『'
            | '【'
            | '〔'
            | '〈'
            | '《'
            | '〘'
            | '〖'
            | '“'
            | '‘'
            | '('
            | '['
            | '{'
    )
}

/// Ideographs, kana, fullwidth forms and CJK punctuation: break opportunities on both sides.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FDF   // radicals
        | 0x3000..=0x30FF // CJK symbols & punctuation, hiragana, katakana
        | 0x3100..=0x31FF // bopomofo, katakana ext
        | 0x3400..=0x4DBF // ext A
        | 0x4E00..=0x9FFF // unified ideographs
        | 0xF900..=0xFAFF // compatibility ideographs
        | 0xFE30..=0xFE4F // compatibility forms
        | 0xFF00..=0xFFEF // half/fullwidth forms
        | 0x20000..=0x3134F
    ) || matches!(c, '…' | '‥' | '“' | '”' | '‘' | '’' | '―' | '—')
}

/// Whether a line may break between `chars[i - 1]` and `chars[i]`.
pub fn can_break_before(chars: &[char], i: usize) -> bool {
    if i == 0 || i >= chars.len() {
        return false;
    }
    let (prev, cur) = (chars[i - 1], chars[i]);
    if cur.is_whitespace() || is_line_start_forbidden(cur) || is_line_end_forbidden(prev) {
        return false;
    }
    prev.is_whitespace() || is_cjk(prev) || is_cjk(cur)
}

fn line(chars: &[char], start: usize, end: usize, adv: &mut impl FnMut(char) -> f32) -> Line {
    let mut end = end.max(start);
    while end > start && chars[end - 1].is_whitespace() {
        end -= 1;
    }
    let width = chars[start..end].iter().map(|&c| adv(c)).sum();
    Line { start, end, width }
}

/// Greedy wrap of `chars` into lines no wider than `max_width` (except hanging punctuation).
/// `\n` forces a break. `adv` returns each char's advance width.
pub fn wrap_lines(chars: &[char], max_width: f32, mut adv: impl FnMut(char) -> f32) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut width = 0.0f32;
    let mut last_break: Option<usize> = None;
    let mut hang = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            lines.push(line(chars, start, i, &mut adv));
            start = i + 1;
            width = 0.0;
            last_break = None;
            hang = 0;
            i += 1;
            continue;
        }
        if i > start && can_break_before(chars, i) {
            last_break = Some(i);
        }
        let w = adv(c);
        if width + w > max_width && i > start && !c.is_whitespace() {
            if is_line_start_forbidden(c) && hang < MAX_HANG {
                hang += 1; // ぶら下げ: let closing punctuation overhang the margin
            } else {
                let brk = match last_break {
                    Some(b) if b > start => b,
                    // No opportunity (long latin word): hard break, avoiding a dangling opener.
                    _ if i - 1 > start && is_line_end_forbidden(chars[i - 1]) => i - 1,
                    _ => i,
                };
                lines.push(line(chars, start, brk, &mut adv));
                start = brk;
                while start < i && chars[start].is_whitespace() {
                    start += 1;
                }
                width = chars[start..i].iter().map(|&ch| adv(ch)).sum();
                last_break = (start + 1..=i).rev().find(|&j| can_break_before(chars, j));
                hang = 0;
            }
        }
        width += w;
        i += 1;
    }
    if start < chars.len() {
        lines.push(line(chars, start, chars.len(), &mut adv));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(s: &str, max: f32) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        wrap_lines(&chars, max, |_| 1.0)
            .iter()
            .map(|l| chars[l.start..l.end].iter().collect())
            .collect()
    }

    #[test]
    fn cjk_breaks_anywhere() {
        assert_eq!(
            wrap("あいうえおかきくけこ", 4.0),
            ["あいうえ", "おかきく", "けこ"]
        );
        assert_eq!(wrap("魔法使之夜", 2.0), ["魔法", "使之", "夜"]);
    }

    #[test]
    fn closing_punctuation_hangs_instead_of_starting_a_line() {
        assert_eq!(wrap("あいう。えお", 3.0), ["あいう。", "えお"]);
        assert_eq!(wrap("你好，世界！", 2.0), ["你好，", "世界！"]);
        assert_eq!(wrap("あいう。」えお", 3.0), ["あいう。」", "えお"]);
    }

    #[test]
    fn hanging_is_bounded() {
        let lines = wrap("あ。。。。", 1.0);
        assert!(lines.len() >= 2, "{lines:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= 1 + MAX_HANG));
    }

    #[test]
    fn opening_bracket_never_ends_a_line() {
        assert_eq!(wrap("あい「うえ」", 3.0), ["あい", "「うえ」"]);
        for l in wrap("これは「魔法使いの夜」という物語です", 5.0) {
            assert!(!is_line_end_forbidden(l.chars().last().unwrap()), "{l}");
            assert!(!is_line_start_forbidden(l.chars().next().unwrap()), "{l}");
        }
    }

    #[test]
    fn english_wraps_at_spaces() {
        assert_eq!(wrap("hello world foo", 11.0), ["hello world", "foo"]);
        assert_eq!(
            wrap("the witch on the holy night", 10.0),
            ["the witch", "on the", "holy night"]
        );
    }

    #[test]
    fn long_latin_word_hard_breaks() {
        assert_eq!(wrap("abcdefgh", 3.0), ["abc", "def", "gh"]);
    }

    #[test]
    fn english_punctuation_does_not_start_line() {
        assert_eq!(wrap("Aoko, Alice", 5.0), ["Aoko,", "Alice"]);
    }

    #[test]
    fn explicit_newlines_and_mixed_scripts() {
        assert_eq!(wrap("あい\nう", 10.0), ["あい", "う"]);
        assert_eq!(wrap("蒼崎青子はAoko", 6.0), ["蒼崎青子は", "Aoko"]);
    }

    #[test]
    fn widths_and_empty_input() {
        let chars: Vec<char> = "ab cd".chars().collect();
        let lines = wrap_lines(&chars, 3.0, |c| if c == ' ' { 0.5 } else { 1.0 });
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].width, 2.0, "trailing space excluded");
        assert!(wrap_lines(&[], 10.0, |_| 1.0).is_empty());
    }
}
