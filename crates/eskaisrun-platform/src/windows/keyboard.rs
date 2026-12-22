//! Finds the key a shortcut means on the keyboard of the user.

use global_hotkey::hotkey::{Code, HotKey};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW,
};

/// Keys that type something: position, scan code, and virtual key on a US keyboard.
const TYPING_KEYS: [(Code, u32, u32); 47] = [
    (Code::Digit1, 0x02, 0x31),
    (Code::Digit2, 0x03, 0x32),
    (Code::Digit3, 0x04, 0x33),
    (Code::Digit4, 0x05, 0x34),
    (Code::Digit5, 0x06, 0x35),
    (Code::Digit6, 0x07, 0x36),
    (Code::Digit7, 0x08, 0x37),
    (Code::Digit8, 0x09, 0x38),
    (Code::Digit9, 0x0A, 0x39),
    (Code::Digit0, 0x0B, 0x30),
    (Code::Minus, 0x0C, 0xBD),
    (Code::Equal, 0x0D, 0xBB),
    (Code::KeyQ, 0x10, 0x51),
    (Code::KeyW, 0x11, 0x57),
    (Code::KeyE, 0x12, 0x45),
    (Code::KeyR, 0x13, 0x52),
    (Code::KeyT, 0x14, 0x54),
    (Code::KeyY, 0x15, 0x59),
    (Code::KeyU, 0x16, 0x55),
    (Code::KeyI, 0x17, 0x49),
    (Code::KeyO, 0x18, 0x4F),
    (Code::KeyP, 0x19, 0x50),
    (Code::BracketLeft, 0x1A, 0xDB),
    (Code::BracketRight, 0x1B, 0xDD),
    (Code::KeyA, 0x1E, 0x41),
    (Code::KeyS, 0x1F, 0x53),
    (Code::KeyD, 0x20, 0x44),
    (Code::KeyF, 0x21, 0x46),
    (Code::KeyG, 0x22, 0x47),
    (Code::KeyH, 0x23, 0x48),
    (Code::KeyJ, 0x24, 0x4A),
    (Code::KeyK, 0x25, 0x4B),
    (Code::KeyL, 0x26, 0x4C),
    (Code::Semicolon, 0x27, 0xBA),
    (Code::Quote, 0x28, 0xDE),
    (Code::Backquote, 0x29, 0xC0),
    (Code::Backslash, 0x2B, 0xDC),
    (Code::KeyZ, 0x2C, 0x5A),
    (Code::KeyX, 0x2D, 0x58),
    (Code::KeyC, 0x2E, 0x43),
    (Code::KeyV, 0x2F, 0x56),
    (Code::KeyB, 0x30, 0x42),
    (Code::KeyN, 0x31, 0x4E),
    (Code::KeyM, 0x32, 0x4D),
    (Code::Comma, 0x33, 0xBC),
    (Code::Period, 0x34, 0xBE),
    (Code::Slash, 0x35, 0xBF),
];

/// The shortcut to give to `global-hotkey` so that Windows waits for the key in that position.
///
/// Shortcuts are stored by position, but `global-hotkey` takes every keyboard for a US one.
/// There `Ctrl+Ñ`, stored as `control+Semicolon`, would wait for the key next to the P.
pub(super) fn on_this_keyboard(hotkey: HotKey) -> HotKey {
    let key = translate(hotkey.key, |scan| {
        // SAFETY: both take plain values, and zero means the current thread.
        unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, GetKeyboardLayout(0)) }
    });
    HotKey::new(Some(hotkey.mods), key)
}

/// `virtual_key` tells which virtual key a scan code is on the keyboard in use.
fn translate(key: Code, virtual_key: impl Fn(u32) -> u32) -> Code {
    let position = TYPING_KEYS.iter().find(|(code, _, _)| *code == key);
    let wanted = position.map(|(_, scan, _)| virtual_key(*scan));
    let named = TYPING_KEYS.iter().find(|(_, _, us_key)| Some(*us_key) == wanted);
    named.map_or(key, |(code, _, _)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys of a Spanish keyboard that differ from a US one.
    fn spanish(scan: u32) -> u32 {
        match scan {
            0x0C => 0xDB,
            0x0D => 0xDD,
            0x1A => 0xBA,
            0x1B => 0xBB,
            0x27 => 0xC0,
            0x28 => 0xDE,
            0x29 => 0xDC,
            0x2B => 0xBF,
            0x35 => 0xBD,
            _ => united_states(scan),
        }
    }

    fn united_states(scan: u32) -> u32 {
        TYPING_KEYS.iter().find(|(_, at, _)| *at == scan).map_or(0, |(_, _, key)| *key)
    }

    #[test]
    fn a_spanish_keyboard_waits_for_the_key_that_was_pressed() {
        // `global-hotkey` turns Backquote into the virtual key that is Ñ in Spanish.
        assert_eq!(translate(Code::Semicolon, spanish), Code::Backquote);
        assert_eq!(translate(Code::BracketLeft, spanish), Code::Semicolon);
        assert_eq!(translate(Code::KeyV, spanish), Code::KeyV);
        assert_eq!(translate(Code::Digit1, spanish), Code::Digit1);
    }

    #[test]
    fn different_keys_never_become_the_same() {
        let mut keys: Vec<_> =
            TYPING_KEYS.iter().map(|(key, _, _)| translate(*key, spanish).to_string()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), TYPING_KEYS.len());
    }

    #[test]
    fn a_us_keyboard_and_other_keys_stay_the_same() {
        for (key, _, _) in TYPING_KEYS {
            assert_eq!(translate(key, united_states), key);
        }
        assert_eq!(translate(Code::F2, spanish), Code::F2);
        assert_eq!(translate(Code::Space, spanish), Code::Space);
        assert_eq!(translate(Code::Slash, |_| 0xDF), Code::Slash, "a key without a name");
    }
}
