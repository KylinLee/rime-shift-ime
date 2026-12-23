//! Symbol mapping and full/half-width conversion for the pending stream.
//!
//! Scope (confirmed 2026-12-07): Chinese/English IME with the common Chinese
//! QWERTY keyboard. The physical-key mapping is intentionally fixed and does
//! not read the active HKL. Non-QWERTY layouts, AltGr characters, and dead keys
//! are outside the supported product scope.
//!
//! The table is the single source of truth for both TSF and replay so a
//! recorded trace stays reproducible. It will move to YAML in M08/M11.

/// Returns `(unshifted, shifted)` half-width characters for a physical key.
pub fn symbol_pair(vk: u32) -> Option<(char, char)> {
    let pair = match vk {
        0x30 => ('0', ')'),
        0x31 => ('1', '!'),
        0x32 => ('2', '@'),
        0x33 => ('3', '#'),
        0x34 => ('4', '$'),
        0x35 => ('5', '%'),
        0x36 => ('6', '^'),
        0x37 => ('7', '&'),
        0x38 => ('8', '*'),
        0x39 => ('9', '('),
        0xBA => (';', ':'),
        0xBB => ('=', '+'),
        0xBC => (',', '<'),
        0xBD => ('-', '_'),
        0xBE => ('.', '>'),
        0xBF => ('/', '?'),
        0xC0 => ('`', '~'),
        0xDB => ('[', '{'),
        0xDC => ('\\', '|'),
        0xDD => (']', '}'),
        0xDE => ('\'', '"'),
        0xE2 => ('<', '>'),
        _ => return None,
    };
    Some(pair)
}

pub fn symbol_char(vk: u32, shift: bool) -> Option<char> {
    if let Some((plain, shifted)) = symbol_pair(vk) {
        return Some(if shift { shifted } else { plain });
    }
    match vk {
        0x6A => Some('*'),
        0x6B => Some('+'),
        0x6D => Some('-'),
        0x6E => Some('.'),
        0x6F => Some('/'),
        _ => None,
    }
}

/// Maps a half-width punctuation character to its Chinese-mode display form.
///
/// `previous` is the character before the insertion point, used only for quote
/// pairing. `None` means a plain ASCII symbol that is never flipped.
pub fn chinese_symbol(half: char, previous: Option<char>) -> Option<String> {
    let symbol = match half {
        ',' => "，",
        '.' => "。",
        ';' => "；",
        ':' => "：",
        '!' => "！",
        '?' => "？",
        '<' => "《",
        '>' => "》",
        '[' => "【",
        ']' => "】",
        '{' => "『",
        '}' => "』",
        '(' => "（",
        ')' => "）",
        '\'' => {
            if quote_is_open(previous) {
                "‘"
            } else {
                "’"
            }
        }
        '"' => {
            if quote_is_open(previous) {
                "“"
            } else {
                "”"
            }
        }
        _ => return None,
    };
    Some(symbol.to_owned())
}

/// Flips Chinese-mode punctuation back to half-width for C→E raw output.
pub fn flip_to_halfwidth(text: &str) -> String {
    let mut flipped = String::with_capacity(text.len());
    for ch in text.chars() {
        let replacement = match ch {
            '，' => ',',
            '。' => '.',
            '；' => ';',
            '：' => ':',
            '！' => '!',
            '？' => '?',
            '《' => '<',
            '》' => '>',
            '【' => '[',
            '】' => ']',
            '『' => '{',
            '』' => '}',
            '（' => '(',
            '）' => ')',
            '‘' | '’' => '\'',
            '“' | '”' => '"',
            other => other,
        };
        flipped.push(replacement);
    }
    flipped
}

fn quote_is_open(previous: Option<char>) -> bool {
    previous.is_none_or(|ch| ch.is_whitespace() || !ch.is_alphanumeric() || "([{（【《〈“‘「『".contains(ch))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOUBLE_SYMBOL_KEYS: &[u32] = &[
        0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, 0xDB,
        0xDC, 0xDD, 0xDE, 0xE2,
    ];

    #[test]
    fn every_double_symbol_key_changes_with_shift() {
        for vk in DOUBLE_SYMBOL_KEYS {
            let plain = symbol_char(*vk, false).expect("plain symbol");
            let shifted = symbol_char(*vk, true).expect("shifted symbol");
            assert_ne!(plain, shifted, "vk=0x{vk:02X} produced {plain:?} twice");
        }
    }

    #[test]
    fn every_double_symbol_key_has_a_distinct_chinese_output() {
        for vk in DOUBLE_SYMBOL_KEYS {
            let (plain, shifted) = symbol_pair(*vk).expect("pair");
            let plain_output = chinese_symbol(plain, None).unwrap_or_else(|| plain.to_string());
            let shifted_output = chinese_symbol(shifted, None).unwrap_or_else(|| shifted.to_string());
            assert_ne!(
                plain_output, shifted_output,
                "vk=0x{vk:02X} produced {plain_output:?} twice"
            );
        }
    }

    #[test]
    fn maps_common_shifted_symbols() {
        assert_eq!(symbol_char(0xBA, false), Some(';'));
        assert_eq!(symbol_char(0xBA, true), Some(':'));
        assert_eq!(symbol_char(0xBC, false), Some(','));
        assert_eq!(symbol_char(0xBC, true), Some('<'));
        assert_eq!(symbol_char(0x31, true), Some('!'));
        assert_eq!(symbol_char(0x32, true), Some('@'));
        assert_eq!(symbol_char(0xDE, true), Some('"'));
    }

    #[test]
    fn maps_chinese_punctuation() {
        assert_eq!(chinese_symbol(',', None).as_deref(), Some("，"));
        assert_eq!(chinese_symbol('.', None).as_deref(), Some("。"));
        assert_eq!(chinese_symbol(':', None).as_deref(), Some("："));
        assert_eq!(chinese_symbol('?', None).as_deref(), Some("？"));
        assert_eq!(chinese_symbol('+', None), None);
        assert_eq!(chinese_symbol('/', None), None);
    }

    #[test]
    fn pairs_quotes_by_context() {
        assert_eq!(chinese_symbol('\'', None).as_deref(), Some("‘"));
        assert_eq!(chinese_symbol('\'', Some('a')).as_deref(), Some("’"));
        assert_eq!(chinese_symbol('"', Some('，')).as_deref(), Some("“"));
        assert_eq!(chinese_symbol('"', Some('a')).as_deref(), Some("”"));
    }

    #[test]
    fn flips_chinese_punctuation() {
        assert_eq!(flip_to_halfwidth("你好，世界。"), "你好,世界.");
        assert_eq!(flip_to_halfwidth("【测试】《书》"), "[测试]<书>");
        assert_eq!(flip_to_halfwidth("‘a’ “b”"), "'a' \"b\"");
        assert_eq!(flip_to_halfwidth("a+b"), "a+b");
    }
}
