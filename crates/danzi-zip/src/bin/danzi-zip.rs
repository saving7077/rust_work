//! 명령줄 진입점.
//!
//!   danzi-zip compress --format 7z --output a.7z file1 file2
//!   danzi-zip extract --here a.zip b.7z c.tar.gz d.rar e.egg
//!   danzi-zip list a.7z
//!   danzi-zip test a.zip
//!   danzi-zip shell install|uninstall

#![cfg_attr(all(not(debug_assertions), windows), allow(unused))]

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use danzi_zip::core::{ArchiveError, Conflict, Format, Level, absolute, friendly_error};
use danzi_zip::{create_archive, jobs, list_entries, shell};

static CANCEL: AtomicBool = AtomicBool::new(false);

const USAGE: &str = "\
Danzi ZIP 압축 도구 (ZIP / 7z / TAR / RAR / EGG)

사용법:
  danzi-zip compress [옵션] <경로>...      파일/폴더 압축
  danzi-zip extract  [옵션] <압축파일>...  압축 해제
  danzi-zip list <압축파일> [--password P] 내용 보기
  danzi-zip test <압축파일> [--password P] 무결성 검사
  danzi-zip shell install|uninstall        탐색기 우클릭 메뉴 등록/해제

compress 옵션:
  -o, --output <경로>   출력 파일 (--separate이면 출력 폴더)
  -f, --format <형식>   zip(기본) 7z tar tar.gz tar.bz2 tar.xz rar egg
  -l, --level <수준>    fast | normal(기본) | max
      --separate        항목마다 개별 압축 파일 생성
extract 옵션:
      --here            압축 파일이 있는 폴더에 풀기
      --folder          압축 파일 이름의 폴더에 풀기 (기본)
      --smart           최상위 항목이 하나뿐이면 여기에, 여러 개면 이름 폴더에 풀기
  -o, --output <폴더>   모든 압축 파일을 이 폴더에 풀기
공통 옵션:
      --password <암호>        암호 (ZIP, 7z, RAR)
      --conflict <방식>        overwrite | skip | rename(기본)

참고: RAR 압축 만들기는 WinRAR의 rar.exe가 필요합니다. EGG는 AZO/암호화/분할 파일을 풀 수 없습니다.
종료 코드는 모두 성공이면 0, 하나라도 실패하면 1입니다.";

fn bar(done: u64, total: u64, name: &str) {
    if total > 0 {
        let pct = (done * 100 / total).min(100);
        let short: String = name.chars().take(56).collect();
        eprint!("\r[{pct:>3}%] {short:<56}");
        let _ = std::io::stderr().flush();
    }
}

fn overall(_: u64, _: u64, _: &str) {}

fn ask_password(name: &str, wrong: bool) -> Option<String> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    eprintln!("\n{name}: {}암호가 필요합니다.", if wrong { "암호가 틀렸습니다. " } else { "" });
    eprint!("암호(Enter=취소): ");
    let _ = std::io::stderr().flush();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).ok()?;
    let s = s.trim_end_matches(['\r', '\n']).to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[derive(Default)]
struct Args {
    cmd: String,
    paths: Vec<PathBuf>,
    output: Option<PathBuf>,
    format: Option<String>,
    level: Option<String>,
    separate: bool,
    here: bool,
    folder: bool,
    smart: bool,
    password: Option<String>,
    conflict: Option<String>,
}

fn parse_args(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.into_iter();
    a.cmd = it.next().ok_or("명령이 필요합니다.")?;
    let mut rest_paths = false;
    while let Some(arg) = it.next() {
        if rest_paths || !arg.starts_with('-') || arg == "-" {
            a.paths.push(PathBuf::from(arg));
            continue;
        }
        let mut val = |name: &str| it.next().ok_or_else(|| format!("{name} 값이 필요합니다."));
        match arg.as_str() {
            "--" => rest_paths = true,
            "-o" | "--output" => a.output = Some(PathBuf::from(val("--output")?)),
            "-f" | "--format" => a.format = Some(val("--format")?),
            "-l" | "--level" => a.level = Some(val("--level")?),
            "--password" => a.password = Some(val("--password")?),
            "--conflict" => a.conflict = Some(val("--conflict")?),
            "--separate" => a.separate = true,
            "--here" => a.here = true,
            "--folder" => a.folder = true,
            "--smart" => a.smart = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("알 수 없는 옵션: {other}")),
        }
    }
    Ok(a)
}

