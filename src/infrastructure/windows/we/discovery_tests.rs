use std::path::PathBuf;

use super::parse_library_folders_vdf;

#[test]
fn parses_modern_steam_libraryfolders_vdf() {
    let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "F:\\Steam"
        "label"     ""
        "apps"
        {
            "431960"    "12345"
        }
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
    let parsed = parse_library_folders_vdf(vdf);
    assert_eq!(parsed, vec![PathBuf::from(r"F:\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
}

#[test]
fn parses_legacy_numeric_libraryfolders_vdf() {
    let vdf = r#"
"LibraryFolders"
{
    "TimeNextStatsReport" "123456"
    "1" "E:\\Games\\SteamLibrary"
}
"#;
    let parsed = parse_library_folders_vdf(vdf);
    assert_eq!(parsed, vec![PathBuf::from(r"E:\Games\SteamLibrary")]);
}
