//! Translate key presses and pastes into the bytes an xterm-compatible program expects.

use crate::Modes;

/// A key press as GPUI reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Key<'a> {
    /// GPUI's key name: a character such as `"a"` or `"/"`, or one of `"enter"`, `"backspace"`,
    /// `"tab"`, `"escape"`, `"space"`, `"up"`, `"down"`, `"left"`, `"right"`, `"home"`,
    /// `"end"`, `"pageup"`, `"pagedown"`, `"delete"`, `"insert"`, `"f1"` ..= `"f12"`.
    ///
    /// `&'a str` is a borrowed string slice; `'a` says the `Key` can't outlive the string
    /// it borrows from (the GPUI event), which the compiler checks.
    pub key: &'a str,
    /// The text the key produces, if any: `Some("A")` for shift-a, `Some("é")`.
    pub key_char: Option<&'a str>,
    /// Control is held.
    pub ctrl: bool,
    /// Alt (option on macOS) is held. It acts as Meta: it prefixes ESC to the unmodified key.
    pub alt: bool,
    /// Shift is held.
    pub shift: bool,
    /// The platform key (cmd on macOS, super elsewhere) is held.
    pub platform: bool,
}

/// Encode a key press the way xterm does.
///
/// # Arguments
///
/// * `key` - The key press.
/// * `modes` - The program's current modes; application cursor mode changes the arrow, home
///   and end keys.
///
/// # Returns
///
/// The bytes to send to the program, or `None` if the key isn't for it: platform (cmd)
/// shortcuts, which the app handles, and keys that produce nothing (a lone modifier).
///
/// # Examples
///
/// ```
/// use jake_term::Modes;
/// use jake_term::keys::{Key, encode};
///
/// let ctrl_c = Key { key: "c", ctrl: true, ..Key::default() };
/// assert_eq!(encode(&ctrl_c, &Modes::default()), Some(vec![0x03]));
///
/// let up = Key { key: "up", ..Key::default() };
/// let app_cursor = Modes { app_cursor: true, ..Modes::default() };
/// assert_eq!(encode(&up, &app_cursor), Some(b"\x1bOA".to_vec()));
/// ```
pub fn encode(key: &Key<'_>, modes: &Modes) -> Option<Vec<u8>> {
    if key.platform {
        return None;
    }
    encode_named(key, modes).or_else(|| encode_text(key))
}

/// Encode pasted text, wrapped in bracketed-paste markers when the program asked for them.
///
/// # Arguments
///
/// * `text` - The pasted text.
/// * `modes` - The program's current modes.
///
/// # Returns
///
/// With bracketed paste on: `ESC [200~`, the text without ESC and ETX bytes (so the paste
/// can't end the bracket early or interrupt the program), then `ESC [201~`. Otherwise the text
/// with line breaks turned into the carriage return the enter key sends.
///
/// # Examples
///
/// ```
/// use jake_term::Modes;
/// use jake_term::keys::encode_paste;
///
/// assert_eq!(encode_paste("a\nb", &Modes::default()), b"a\rb");
/// let bracketed = Modes { bracketed_paste: true, ..Modes::default() };
/// assert_eq!(encode_paste("a\nb", &bracketed), b"\x1b[200~a\nb\x1b[201~");
/// ```
pub fn encode_paste(text: &str, modes: &Modes) -> Vec<u8> {
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    // Byte-wise filtering is safe on UTF-8: ESC, ETX, CR and LF never occur inside a
    // multibyte character.
    if modes.bracketed_paste {
        let mut bytes = Vec::with_capacity(START.len() + text.len() + END.len());
        bytes.extend_from_slice(START);
        bytes.extend(text.bytes().filter(|&byte| byte != 0x1b && byte != 0x03));
        bytes.extend_from_slice(END);
        return bytes;
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut previous = 0;
    for byte in text.bytes() {
        match byte {
            // "\r\n" already sent its '\r'.
            b'\n' if previous == b'\r' => {}
            b'\n' => bytes.push(b'\r'),
            _ => bytes.push(byte),
        }
        previous = byte;
    }
    bytes
}

/// Keys with a fixed escape sequence or control byte.
fn encode_named(key: &Key<'_>, modes: &Modes) -> Option<Vec<u8>> {
    // xterm's modifier parameter: 1 plus a bit each for shift, alt and ctrl.
    let modifier = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.ctrl);
    let bytes = match key.key {
        "enter" => meta(key.alt, b"\r"),
        "tab" if key.shift => b"\x1b[Z".to_vec(),
        "tab" => meta(key.alt, b"\t"),
        "backspace" if key.ctrl => meta(key.alt, b"\x08"),
        "backspace" => meta(key.alt, b"\x7f"),
        "escape" => meta(key.alt, b"\x1b"),
        "up" => cursor_key(b'A', modifier, modes.app_cursor),
        "down" => cursor_key(b'B', modifier, modes.app_cursor),
        "right" => cursor_key(b'C', modifier, modes.app_cursor),
        "left" => cursor_key(b'D', modifier, modes.app_cursor),
        "home" => cursor_key(b'H', modifier, modes.app_cursor),
        "end" => cursor_key(b'F', modifier, modes.app_cursor),
        "insert" => tilde_key(2, modifier),
        "delete" => tilde_key(3, modifier),
        "pageup" => tilde_key(5, modifier),
        "pagedown" => tilde_key(6, modifier),
        // F1-F4 are SS3 keys in every mode.
        "f1" => cursor_key(b'P', modifier, true),
        "f2" => cursor_key(b'Q', modifier, true),
        "f3" => cursor_key(b'R', modifier, true),
        "f4" => cursor_key(b'S', modifier, true),
        "f5" => tilde_key(15, modifier),
        "f6" => tilde_key(17, modifier),
        "f7" => tilde_key(18, modifier),
        "f8" => tilde_key(19, modifier),
        "f9" => tilde_key(20, modifier),
        "f10" => tilde_key(21, modifier),
        "f11" => tilde_key(23, modifier),
        "f12" => tilde_key(24, modifier),
        _ => return None,
    };
    Some(bytes)
}

