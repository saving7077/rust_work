//! 형식·오류·경로 유틸 (압축 로직과 무관한 공통 부분).

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 지원하는 압축 형식.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    Rar,
    Egg,
}

impl Format {
    pub const ALL: [Format; 8] = [
        Format::Zip,
        Format::SevenZ,
        Format::Tar,
        Format::TarGz,
        Format::TarBz2,
        Format::TarXz,
        Format::Rar,
        Format::Egg,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::Rar => "rar",
            Format::Egg => "egg",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::SevenZ => ".7z",
            Format::Tar => ".tar",
            Format::TarGz => ".tar.gz",
            Format::TarBz2 => ".tar.bz2",
            Format::TarXz => ".tar.xz",
            Format::Rar => ".rar",
            Format::Egg => ".egg",
        }
    }

    pub fn from_name(s: &str) -> Option<Format> {
        Format::ALL.iter().copied().find(|f| f.name() == s)
    }

    pub fn is_tar(self) -> bool {
        matches!(self, Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz)
    }

    /// 새로 만들 때 암호를 지원하는가 (RAR은 WinRAR의 rar.exe 필요).
    pub fn can_password(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ | Format::Rar)
    }
}

/// 압축 수준.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Fast,
    Normal,
    Max,
}

impl Level {
    pub fn value(self) -> u32 {
        match self {
            Level::Fast => 1,
            Level::Normal => 6,
            Level::Max => 9,
        }
    }

    pub fn from_name(s: &str) -> Option<Level> {
        match s {
            "fast" => Some(Level::Fast),
            "normal" => Some(Level::Normal),
            "max" => Some(Level::Max),
            _ => None,
        }
    }
}

/// 같은 이름의 파일이 있을 때.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Overwrite,
    Skip,
    Rename,
}

impl Conflict {
    pub fn from_name(s: &str) -> Option<Conflict> {
        match s {
            "overwrite" => Some(Conflict::Overwrite),
            "skip" => Some(Conflict::Skip),
            "rename" => Some(Conflict::Rename),
            _ => None,
        }
    }
}

/// 진행 콜백: (완료량, 전체량, 현재 항목). 단위는 형식마다 다를 수 있다(항목 수 또는 바이트).
pub type Progress<'a> = &'a (dyn Fn(u64, u64, &str) + Sync);
/// 취소 플래그.
pub type Cancel<'a> = &'a AtomicBool;

pub fn no_progress(_: u64, _: u64, _: &str) {}

/// 목록의 한 항목.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// 압축 크기 (알 수 없으면 None)
    pub compressed: Option<u64>,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug)]
pub enum ArchiveError {
    /// 사용자에게 그대로 보여 줄 수 있는 메시지
    Msg(String),
    PasswordRequired(String),
    WrongPassword(String),
    Cancelled,
    Io(io::Error),
}

pub type Result<T> = std::result::Result<T, ArchiveError>;

impl ArchiveError {
    pub fn msg(s: impl Into<String>) -> ArchiveError {
        ArchiveError::Msg(s.into())
    }
    pub fn corrupt() -> ArchiveError {
        ArchiveError::msg("압축 파일이 손상되었거나 올바른 형식이 아닙니다.")
    }
    pub fn is_password(&self) -> bool {
        matches!(self, ArchiveError::PasswordRequired(_) | ArchiveError::WrongPassword(_))
    }
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArchiveError::Msg(s) | ArchiveError::PasswordRequired(s) | ArchiveError::WrongPassword(s) => {
                f.write_str(s)
            }
            ArchiveError::Cancelled => f.write_str("사용자가 취소했습니다."),
            ArchiveError::Io(e) => f.write_str(&io_message(e)),
        }
    }
}

impl std::error::Error for ArchiveError {}

impl From<io::Error> for ArchiveError {
    fn from(e: io::Error) -> Self {
        // 디코더가 InvalidData/UnexpectedEof로 알리는 손상은 손상 메시지로 통일
        match e.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => ArchiveError::corrupt(),
            _ => ArchiveError::Io(e),
        }
    }
}

fn io_message(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            "권한이 없어 파일에 접근할 수 없습니다. (다른 프로그램이 사용 중이거나 보호된 폴더일 수 있습니다.)".into()
        }
        io::ErrorKind::NotFound => "파일 또는 폴더를 찾을 수 없습니다.".into(),
        _ if e.raw_os_error() == Some(112) || e.raw_os_error() == Some(28) => "디스크 공간이 부족합니다.".into(),
        _ => format!("파일 처리 중 오류가 발생했습니다: {e}"),
    }
}

