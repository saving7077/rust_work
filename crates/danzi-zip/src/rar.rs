//! RAR: 해제/목록/테스트는 unrar 라이브러리, 새로 만들기는 WinRAR의 rar.exe가 있을 때만 가능하다.
//! (RAR 압축 알고리즘은 비공개라 직접 구현할 수 없다.)

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::Duration;

use unrar::error::{Code, UnrarError};
use unrar::Archive;

use crate::core::*;

fn map_err(e: UnrarError, password: Option<&str>) -> ArchiveError {
    match e.code {
        Code::MissingPassword => ArchiveError::PasswordRequired("암호가 필요한 RAR 파일입니다.".into()),
        Code::BadPassword => ArchiveError::WrongPassword("암호가 올바르지 않습니다.".into()),
        Code::BadData if password.is_some() => {
            ArchiveError::WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.".into())
        }
        Code::BadData | Code::BadArchive | Code::UnknownFormat => ArchiveError::corrupt(),
        Code::EOpen => ArchiveError::msg("파일을 열 수 없습니다."),
        Code::ECreate | Code::EWrite => ArchiveError::msg("파일을 쓸 수 없습니다. (권한 또는 디스크 공간을 확인하세요.)"),
        Code::NoMemory => ArchiveError::msg("메모리가 부족합니다."),
        _ => ArchiveError::msg(format!("RAR 처리 중 오류가 발생했습니다: {e}")),
    }
}

fn archive<'a>(path: &'a Path, pw: &'a Option<String>) -> Archive<'a> {
    match pw {
        Some(p) => Archive::with_password(path, p),
        None => Archive::new(path),
    }
}

struct Info {
    name: String,
    size: u64,
    is_dir: bool,
}

fn infos(path: &Path, password: Option<&str>) -> Result<Vec<Info>> {
    let pw = password.map(str::to_string);
    let list = archive(path, &pw).open_for_listing().map_err(|e| map_err(e, password))?;
    let mut v = Vec::new();
    for h in list {
        let h = h.map_err(|e| map_err(e, password))?;
        let name = h.filename.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string();
        v.push(Info { name, size: h.unpacked_size, is_dir: h.is_directory() });
    }
    Ok(v)
}

pub fn list(path: &Path, password: Option<&str>) -> Result<Vec<Entry>> {
    Ok(infos(path, password)?
        .into_iter()
        .map(|i| Entry { name: i.name, compressed: None, size: i.size, is_dir: i.is_dir })
        .collect())
}

pub fn extract(
    path: &Path,
    out_dir: &Path,
    password: Option<&str>,
    conflict: Conflict,
    p: Progress,
    cancel: Cancel,
    only: Option<&[String]>,
) -> Result<(usize, usize)> {
    let all = infos(path, password)?;
    let total: u64 = all.iter().filter(|i| wanted(&i.name, only)).map(|i| i.size).sum();
    let mut sink = Sink::new(out_dir, conflict, total, p, cancel)?;
    for i in all.iter().filter(|i| wanted(&i.name, only)) {
        sink.validate(&i.name)?;
    }
    let pw = password.map(str::to_string);
    let mut arc = archive(path, &pw).open_for_processing().map_err(|e| map_err(e, password))?;
    while let Some(header) = arc.read_header().map_err(|e| map_err(e, password))? {
        check(cancel)?;
        let (name, size, is_dir) = {
            let e = header.entry();
            (
                e.filename.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string(),
                e.unpacked_size,
                e.is_directory(),
            )
        };
        if !wanted(&name, only) {
            arc = header.skip().map_err(|e| map_err(e, password))?;
            continue;
        }
        if is_dir {
            sink.dir(&name)?;
            arc = header.skip().map_err(|e| map_err(e, password))?;
            continue;
        }
        match sink.plan_file(&name, size)? {
            None => arc = header.skip().map_err(|e| map_err(e, password))?,
            Some(real) => {
                arc = match header.extract_to(&real) {
                    Ok(a) => a,
                    Err(e) => {
                        let _ = std::fs::remove_file(&real);
                        return Err(map_err(e, password));
                    }
                };
                sink.file_done(&name, size);
            }
        }
    }
    sink.finish();
    Ok((sink.extracted, sink.skipped))
}

