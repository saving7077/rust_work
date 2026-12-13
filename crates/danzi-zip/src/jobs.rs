//! 여러 항목을 한 번에 처리하는 작업 실행기 + 로그 + 결과 요약 (GUI/CLI 공용).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::core::*;
use crate::ops;

pub fn log_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("DanziZIP").join("logs")
}

/// `%LOCALAPPDATA%\DanziZIP\logs\danzi-zip.log` (512 KB마다 회전, 3개 보관, UTC 시각). 실패해도 무시한다.
pub fn log(level: &str, msg: &str) {
    let dir = log_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let file = dir.join("danzi-zip.log");
    if fs::metadata(&file).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        for i in (1..3).rev() {
            let _ = fs::rename(dir.join(format!("danzi-zip.log.{i}")), dir.join(format!("danzi-zip.log.{}", i + 1)));
        }
        let _ = fs::rename(&file, dir.join("danzi-zip.log.1"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(file) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{} {level} {}", utc_stamp(secs), msg.replace('\n', " "));
    }
}

/// 유닉스 초 -> YYYY-MM-DD HH:MM:SS (UTC).
fn utc_stamp(secs: u64) -> String {
    let (days, rem) = (secs / 86400, secs % 86400);
    // 민간 달력 변환 (Howard Hinnant)
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[derive(Clone, Debug)]
pub struct Options {
    pub fmt: Format,
    pub level: Level,
    pub password: Option<String>,
    pub conflict: Conflict,
    /// 압축: 항목마다 개별 압축 파일
    pub separate: bool,
    /// 해제: true=현재 폴더, false=압축 파일 이름의 폴더
    pub extract_here: bool,
    /// 해제: 최상위 항목이 하나뿐이면 현재 폴더에, 여러 개면 이름 폴더에 푼다 ("알아서 풀기")
    pub smart: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            fmt: Format::Zip,
            level: Level::Normal,
            password: None,
            conflict: Conflict::Rename,
            separate: false,
            extract_here: false,
            smart: false,
        }
    }
}

/// 최상위 항목이 하나 이하면 압축 파일이 있는 폴더, 아니면 이름 폴더. 목록을 못 읽으면 이름 폴더.
pub fn smart_dest(arc: &Path, password: Option<&str>) -> PathBuf {
    let here = absolute(arc).parent().map(Path::to_path_buf).unwrap_or_default();
    match ops::list_entries(arc, password) {
        Ok(entries) => {
            let tops: std::collections::HashSet<String> = entries
                .iter()
                .filter_map(|e| e.name.replace('\\', "/").split('/').find(|s| !s.is_empty()).map(str::to_string))
                .collect();
            if tops.len() <= 1 { here } else { archive_stem(arc) }
        }
        Err(_) => archive_stem(arc),
    }
}

#[derive(Clone, Debug)]
pub struct JobResult {
    pub name: String,
    pub ok: bool,
    /// 실패 사유 또는 부가 설명
    pub message: String,
    pub output: Option<PathBuf>,
}

impl JobResult {
    fn ok(name: &str, msg: impl Into<String>, output: Option<PathBuf>) -> Self {
        JobResult { name: name.into(), ok: true, message: msg.into(), output }
    }
    fn fail(name: &str, msg: impl Into<String>) -> Self {
        JobResult { name: name.into(), ok: false, message: msg.into(), output: None }
    }
}

/// 암호 요청: (압축 파일 이름, 이전 암호가 틀렸는지) -> 암호 또는 None(취소)
pub type AskPassword<'a> = &'a dyn Fn(&str, bool) -> Option<String>;

fn compress_name(src: &Path, fmt: Format) -> String {
    let abs = absolute(src);
    let mut base = abs.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "archive".into());
    if abs.is_file() {
        if let Some(stem) = Path::new(&base).file_stem().map(|s| s.to_string_lossy().to_string()) {
            if !stem.is_empty() {
                base = stem;
            }
        }
    }
    format!("{base}{}", fmt.ext())
}