/// 사용자에게 보여 줄 한국어 메시지.
pub fn friendly_error(e: &ArchiveError) -> String {
    e.to_string()
}

pub fn check(cancel: Cancel) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(ArchiveError::Cancelled)
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------- 경로 유틸
fn all_exts() -> Vec<&'static str> {
    let mut v: Vec<&str> = Format::ALL.iter().map(|f| f.ext()).collect();
    v.extend([".tgz", ".tbz2", ".txz"]);
    v.sort_by_key(|e| std::cmp::Reverse(e.len()));
    v
}

/// 'name (1).ext'로 바꿔 덮어쓰기를 피한다 (.tar.gz 같은 이중 확장자 지원).
pub fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let s = path.to_string_lossy().to_string();
    let low = s.to_lowercase();
    let (base, ext) = match all_exts().into_iter().find(|e| low.ends_with(e)) {
        Some(e) => (s[..s.len() - e.len()].to_string(), s[s.len() - e.len()..].to_string()),
        None => match path.extension() {
            Some(x) => {
                let x = format!(".{}", x.to_string_lossy());
                (s[..s.len() - x.len()].to_string(), x)
            }
            None => (s.clone(), String::new()),
        },
    };
    let mut n = 1;
    loop {
        let p = PathBuf::from(format!("{base} ({n}){ext}"));
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

/// 'a/b.tar.gz' -> 'a/b'
pub fn archive_stem(archive: &Path) -> PathBuf {
    let abs = absolute(archive);
    let s = abs.to_string_lossy().to_string();
    let low = s.to_lowercase();
    if let Some(e) = all_exts().into_iter().find(|e| low.ends_with(e)) {
        return PathBuf::from(&s[..s.len() - e.len()]);
    }
    abs.with_extension("")
}

/// 압축 파일 이름의 폴더. 이미 있으면 번호를 붙인다.
pub fn default_extract_dir(archive: &Path) -> PathBuf {
    let base = archive_stem(archive);
    let mut out = base.clone();
    let mut n = 1;
    while out.exists() {
        out = PathBuf::from(format!("{} ({n})", base.display()));
        n += 1;
    }
    out
}

/// 상대 경로를 절대 경로로 (존재하지 않아도 됨, `\\?\` 접두사 없이).
pub fn absolute(p: &Path) -> PathBuf {
    let p = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|c| c.join(p)).unwrap_or_else(|_| p.to_path_buf())
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Zip Slip 방지: 이름을 정규화해 out_dir 안의 경로를 돌려주고, 밖이면 거부한다.
pub fn safe_target(out_dir: &Path, name: &str) -> Result<PathBuf> {
    let bad = || ArchiveError::msg(format!("안전하지 않은 경로가 포함되어 있습니다: {name}"));
    let norm = name.replace('\\', "/");
    let mut target = out_dir.to_path_buf();
    for part in norm.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(bad()),
            p => {
                // 드라이브 문자(C:) 등 절대 경로 요소 차단
                if p.contains(':') || p.chars().any(|c| c == '\0') {
                    return Err(bad());
                }
                target.push(p);
            }
        }
    }
    Ok(target)
}

/// 충돌 정책 적용. 쓸 경로를 반환하고, 건너뛰면 None.
pub fn resolve_conflict(target: &Path, policy: Conflict) -> Option<PathBuf> {
    if target.is_file() {
        match policy {
            Conflict::Skip => return None,
            Conflict::Rename => return Some(unique_path(target)),
            Conflict::Overwrite => {}
        }
    }
    Some(target.to_path_buf())
}

/// only(이름/폴더 목록)가 주어지면 그 항목과 하위 항목만 대상으로 한다.
pub fn wanted(name: &str, only: Option<&[String]>) -> bool {
    let Some(only) = only else { return true };
    let n = name.replace('\\', "/");
    let n = n.trim_matches('/');
    only.iter().any(|o| n == o || n.starts_with(&format!("{o}/")))
}

