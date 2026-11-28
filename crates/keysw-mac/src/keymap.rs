//! OS-independent helpers for macOS virtual key codes and input-source
//! languages, unit-tested on every OS.

use keysw_core::Lang;

/// macOS virtual key code (kVK_*) -> the key's unshifted character on the US
/// layout. Key codes are physical positions, so this works for any layout.
pub fn keycode_to_base(code: u16) -> Option<char> {
    let c = match code {
        0 => 'a',
        1 => 's',
        2 => 'd',
        3 => 'f',
        4 => 'h',
        5 => 'g',
        6 => 'z',
        7 => 'x',
        8 => 'c',
        9 => 'v',
        11 => 'b',
        12 => 'q',
        13 => 'w',
        14 => 'e',
        15 => 'r',
        16 => 'y',
        17 => 't',
        18 => '1',
        19 => '2',
        20 => '3',
        21 => '4',
        22 => '6',
        23 => '5',
        24 => '=',
        25 => '9',
        26 => '7',
        27 => '-',
        28 => '8',
        29 => '0',
        30 => ']',
        31 => 'o',
        32 => 'u',
        33 => '[',
        34 => 'i',
        35 => 'p',
        37 => 'l',
        38 => 'j',
        39 => '\'',
        40 => 'k',
        41 => ';',
        42 => '\\',
        43 => ',',
        44 => '/',
        45 => 'n',
        46 => 'm',
        47 => '.',
        // ` on ANSI keyboards; on ISO keyboards 10 (§) and 50 are both
        // "the extra key", which the PC Cyrillic layouts use for ё / '.
        50 | 10 => '`',
        _ => return None,
    };
    Some(c)
}

pub const KC_RETURN: u16 = 36;
pub const KC_TAB: u16 = 48;
pub const KC_SPACE: u16 = 49;
pub const KC_DELETE: u16 = 51;
pub const KC_KEYPAD_ENTER: u16 = 76;
pub const KC_SHIFT: u16 = 56;
pub const KC_RIGHT_SHIFT: u16 = 60;

/// First language of a keyboard input source ("en", "uk", "ru-RU" …).
pub fn lang_from_code(code: &str) -> Option<Lang> {
    let primary = code.split(['-', '_']).next().unwrap_or("");
    match primary {
        "en" => Some(Lang::En),
        "uk" => Some(Lang::Uk),
        "ru" => Some(Lang::Ru),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycodes_cover_the_core_table() {
        let all: String = (0..128).filter_map(keycode_to_base).collect();
        for c in "`1234567890-=qwertyuiop[]\\asdfghjkl;'zxcvbnm,./".chars() {
            assert!(all.contains(c), "{c}");
        }
        assert_eq!(keycode_to_base(KC_SPACE), None);
        assert_eq!(keycode_to_base(KC_DELETE), None);
    }

    #[test]
    fn languages() {
        assert_eq!(lang_from_code("en"), Some(Lang::En));
        assert_eq!(lang_from_code("uk"), Some(Lang::Uk));
        assert_eq!(lang_from_code("ru-RU"), Some(Lang::Ru));
        assert_eq!(lang_from_code("de"), None);
    }
}
