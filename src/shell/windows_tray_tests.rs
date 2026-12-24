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

#[test]
fn forwards_mixer_and_profile_commands_via_copydata_helpers() {
    use crate::infrastructure::runtime::Wake;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;

    let mixer = super::super::shell::startup_control_command(Some("mixer"), None)
        .expect("mixer command");
    let profile = super::super::shell::startup_control_command(None, Some("games"))
        .expect("profile command");
    assert!(matches!(
        super::super::shell::parse_control_command(&mixer),
        Wake::Command(cmd) if cmd == "open mixer"
    ));
    assert!(matches!(
        super::super::shell::parse_control_command(&profile),
        Wake::Command(cmd) if cmd == "profile games"
    ));

    let bytes = profile.as_bytes();
    let cds = COPYDATASTRUCT {
        dwData: super::COPYDATA_COMMAND_TAG,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr().cast_mut().cast(),
    };
    let decoded = super::decode_copydata_command(LPARAM((&raw const cds) as isize));
    assert_eq!(decoded.as_deref(), Some(profile.as_str()));

    let bad = COPYDATASTRUCT { dwData: 0xDEAD, ..cds };
    assert_eq!(super::decode_copydata_command(LPARAM((&raw const bad) as isize)), None);
}