pub fn test(path: &Path, password: Option<&str>, p: Progress, cancel: Cancel) -> Result<usize> {
    let all = infos(path, password)?;
    let total: u64 = all.iter().map(|i| i.size).sum();
    let pw = password.map(str::to_string);
    let mut arc = archive(path, &pw).open_for_processing().map_err(|e| map_err(e, password))?;
    let mut done = 0u64;
    let mut count = 0usize;
    while let Some(header) = arc.read_header().map_err(|e| map_err(e, password))? {
        check(cancel)?;
        let name = header.entry().filename.to_string_lossy().to_string();
        let size = header.entry().unpacked_size;
        p(done, total, &name);
        arc = header.test().map_err(|e| match map_err(e, password) {
            ArchiveError::Msg(_) => ArchiveError::msg(format!("손상된 항목이 있습니다: {name}")),
            other => other,
        })?;
        done += size;
        count += 1;
    }
    p(total, total, "");
    Ok(count)
}

// ------------------------------------------------------------ 새로 만들기 (rar.exe)
/// WinRAR의 명령줄 rar.exe 위치를 찾는다 (PATH, 환경 변수 RAR_EXE, 기본 설치 폴더).
pub fn find_rar() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RAR_EXE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let c = dir.join("rar.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(base) = std::env::var_os(var) {
            let c = PathBuf::from(base).join("WinRAR").join("Rar.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

pub fn create(
    sources: &[PathBuf],
    tmp: &Path,
    level: Level,
    password: Option<&str>,
    p: Progress,
    cancel: Cancel,
) -> Result<()> {
    let rar = find_rar().ok_or_else(|| {
        ArchiveError::msg(
            "RAR 압축을 만들려면 WinRAR의 rar.exe가 필요합니다. (RAR 압축 알고리즘은 비공개라 직접 구현할 수 없습니다.)\n\
             WinRAR를 설치하거나 rar.exe 경로를 환경 변수 RAR_EXE에 지정하세요.",
        )
    })?;
    let m = match level {
        Level::Fast => "-m1",
        Level::Normal => "-m3",
        Level::Max => "-m5",
    };
    let n = sources.len() as u64;
    for (i, src) in sources.iter().enumerate() {
        check(cancel)?;
        let src = absolute(src);
        let name = src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        p(i as u64, n, &name);
        let mut cmd = Command::new(&rar);
        cmd.current_dir(src.parent().unwrap_or(Path::new(".")))
            .args(["a", "-ma5", m, "-r", "-y", "-idq"]);
        if let Some(pw) = password {
            cmd.arg(format!("-hp{pw}")); // 파일 이름까지 암호화
        }
        cmd.arg("--").arg(tmp).arg(&name);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| ArchiveError::msg(format!("rar.exe를 실행할 수 없습니다: {e}")))?;
        let mut out = child.stdout.take();
        let mut err = child.stderr.take();
        let t1 = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out.as_mut() {
                let _ = o.read_to_string(&mut s);
            }
            s
        });
        let t2 = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = err.as_mut() {
                let _ = o.read_to_string(&mut s);
            }
            s
        });
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ArchiveError::Cancelled);
            }
            match child.try_wait()? {
                Some(s) => break s,
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        let text = format!("{}{}", t1.join().unwrap_or_default(), t2.join().unwrap_or_default());
        if !status.success() {
            let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
            return Err(ArchiveError::msg(format!("rar.exe가 실패했습니다 (코드 {}): {last}", status.code().unwrap_or(-1))));
        }
    }
    p(n, n, "");
    Ok(())
}
