//! 탐색기 우클릭 메뉴 등록/해제 (HKCU\Software\Classes → 관리자 권한 불필요).
//!
//! 구조 (계층형 하위 메뉴는 ExtendedSubCommandsKey 방식; SubCommands 방식은 HKLM CommandStore가 필요해 관리자 권한이 요구된다):
//!
//!   *\shell\DanziZIP                      → DanziZIP.Menu.Compress  (모든 파일)
//!   Directory\shell\DanziZIP              → DanziZIP.Menu.Compress  (폴더)
//!   SystemFileAssociations\<압축확장자>\shell\DanziZIP → DanziZIP.Menu.Archive (압축 파일)
//!   DanziZIP.Menu.Compress\shell\01_zip ...  /  DanziZIP.Menu.Archive\shell\01_here ...
//!
//! 압축 파일의 확장자별 키는 '*' 키와 같은 이름(DanziZIP)이라 더 구체적인 쪽이 우선되어 해제 메뉴만 보인다.
//! Windows 11 새 메뉴에서는 "추가 옵션 표시"(Shift+F10) 아래의 클래식 메뉴에 나타난다.

use std::io;
use std::path::PathBuf;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_USERS};

use crate::core::Format;

pub const ARCHIVE_EXTS: [&str; 12] =
    [".zip", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".rar", ".egg", ".alz"];

const TOP: &str = "DanziZIP";
const MENU_COMPRESS: &str = "DanziZIP.Menu.Compress";
const MENU_ARCHIVE: &str = "DanziZIP.Menu.Archive";
const CLASSES: &str = r"Software\Classes";

/// (키 이름, 메뉴 문구, 동작)
const COMPRESS_ITEMS: [(&str, &str, &str); 4] = [
    ("01_zip", "ZIP으로 압축", "zip"),
    ("02_7z", "7z로 압축", "7z"),
    ("03_targz", "TAR.GZ로 압축", "targz"),
    ("04_open", "압축 프로그램 열기", "open"),
];
const ARCHIVE_ITEMS: [(&str, &str, &str); 3] = [
    ("01_here", "여기에 풀기", "here"),
    ("02_folder", "폴더로 풀기", "folder"),
    ("03_open", "압축 프로그램 열기", "open"),
];

/// 탐색기 메뉴 동작 -> 압축 형식
pub fn action_format(action: &str) -> Option<Format> {
    match action {
        "zip" => Some(Format::Zip),
        "7z" => Some(Format::SevenZ),
        "targz" => Some(Format::TarGz),
        _ => None,
    }
}

fn top_keys() -> Vec<(String, &'static str)> {
    let mut v = vec![
        (format!(r"{CLASSES}\*\shell\{TOP}"), MENU_COMPRESS),
        (format!(r"{CLASSES}\Directory\shell\{TOP}"), MENU_COMPRESS),
    ];
    for e in ARCHIVE_EXTS {
        v.push((format!(r"{CLASSES}\SystemFileAssociations\{e}\shell\{TOP}"), MENU_ARCHIVE));
    }
    v
}

fn all_roots() -> Vec<String> {
    let mut v: Vec<String> = top_keys().into_iter().map(|(p, _)| p).collect();
    v.push(format!(r"{CLASSES}\{MENU_COMPRESS}"));
    v.push(format!(r"{CLASSES}\{MENU_ARCHIVE}"));
    v
}

/// 메뉴가 실행할 GUI exe (콘솔 창이 뜨지 않도록). 현재 exe 옆의 danzi-zip-gui.exe를 우선한다.
pub fn gui_exe() -> io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    if me.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("danzi-zip-gui")) {
        return Ok(me);
    }
    let sib = me.with_file_name("danzi-zip-gui.exe");
    if sib.is_file() {
        Ok(sib)
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, "danzi-zip-gui.exe를 찾을 수 없습니다. (같은 폴더에 있어야 합니다.)"))
    }
}

fn set(path: &str, values: &[(&str, &str)]) -> io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (k, _) = hkcu.create_subkey(path)?;
    for (name, val) in values {
        k.set_value(*name, val)?;
    }
    Ok(())
}

/// 등록한 키 개수를 반환한다.
pub fn install() -> io::Result<usize> {
    let exe = gui_exe()?;
    uninstall()?; // 이전 등록을 먼저 깨끗이 지운다
    let icon = format!("{},0", exe.display());
    let mut count = 0;
    for (path, menu) in top_keys() {
        // MultiSelectModel=Player: 15개 이상 선택해도 메뉴가 사라지지 않게 한다.
        set(&path, &[("MUIVerb", "Danzi ZIP"), ("Icon", &icon), ("MultiSelectModel", "Player"), ("ExtendedSubCommandsKey", menu)])?;
        count += 1;
    }
    let base = format!("\"{}\"", exe.display());
    for (menu, items) in [(MENU_COMPRESS, &COMPRESS_ITEMS[..]), (MENU_ARCHIVE, &ARCHIVE_ITEMS[..])] {
        for (key, label, action) in items {
            let p = format!(r"{CLASSES}\{menu}\shell\{key}");
            set(&p, &[("MUIVerb", label), ("Icon", &icon), ("MultiSelectModel", "Player")])?;
            // "%1"을 따옴표로 감싸 공백이 있는 경로도 한 인자로 전달된다.
            set(&format!(r"{p}\command"), &[("", &format!("{base} shell-run --action {action} \"%1\""))])?;
            count += 1;
        }
    }
    Ok(count)
}

/// 등록했던 키만 정확히 삭제한다 (다른 프로그램의 메뉴는 건드리지 않음).
pub fn uninstall() -> io::Result<usize> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let roots = all_roots();
    for path in &roots {
        match hkcu.delete_subkey_all(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(roots.len())
}

/// 로드된 모든 사용자 hive(HKEY_USERS\<SID>)에서 등록 키를 제거한다.
/// 관리자 권한 제거 프로그램이 원래 사용자와 다른 계정으로 실행돼도 클래식 메뉴가 남지 않게 한다.
pub fn uninstall_all_users() -> io::Result<usize> {
    let mut n = uninstall()?;
    let users = RegKey::predef(HKEY_USERS);
    for sid in users.enum_keys().flatten() {
        if sid.ends_with("_Classes") {
            continue; // HKU\<SID>\Software\Classes 로 이미 접근하므로 중복
        }
        for path in all_roots() {
            match users.delete_subkey_all(format!(r"{sid}\{path}")) {
                Ok(()) => n += 1,
                Err(_) => {} // 없거나 접근 불가 -> 무시
            }
        }
    }
    Ok(n)
}