/// Keys that produce text, with ctrl turning them into control bytes and alt prefixing ESC.
fn encode_text(key: &Key<'_>) -> Option<Vec<u8>> {
    let base = if key.key == "space" { " " } else { key.key };
    if !key.ctrl && !key.alt {
        let text = key.key_char.or_else(|| single_char(base).map(|_| base))?;
        return Some(text.as_bytes().to_vec());
    }
    // With ctrl or alt, `key_char` may be empty (ctrl) or a layout symbol (option-b is "∫" on
    // macOS), so the unmodified key name decides.
    let Some(mut character) = single_char(base) else {
        return key.key_char.map(|text| meta(key.alt, text.as_bytes()));
    };
    if key.shift {
        character = character.to_ascii_uppercase();
    }
    let control = key.ctrl.then(|| control_byte(character)).flatten();
    let bytes = match control {
        Some(byte) => meta(key.alt, &[byte]),
        None => meta(key.alt, character.encode_utf8(&mut [0; 4]).as_bytes()),
    };
    Some(bytes)
}

/// The only character of `text`, if it has exactly one.
fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    // A `let ... else` pattern match: bind both or bail out, like unpacking a 2-tuple in Python.
    let (Some(character), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some(character)
}

/// The C0 control byte xterm sends for ctrl plus `character`, if there is one.
fn control_byte(character: char) -> Option<u8> {
    match character {
        // Letters map onto 0x01..=0x1a; `as u8` is exact because the range is ASCII.
        'a'..='z' => Some(character as u8 - b'a' + 1),
        'A'..='Z' => Some(character as u8 - b'A' + 1),
        '@' | ' ' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// `bytes`, prefixed with ESC when alt acts as Meta.
fn meta(alt: bool, bytes: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(bytes.len() + 1);
    if alt {
        encoded.push(0x1b);
    }
    encoded.extend_from_slice(bytes);
    encoded
}

/// `ESC [ 1 ; m x` with modifiers, else `ESC O x` in application mode or `ESC [ x`.
fn cursor_key(final_byte: u8, modifier: u8, application: bool) -> Vec<u8> {
    if modifier > 1 {
        format!("\x1b[1;{modifier}{}", char::from(final_byte)).into_bytes()
    } else if application {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

/// `ESC [ n ~`, or `ESC [ n ; m ~` with modifiers.
fn tilde_key(number: u8, modifier: u8) -> Vec<u8> {
    if modifier > 1 {
        format!("\x1b[{number};{modifier}~").into_bytes()
    } else {
        format!("\x1b[{number}~").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str) -> Key<'_> {
        Key {
            key,
            ..Key::default()
        }
    }

    fn encoded(key: Key<'_>) -> Option<Vec<u8>> {
        encode(&key, &Modes::default())
    }

    #[test]
    fn ctrl_c_is_etx() {
        let key = Key {
            ctrl: true,
            ..press("c")
        };

        assert_eq!(encoded(key), Some(vec![0x03]));
    }

    #[test]
    fn editing_keys_send_their_control_bytes() {
        assert_eq!(encoded(press("enter")), Some(b"\r".to_vec()));
        assert_eq!(encoded(press("backspace")), Some(vec![0x7f]));
        assert_eq!(encoded(press("tab")), Some(b"\t".to_vec()));
        assert_eq!(encoded(press("escape")), Some(vec![0x1b]));
    }

    #[test]
    fn arrows_honor_application_cursor_mode() {
        let app_cursor = Modes {
            app_cursor: true,
            ..Modes::default()
        };

        assert_eq!(encoded(press("up")), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(&press("up"), &app_cursor), Some(b"\x1bOA".to_vec()));
        assert_eq!(
            encode(&press("home"), &app_cursor),
            Some(b"\x1bOH".to_vec())
        );
    }

    #[test]
    fn modified_arrows_use_the_csi_parameter_form() {
        let ctrl_up = Key {
            ctrl: true,
            ..press("up")
        };
        let app_cursor = Modes {
            app_cursor: true,
            ..Modes::default()
        };

        assert_eq!(encode(&ctrl_up, &app_cursor), Some(b"\x1b[1;5A".to_vec()));
    }

    #[test]
    fn alt_prefixes_escape_to_the_unmodified_key() {
        let alt_b = Key {
            key_char: Some("\u{222b}"),
            alt: true,
            ..press("b")
        };
        let alt_enter = Key {
            alt: true,
            ..press("enter")
        };

        assert_eq!(encoded(alt_b), Some(b"\x1bb".to_vec()));
        assert_eq!(encoded(alt_enter), Some(b"\x1b\r".to_vec()));
    }

    #[test]
    fn shift_tab_is_back_tab() {
        let key = Key {
            shift: true,
            ..press("tab")
        };

        assert_eq!(encoded(key), Some(b"\x1b[Z".to_vec()));
    }

    #[test]
    fn function_keys_follow_xterm() {
        let shift_f5 = Key {
            shift: true,
            ..press("f5")
        };

        assert_eq!(encoded(press("f1")), Some(b"\x1bOP".to_vec()));
        assert_eq!(encoded(press("f12")), Some(b"\x1b[24~".to_vec()));
        assert_eq!(encoded(shift_f5), Some(b"\x1b[15;2~".to_vec()));
    }

    #[test]
    fn navigation_keys_use_tilde_sequences() {
        assert_eq!(encoded(press("pageup")), Some(b"\x1b[5~".to_vec()));
        assert_eq!(encoded(press("pagedown")), Some(b"\x1b[6~".to_vec()));
        assert_eq!(encoded(press("delete")), Some(b"\x1b[3~".to_vec()));
        assert_eq!(encoded(press("insert")), Some(b"\x1b[2~".to_vec()));
    }

    #[test]
    fn plain_characters_send_key_char() {
        let shifted = Key {
            key_char: Some("A"),
            shift: true,
            ..press("a")
        };
        let accented = Key {
            key_char: Some("\u{e9}"),
            ..press("e")
        };
        let space = Key {
            key_char: Some(" "),
            ..press("space")
        };

        assert_eq!(encoded(shifted), Some(b"A".to_vec()));
        assert_eq!(encoded(accented), Some("\u{e9}".as_bytes().to_vec()));
        assert_eq!(encoded(space), Some(b" ".to_vec()));
    }

    #[test]
    fn ctrl_symbols_map_to_c0_bytes() {
        let ctrl = |key| Key {
            ctrl: true,
            ..press(key)
        };

        assert_eq!(encoded(ctrl("space")), Some(vec![0x00]));
        assert_eq!(encoded(ctrl("[")), Some(vec![0x1b]));
        assert_eq!(encoded(ctrl("/")), Some(vec![0x1f]));
        assert_eq!(encoded(ctrl("1")), Some(b"1".to_vec()));
    }

    #[test]
    fn platform_keys_belong_to_the_app() {
        let cmd_c = Key {
            platform: true,
            ..press("c")
        };
        let cmd_up = Key {
            platform: true,
            ..press("up")
        };

        assert_eq!(encoded(cmd_c), None);
        assert_eq!(encoded(cmd_up), None);
    }

    #[test]
    fn keys_without_text_send_nothing() {
        assert_eq!(encoded(press("shift")), None);
    }

    #[test]
    fn bracketed_paste_wraps_and_strips_escapes() {
        let modes = Modes {
            bracketed_paste: true,
            ..Modes::default()
        };

        assert_eq!(
            encode_paste("hi\x1b[201~\x03there", &modes),
            b"\x1b[200~hi[201~there\x1b[201~"
        );
    }

    #[test]
    fn plain_paste_turns_newlines_into_carriage_returns() {
        assert_eq!(
            encode_paste("a\nb\r\nc\rd", &Modes::default()),
            b"a\rb\rc\rd"
        );
    }
}
