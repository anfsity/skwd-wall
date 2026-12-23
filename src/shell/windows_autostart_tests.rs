use std::path::{Path, PathBuf};

use super::{format_run_command, parse_run_command_exe};

#[test]
fn formats_quoted_minimized_run_command() {
    let cmd = format_run_command(Path::new(r"C:\Program Files\Skwd Wall\skwd-wall.exe"));
    assert_eq!(cmd, "\"C:\\Program Files\\Skwd Wall\\skwd-wall.exe\" --minimized");
}

#[test]
fn parses_quoted_and_unquoted_run_commands() {
    assert_eq!(
        parse_run_command_exe("\"C:\\Users\\Test User\\skwd-wall.exe\" --minimized"),
        Some(PathBuf::from(r"C:\Users\Test User\skwd-wall.exe"))
    );
    assert_eq!(
        parse_run_command_exe(r"C:\Tools\skwd-wall.exe --minimized"),
        Some(PathBuf::from(r"C:\Tools\skwd-wall.exe"))
    );
    assert_eq!(parse_run_command_exe("   "), None);
}