/// 묶어서 하나로, 또는 opt.separate면 항목마다 압축한다.
pub fn run_compress(
    sources: &[PathBuf],
    out_dir: &Path,
    opt: &Options,
    on_file: Progress,
    on_overall: Progress,
    cancel: Cancel,
) -> Vec<JobResult> {
    let sources: Vec<PathBuf> = sources.iter().map(|s| absolute(s)).collect();
    let tasks: Vec<(Vec<PathBuf>, PathBuf)> = if opt.separate {
        sources.iter().map(|s| (vec![s.clone()], out_dir.join(compress_name(s, opt.fmt)))).collect()
    } else {
        let mut name = compress_name(&sources[0], opt.fmt);
        if sources.len() > 1 {
            let ext = opt.fmt.ext();
            name = format!("{} 외 {}개{ext}", &name[..name.len() - ext.len()], sources.len() - 1);
        }
        vec![(sources, out_dir.join(name))]
    };
    run_compress_tasks(tasks, opt, on_file, on_overall, cancel)
}

/// 사용자가 정한 파일 경로(dest) 하나로 모두 묶어 압축한다.
pub fn run_compress_to(
    sources: &[PathBuf],
    dest: &Path,
    opt: &Options,
    on_file: Progress,
    on_overall: Progress,
    cancel: Cancel,
) -> Vec<JobResult> {
    let srcs = sources.iter().map(|s| absolute(s)).collect();
    run_compress_tasks(vec![(srcs, dest.to_path_buf())], opt, on_file, on_overall, cancel)
}

fn run_compress_tasks(
    tasks: Vec<(Vec<PathBuf>, PathBuf)>,
    opt: &Options,
    on_file: Progress,
    on_overall: Progress,
    cancel: Cancel,
) -> Vec<JobResult> {
    let mut results = Vec::new();
    let n = tasks.len() as u64;
    for (i, (srcs, dest)) in tasks.iter().enumerate() {
        let name = dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        on_overall(i as u64, n, &name);
        match ops::create_archive(srcs, dest, opt.fmt, opt.level, opt.password.as_deref(), opt.conflict, on_file, cancel) {
            Ok(None) => {
                results.push(JobResult::ok(&name, "이미 있어 건너뜀", None));
                log("INFO", &format!("압축 건너뜀(이미 존재): {name}"));
            }
            Ok(Some(out)) => {
                log("INFO", &format!("압축 완료: {} <- {:?}", out.display(), srcs));
                results.push(JobResult::ok(&name, "", Some(out)));
            }
            Err(ArchiveError::Cancelled) => {
                results.push(JobResult::fail(&name, "사용자가 취소했습니다."));
                log("INFO", &format!("압축 취소: {name}"));
                break;
            }
            Err(e) => {
                log("ERROR", &format!("압축 실패: {name}: {e:?}"));
                results.push(JobResult::fail(&name, friendly_error(&e)));
            }
        }
    }
    on_overall(n, n, "");
    results
}