/// 파일 시그니처(매직 넘버)를 우선하고, 모호하면 확장자로 판별한다.
pub fn detect_format(path: &Path) -> Result<Format> {
    let mut f = fs::File::open(path)
        .map_err(|e| ArchiveError::msg(format!("파일을 열 수 없습니다: {e}")))?;
    let mut head = [0u8; 8];
    let n = read_fully(&mut f, &mut head);
    let head = &head[..n];
    let ustar = {
        use std::io::Seek;
        let mut b = [0u8; 5];
        if f.seek(io::SeekFrom::Start(257)).is_ok() && read_fully(&mut f, &mut b) == 5 {
            Some(b)
        } else {
            None
        }
    };
    let low = path.to_string_lossy().to_lowercase();
    if head.len() >= 4 && &head[..2] == b"PK" && matches!(&head[2..4], [3, 4] | [5, 6] | [7, 8]) {
        return Ok(Format::Zip);
    }
    if head.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]) {
        return Ok(Format::SevenZ);
    }
    if head.starts_with(b"Rar!\x1a\x07") {
        return Ok(Format::Rar);
    }
    if head.starts_with(b"EGGA") {
        return Ok(Format::Egg);
    }
    if ustar.as_ref().is_some_and(|u| u == b"ustar") {
        return Ok(Format::Tar);
    }
    if head.starts_with(&[0x1f, 0x8b]) {
        return Ok(Format::TarGz);
    }
    if head.starts_with(b"BZh") {
        return Ok(Format::TarBz2);
    }
    if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) {
        return Ok(Format::TarXz);
    }
    // 시그니처가 없는 오래된 tar 등은 확장자로 판단
    let mut fmts = Format::ALL.to_vec();
    fmts.sort_by_key(|f| std::cmp::Reverse(f.ext().len()));
    for f in fmts {
        if low.ends_with(f.ext()) {
            return Ok(f);
        }
    }
    Err(ArchiveError::msg("지원하지 않는 압축 형식이거나 손상된 파일입니다."))
}

fn read_fully(r: &mut impl Read, buf: &mut [u8]) -> usize {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    n
}

/// 압축할 항목: (실제 경로, 압축 내 경로, 디렉터리 여부). 빈 폴더도 보존한다.
#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub arc: String,
    pub is_dir: bool,
}

pub fn collect(sources: &[PathBuf]) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for src in sources {
        let src = absolute(src);
        if !src.exists() {
            return Err(ArchiveError::msg(format!("경로를 찾을 수 없습니다: {}", src.display())));
        }
        let root = src.parent().map(Path::to_path_buf).unwrap_or_default();
        if src.is_file() {
            let name = src.file_name().unwrap().to_string_lossy().to_string();
            items.push(Item { path: src, arc: name, is_dir: false });
            continue;
        }
        walk(&src, &root, &mut items)?;
    }
    Ok(items)
}

