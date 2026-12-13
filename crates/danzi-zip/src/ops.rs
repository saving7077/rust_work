//! 압축/해제/목록/테스트 진입점: 형식별 백엔드로 나눠 준다.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use crate::core::*;
use crate::{egg, rar, sevenz, tarfmt, zipfmt};

fn norm(pw: Option<&str>) -> Option<&str> {
    pw.filter(|p| !p.is_empty())
}

/// 취소 중에 생긴 오류(디코더가 읽기 오류로 알린 경우 포함)는 취소로 본다.
fn fix_cancel<T>(r: Result<T>, cancel: Cancel) -> Result<T> {
    match r {
        Err(e) if cancel.load(Ordering::Relaxed) && !matches!(e, ArchiveError::Cancelled) => {
            Err(ArchiveError::Cancelled)
        }
        other => other,
    }
}

/// sources를 dest로 압축하고 저장 경로를 반환한다. conflict가 Skip이고 dest가 있으면 None.
#[allow(clippy::too_many_arguments)]
pub fn create_archive(
    sources: &[PathBuf],
    dest: &Path,
    fmt: Format,
    level: Level,
    password: Option<&str>,
    conflict: Conflict,
    p: Progress,
    cancel: Cancel,
) -> Result<Option<PathBuf>> {
    let password = norm(password);
    if password.is_some() && !fmt.can_password() {
        return Err(ArchiveError::msg(format!(
            "{} 형식은 암호를 지원하지 않습니다. ZIP, 7z 또는 RAR을 사용하세요.",
            fmt.name().to_uppercase()
        )));
    }
    let lv = level.value();
    let mut dest = absolute(dest);
    let mut tmp = PathBuf::from(format!("{}.part", dest.display()));
    let items: Vec<Item> = collect(sources)?
        .into_iter()
        .filter(|i| absolute(&i.path) != dest && absolute(&i.path) != tmp)
        .collect();
    if items.is_empty() {
        return Err(ArchiveError::msg("압축할 항목이 없습니다."));
    }
    if dest.exists() {
        match conflict {
            Conflict::Skip => return Ok(None),
            Conflict::Rename => {
                dest = unique_path(&dest);
                tmp = PathBuf::from(format!("{}.part", dest.display()));
            }
            Conflict::Overwrite => {}
        }
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let res = match fmt {
        Format::Zip => zipfmt::create(&items, &tmp, lv, password, p, cancel),
        Format::SevenZ => sevenz::create(&items, &tmp, lv, password, p, cancel),
        f if f.is_tar() => tarfmt::create(&items, &tmp, f, lv, p, cancel),
        Format::Rar => rar::create(sources, &tmp, level, password, p, cancel),
        Format::Egg => egg::create(&items, &tmp, lv, p, cancel),
        _ => unreachable!(),
    };
    let res = fix_cancel(res, cancel).and_then(|()| {
        // 완성된 뒤에만 최종 이름으로 (덮어쓰기 정책 포함)
        fs::rename(&tmp, &dest).map_err(ArchiveError::from)
    });
    match res {
        Ok(()) => Ok(Some(dest)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// [(이름, 압축 크기 또는 None, 원본 크기, 디렉터리 여부)]
pub fn list_entries(path: &Path, password: Option<&str>) -> Result<Vec<Entry>> {
    let password = norm(password);
    match detect_format(path)? {
        Format::Zip => zipfmt::list(path, password),
        Format::SevenZ => sevenz::list(path, password),
        Format::Rar => rar::list(path, password),
        Format::Egg => egg::list(path),
        f => tarfmt::list(path, f),
    }
}

/// 압축 파일 전체를 읽어 무결성(CRC)을 검사한다. 검사한 항목 수를 반환한다.
pub fn test_archive(path: &Path, password: Option<&str>, p: Progress, cancel: Cancel) -> Result<usize> {
    let password = norm(password);
    let r = match detect_format(path)? {
        Format::Zip => zipfmt::test(path, password, p, cancel),
        Format::SevenZ => sevenz::test(path, password, p, cancel),
        Format::Rar => rar::test(path, password, p, cancel),
        Format::Egg => egg::test(path, p, cancel),
        f => tarfmt::test(path, f, p, cancel),
    };
    fix_cancel(r, cancel)
}

/// path를 out_dir에 푼다. only(이름/폴더 목록)를 주면 그 항목만 푼다. (해제한 수, 건너뛴 수)를 반환한다.
pub fn extract_archive(
    path: &Path,
    out_dir: &Path,
    password: Option<&str>,
    conflict: Conflict,
    p: Progress,
    cancel: Cancel,
    only: Option<&[String]>,
) -> Result<(usize, usize)> {
    let password = norm(password);
    let fmt = detect_format(path)?;
    let r = match fmt {
        Format::Zip => zipfmt::extract(path, out_dir, password, conflict, p, cancel, only),
        Format::SevenZ => sevenz::extract(path, out_dir, password, conflict, p, cancel, only),
        Format::Rar => rar::extract(path, out_dir, password, conflict, p, cancel, only),
        Format::Egg => egg::extract(path, out_dir, conflict, p, cancel, only),
        f => tarfmt::extract(path, f, out_dir, conflict, p, cancel, only),
    };
    fix_cancel(r, cancel)
}