/// 여러 압축 파일을 차례로 푼다. out_dir가 없으면 opt.extract_here에 따라 위치를 정한다.
/// only를 주면 그 항목(이름/폴더)만 푼다.
#[allow(clippy::too_many_arguments)]
pub fn run_extract(
    archives: &[PathBuf],
    opt: &Options,
    out_dir: Option<&Path>,
    on_file: Progress,
    on_overall: Progress,
    cancel: Cancel,
    ask_password: Option<AskPassword>,
    only: Option<&[String]>,
) -> Vec<JobResult> {
    let mut results = Vec::new();
    let n = archives.len() as u64;
    for (i, arc) in archives.iter().enumerate() {
        let name = arc.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        on_overall(i as u64, n, &name);
        let dest = match (out_dir, opt.extract_here) {
            (Some(d), _) => d.to_path_buf(),
            (None, _) if opt.smart => smart_dest(arc, opt.password.as_deref()),
            (None, true) => absolute(arc).parent().map(Path::to_path_buf).unwrap_or_default(),
            (None, false) => archive_stem(arc),
        };
        let mut pw = opt.password.clone();
        loop {
            match ops::extract_archive(arc, &dest, pw.as_deref(), opt.conflict, on_file, cancel, only) {
                Ok((n_ok, skipped)) => {
                    let msg = format!("{n_ok}개 해제{}", if skipped > 0 { format!(", {skipped}개 건너뜀") } else { String::new() });
                    log("INFO", &format!("해제 완료: {} -> {} ({msg})", arc.display(), dest.display()));
                    results.push(JobResult::ok(&name, msg, Some(dest.clone())));
                    break;
                }
                Err(e) if e.is_password() => {
                    let Some(ask) = ask_password else {
                        log("WARN", &format!("암호 오류: {}: {e}", arc.display()));
                        results.push(JobResult::fail(&name, e.to_string()));
                        break;
                    };
                    pw = ask(&name, matches!(e, ArchiveError::WrongPassword(_)));
                    if pw.is_none() {
                        results.push(JobResult::fail(&name, "암호 입력을 취소했습니다."));
                        break;
                    }
                }
                Err(ArchiveError::Cancelled) => {
                    results.push(JobResult::fail(&name, "사용자가 취소했습니다."));
                    log("INFO", &format!("해제 취소: {}", arc.display()));
                    on_overall(n, n, "");
                    return results;
                }
                Err(e) => {
                    log("ERROR", &format!("해제 실패: {}: {e:?}", arc.display()));
                    results.push(JobResult::fail(&name, friendly_error(&e)));
                    break;
                }
            }
        }
    }
    on_overall(n, n, "");
    results
}

/// 압축 파일 무결성 검사. 암호가 필요하면 ask_password로 다시 묻는다.
pub fn run_test(
    archive: &Path,
    password: Option<&str>,
    on_file: Progress,
    on_overall: Progress,
    cancel: Cancel,
    ask_password: Option<AskPassword>,
) -> Vec<JobResult> {
    let name = archive.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    on_overall(0, 1, &name);
    let mut pw = password.map(str::to_string);
    let res = loop {
        match ops::test_archive(archive, pw.as_deref(), on_file, cancel) {
            Ok(n) => {
                log("INFO", &format!("테스트 완료: {} ({n}개)", archive.display()));
                break JobResult::ok(&name, format!("이상 없음 ({n}개 항목)"), None);
            }
            Err(e) if e.is_password() => {
                pw = ask_password.and_then(|ask| ask(&name, matches!(e, ArchiveError::WrongPassword(_))));
                if pw.is_none() {
                    break JobResult::fail(&name, e.to_string());
                }
            }
            Err(ArchiveError::Cancelled) => break JobResult::fail(&name, "사용자가 취소했습니다."),
            Err(e) => {
                log("ERROR", &format!("테스트 실패: {}: {e:?}", archive.display()));
                break JobResult::fail(&name, friendly_error(&e));
            }
        }
    };
    on_overall(1, 1, "");
    vec![res]
}

pub fn summarize(results: &[JobResult]) -> String {
    let ok: Vec<_> = results.iter().filter(|r| r.ok).collect();
    let bad: Vec<_> = results.iter().filter(|r| !r.ok).collect();
    let mut lines = vec![format!("완료: 성공 {}개, 실패 {}개", ok.len(), bad.len())];
    for r in ok {
        lines.push(format!("  ✔ {}{}", r.name, if r.message.is_empty() { String::new() } else { format!(" — {}", r.message) }));
    }
    for r in bad {
        lines.push(format!("  ✘ {} — {}", r.name, r.message));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamp_format() {
        assert_eq!(utc_stamp(0), "1970-01-01 00:00:00");
        assert_eq!(utc_stamp(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(utc_stamp(951_782_400), "2000-02-29 00:00:00");
    }

    #[test]
    fn summarize_lists_ok_and_failed() {
        let r = vec![
            JobResult { name: "a.zip".into(), ok: true, message: "3개 해제".into(), output: None },
            JobResult { name: "b.zip".into(), ok: false, message: "암호가 필요합니다.".into(), output: None },
        ];
        let s = summarize(&r);
        assert!(s.starts_with("완료: 성공 1개, 실패 1개"));
        assert!(s.contains("✔ a.zip — 3개 해제") && s.contains("✘ b.zip — 암호가 필요합니다."));
    }
}