//! COM과 무관한 메뉴 규칙 (제목, 표시 여부).

use std::path::Path;

/// 압축 파일로 취급하는 확장자 (installer/AppxManifest.xml 의 ItemType 과 같아야 한다).
pub const ARCHIVE_EXTS: [&str; 12] =
    ["zip", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "rar", "egg", "alz"];

pub struct Kind {
    /// `danzi-zip-gui.exe shell-run --action` 값
    pub action: &'static str,
    pub clsid: u128,
    /// true면 압축 파일만 선택했을 때만 보이고, false면 압축 파일만 선택한 경우를 제외하고 보인다.
    pub for_archives: bool,
}

pub const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> u128 {
    ((a as u128) << 96)
        | ((b as u128) << 80)
        | ((c as u128) << 64)
        | u64::from_be_bytes(d) as u128
}

/// 메뉴 순서대로. CLSID는 AppxManifest.xml 과 같아야 한다.
pub const KINDS: [Kind; 7] = [
    Kind { action: "here", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x01]), for_archives: true },
    Kind { action: "smart", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x02]), for_archives: true },
    Kind { action: "folder", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x03]), for_archives: true },
    Kind { action: "test", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x04]), for_archives: true },
    Kind { action: "zip", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x05]), for_archives: false },
    Kind { action: "7z", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x06]), for_archives: false },
    Kind { action: "new", clsid: guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x07]), for_archives: false },
];

/// 최상위 "Danzi ZIP" 메뉴(하위 메뉴 포함)의 CLSID. 매니페스트에는 이것만 등록한다:
/// verb 를 여러 개 등록하면 Windows 가 패키지 이름으로 묶어 아이콘 없는 부모 항목을 만들기 때문이다.
pub const PARENT_CLSID: u128 = guid(0x7A1C0E10, 0x5D2B, 0x4F63, [0x9B, 0x6A, 0x3C, 0x1D, 0x4E, 0x5F, 0x6A, 0x08]);

/// 하위 메뉴 중 하나라도 보이는지 (부모 메뉴 표시 여부).
pub fn any_visible(paths: &[String]) -> bool {
    KINDS.iter().any(|k| visible(k, paths))
}

pub fn is_archive(path: &str) -> bool {
    let p = Path::new(path);
    !p.is_dir() && p.extension().is_some_and(|e| ARCHIVE_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// 선택 항목에서 이 메뉴를 보일지.
pub fn visible(kind: &Kind, paths: &[String]) -> bool {
    if paths.is_empty() {
        return true;
    }
    let all_archives = paths.iter().all(|p| is_archive(p));
    if kind.for_archives { all_archives } else { !all_archives }
}

/// `a.tar.gz` -> `a`
fn stem(name: &str) -> String {
    let low = name.to_lowercase();
    for e in [".tar.gz", ".tar.bz2", ".tar.xz"] {
        if low.ends_with(e) {
            return name[..name.len() - e.len()].to_string();
        }
    }
    Path::new(name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string())
}

pub fn title(kind: &Kind, paths: &[String]) -> String {
    match kind.action {
        "here" => "여기에 풀기".into(),
        "smart" => "알아서 풀기".into(),
        "folder" => {
            let name = paths
                .first()
                .and_then(|p| Path::new(p).file_name())
                .map(|s| stem(&s.to_string_lossy()))
                .unwrap_or_else(|| "폴더".into());
            format!("{name}\\ 에 풀기")
        }
        "test" => "압축 파일 테스트".into(),
        "zip" => "ZIP으로 압축".into(),
        "7z" => "7z로 압축".into(),
        _ => "Danzi ZIP으로 압축...".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        let f = KINDS.iter().find(|k| k.action == "folder").unwrap();
        assert_eq!(title(f, &["C:\\x\\report.zip".into()]), "report\\ 에 풀기");
        assert_eq!(title(f, &["C:\\x\\data.tar.gz".into()]), "data\\ 에 풀기");
    }

    #[test]
    fn visibility() {
        let here = &KINDS[0];
        let zip = &KINDS[4];
        let a = vec!["C:\\x\\a.ZIP".to_string()];
        let b = vec!["C:\\x\\a.txt".to_string(), "C:\\x\\a.zip".to_string()];
        assert!(visible(here, &a) && !visible(zip, &a));
        assert!(!visible(here, &b) && visible(zip, &b));
    }

    #[test]
    fn guid_layout() {
        // 7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A01
        assert_eq!(KINDS[0].clsid, 0x7A1C0E10_5D2B_4F63_9B6A_3C1D4E5F6A01);
    }
}
