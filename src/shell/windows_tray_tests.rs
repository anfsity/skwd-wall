use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};

use super::{HotkeyConfig, parse_hotkey_spec};

#[test]
fn parses_ctrl_win_t_hotkey() {
    assert_eq!(
        parse_hotkey_spec("ctrl+win+t"),
        HotkeyConfig::Bind {
            mods: (MOD_CONTROL | MOD_WIN | MOD_NOREPEAT).0,
            vk: u32::from(b'T'),
            label: String::from("Ctrl+Win+T"),
        }
    );
}

#[test]
fn parses_function_keys_and_modifier_aliases() {
    assert_eq!(
        parse_hotkey_spec("Super + Shift + F9"),
        HotkeyConfig::Bind {
            mods: (MOD_SHIFT | MOD_WIN | MOD_NOREPEAT).0,
            vk: 0x78,
            label: String::from("Shift+Win+F9"),
        }
    );
    assert_eq!(
        parse_hotkey_spec("control+alt+space"),
        HotkeyConfig::Bind {
            mods: (MOD_CONTROL | MOD_ALT | MOD_NOREPEAT).0,
            vk: 0x20,
            label: String::from("Ctrl+Alt+Space"),
        }
    );
}

#[test]
fn supports_disabling_global_hotkey() {
    assert_eq!(parse_hotkey_spec("off"), HotkeyConfig::Disabled);
    assert_eq!(parse_hotkey_spec("none"), HotkeyConfig::Disabled);
    assert_eq!(parse_hotkey_spec(""), HotkeyConfig::Disabled);
}

#[test]
fn falls_back_to_default_on_invalid_spec() {
    assert_eq!(
        parse_hotkey_spec("justakey"),
        HotkeyConfig::Bind {
            mods: (MOD_CONTROL | MOD_WIN | MOD_NOREPEAT).0,
            vk: u32::from(b'T'),
            label: String::from("Ctrl+Win+T"),
        }
    );
}