fn print_results(results: &[jobs::JobResult]) -> ExitCode {
    eprintln!();
    println!("{}", jobs::summarize(results));
    if results.iter().all(|r| r.ok) { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

fn run() -> Result<ExitCode, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || matches!(argv[0].as_str(), "-h" | "--help" | "help") {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let a = parse_args(argv)?;
    let fmt = match &a.format {
        Some(f) => Format::from_name(f).ok_or_else(|| format!("알 수 없는 형식: {f}"))?,
        None => Format::Zip,
    };
    let level = match &a.level {
        Some(l) => Level::from_name(l).ok_or_else(|| format!("알 수 없는 수준: {l}"))?,
        None => Level::Normal,
    };
    let conflict = match &a.conflict {
        Some(c) => Conflict::from_name(c).ok_or_else(|| format!("알 수 없는 충돌 처리 방식: {c}"))?,
        None => Conflict::Rename,
    };
    let opt = jobs::Options {
        fmt,
        level,
        password: a.password.clone(),
        conflict,
        separate: a.separate,
        extract_here: a.here && !a.folder,
        smart: a.smart,
    };
    ctrlc_flag();
    match a.cmd.as_str() {
        "compress" => {
            if a.paths.is_empty() {
                return Err("압축할 경로가 필요합니다.".into());
            }
            let results = if let (Some(out), false) = (&a.output, a.separate) {
                let name = out.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                match create_archive(&a.paths, out, fmt, level, a.password.as_deref(), conflict, &bar, &CANCEL) {
                    Ok(Some(p)) => vec![jobs::JobResult { name, ok: true, message: String::new(), output: Some(p) }],
                    Ok(None) => vec![jobs::JobResult { name, ok: true, message: "이미 있어 건너뜀".into(), output: None }],
                    Err(e) => vec![jobs::JobResult { name, ok: false, message: friendly_error(&e), output: None }],
                }
            } else {
                let out_dir = a.output.clone().unwrap_or_else(|| {
                    absolute(&a.paths[0]).parent().map(|p| p.to_path_buf()).unwrap_or_default()
                });
                jobs::run_compress(&a.paths, &out_dir, &opt, &bar, &overall, &CANCEL)
            };
            Ok(print_results(&results))
        }
        "extract" => {
            if a.paths.is_empty() {
                return Err("압축 파일이 필요합니다.".into());
            }
            let ask: &dyn Fn(&str, bool) -> Option<String> = &ask_password;
            let results =
                jobs::run_extract(&a.paths, &opt, a.output.as_deref(), &bar, &overall, &CANCEL, Some(ask), None);
            Ok(print_results(&results))
        }
        "list" | "test" => {
            let arc = a.paths.first().ok_or("압축 파일이 필요합니다.")?;
            if a.cmd == "list" {
                match list_entries(arc, a.password.as_deref()) {
                    Ok(entries) => {
                        for e in entries {
                            let size = if e.is_dir { "<DIR>".to_string() } else { e.size.to_string() };
                            println!("{size:>12}  {}", e.name);
                        }
                        Ok(ExitCode::SUCCESS)
                    }
                    Err(ArchiveError::PasswordRequired(_)) => Err("암호가 필요합니다. --password를 사용하세요.".into()),
                    Err(e) => Err(friendly_error(&e)),
                }
            } else {
                let ask: &dyn Fn(&str, bool) -> Option<String> = &ask_password;
                let r = jobs::run_test(arc, a.password.as_deref(), &bar, &overall, &CANCEL, Some(ask));
                Ok(print_results(&r))
            }
        }
        "shell" => {
            let mode = a.paths.first().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let n = match mode.as_str() {
                "install" => shell::install().map_err(|e| e.to_string())?,
                "uninstall" => shell::uninstall().map_err(|e| e.to_string())?,
                "uninstall-all" => shell::uninstall_all_users().map_err(|e| e.to_string())?,
                _ => return Err("shell install 또는 shell uninstall".into()),
            };
            println!("우클릭 메뉴 키 {n}개를 {}했습니다.", if mode == "install" { "등록" } else { "해제" });
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("알 수 없는 명령: {other}\n\n{USAGE}")),
    }
}

/// Ctrl+C로 작업을 취소한다 (종료 코드 130).
fn ctrlc_flag() {
    #[cfg(windows)]
    unsafe {
        unsafe extern "system" fn handler(_: u32) -> i32 {
            CANCEL.store(true, Ordering::Relaxed);
            1
        }
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(h: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
        }
        SetConsoleCtrlHandler(Some(handler), 1);
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(c) => {
            if CANCEL.load(Ordering::Relaxed) { ExitCode::from(130) } else { c }
        }
        Err(msg) => {
            eprintln!("오류: {msg}");
            ExitCode::from(1)
        }
    }
}