fn walk(dir: &Path, root: &Path, items: &mut Vec<Item>) -> Result<()> {
    let rel = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().replace('\\', "/");
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    if entries.is_empty() {
        items.push(Item { path: dir.to_path_buf(), arc: rel, is_dir: true });
        return Ok(());
    }
    for e in entries {
        let p = e.path();
        // 심볼릭 링크/정션은 따라가지 않는다 (무한 순환·루트 이탈 방지)
        let ft = e.file_type()?;
        if ft.is_dir() && !is_reparse(&p) {
            walk(&p, root, items)?;
        } else if ft.is_file() {
            let name = e.file_name().to_string_lossy().to_string();
            items.push(Item { path: p, arc: format!("{rel}/{name}"), is_dir: false });
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(false)
}
#[cfg(not(windows))]
fn is_reparse(p: &Path) -> bool {
    fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// 읽은 바이트 수를 세는 Read 래퍼 (진행률용).
pub struct CountingReader<R> {
    pub inner: R,
    pub count: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// 취소를 확인하며 복사하고, 청크마다 `on_bytes`를 호출한다.
pub fn copy_with(
    r: &mut dyn Read,
    w: &mut dyn io::Write,
    cancel: Cancel,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<u64> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        check(cancel)?;
        let n = r.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        w.write_all(&buf[..n])?;
        total += n as u64;
        on_bytes(n as u64);
    }
}

/// 해제 공통 처리: 안전한 경로 계산, 충돌 정책, 진행률, 실패 시 부분 파일 삭제.
pub struct Sink<'a> {
    out_dir: PathBuf,
    conflict: Conflict,
    cancel: Cancel<'a>,
    progress: Progress<'a>,
    total: u64,
    done: u64,
    pub extracted: usize,
    pub skipped: usize,
    /// 외부 진행 카운터 (압축 입력을 읽은 바이트 수, 전체). tar처럼 전체 크기를 미리 모를 때 쓴다.
    ext: Option<(std::sync::Arc<std::sync::atomic::AtomicU64>, u64)>,
}

impl<'a> Sink<'a> {
    pub fn new(out_dir: &Path, conflict: Conflict, total: u64, p: Progress<'a>, cancel: Cancel<'a>) -> Result<Self> {
        fs::create_dir_all(out_dir)?;
        let out_dir = fs::canonicalize(out_dir).map(strip_verbatim).unwrap_or_else(|_| absolute(out_dir));
        Ok(Sink { out_dir, conflict, cancel, progress: p, total, done: 0, extracted: 0, skipped: 0, ext: None })
    }

    pub fn use_counter(&mut self, c: std::sync::Arc<std::sync::atomic::AtomicU64>, total: u64) {
        self.ext = Some((c, total));
    }

    fn report(&self, done: u64, name: &str) {
        match &self.ext {
            Some((c, t)) => (self.progress)(c.load(Ordering::Relaxed).min(*t), *t, name),
            None => (self.progress)(done, self.total, name),
        }
    }

    pub fn out_dir(&self) -> &Path {
        &self.out_dir
    }

    /// 이름이 out_dir 안인지 미리 검사한다 (해제 전에 전체를 훑을 때).
    pub fn validate(&self, name: &str) -> Result<()> {
        safe_target(&self.out_dir, name).map(|_| ())
    }

    pub fn dir(&mut self, name: &str) -> Result<()> {
        check(self.cancel)?;
        let t = safe_target(&self.out_dir, name)?;
        fs::create_dir_all(t)?;
        Ok(())
    }

    /// 파일 하나를 쓴다. 건너뛰면 reader를 읽지 않고 `skip_bytes`만큼 진행률을 올린다.
    pub fn file(&mut self, name: &str, size_hint: u64, r: &mut dyn Read) -> Result<()> {
        check(self.cancel)?;
        let target = safe_target(&self.out_dir, name)?;
        self.report(self.done, name);
        let Some(real) = resolve_conflict(&target, self.conflict) else {
            self.skipped += 1;
            self.done += size_hint;
            return Ok(());
        };
        if let Some(parent) = real.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&real)?;
        let mut done = self.done;
        let this = &*self;
        let res = copy_with(r, &mut out, this.cancel, &mut |n| {
            done += n;
            this.report(done, name);
        });
        drop(out);
        match res {
            Ok(_) => {
                self.done = done;
                self.extracted += 1;
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(&real);
                Err(e)
            }
        }
    }

    /// 파일을 외부 도구가 직접 쓰는 경우: 쓸 경로를 정한다. 건너뛰면 None.
    pub fn plan_file(&mut self, name: &str, size: u64) -> Result<Option<PathBuf>> {
        check(self.cancel)?;
        let target = safe_target(&self.out_dir, name)?;
        self.report(self.done, name);
        match resolve_conflict(&target, self.conflict) {
            Some(real) => {
                if let Some(parent) = real.parent() {
                    fs::create_dir_all(parent)?;
                }
                Ok(Some(real))
            }
            None => {
                self.skipped += 1;
                self.done += size;
                Ok(None)
            }
        }
    }

    /// plan_file로 정한 파일을 다 썼을 때.
    pub fn file_done(&mut self, name: &str, size: u64) {
        self.done += size;
        self.extracted += 1;
        self.report(self.done, name);
    }

    pub fn finish(&mut self) {
        match &self.ext {
            Some((_, t)) => (self.progress)(*t, *t, ""),
            None => (self.progress)(self.total, self.total, ""),
        }
    }
}

/// `\\?\C:\...` 접두사를 떼어 일반 경로로.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

/// 바이트 수를 '27.0 KB' 형태로.
pub fn fmt_size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    for unit in ["KB", "MB", "GB", "TB"] {
        v /= 1024.0;
        if v < 1024.0 || unit == "TB" {
            return format!("{v:.1} {unit}");
        }
    }
    unreachable!()
}

/// 폴더면 하위 합계, 파일이면 크기.
pub fn folder_size(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0;
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() && !is_reparse(&p) => total += folder_size(&p),
                Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}
