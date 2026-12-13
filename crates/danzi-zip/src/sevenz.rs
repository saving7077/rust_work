//! 7z (LZMA2, 암호는 AES-256 + 파일 이름 암호화).

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderConfiguration, Error, Password};

use crate::core::*;

fn pw(password: Option<&str>) -> Password {
    match password {
        Some(p) => Password::new(p),
        None => Password::empty(),
    }
}

fn map_err(e: Error, password: Option<&str>) -> ArchiveError {
    match e {
        Error::PasswordRequired => ArchiveError::PasswordRequired("암호가 필요한 7z 파일입니다.".into()),
        Error::MaybeBadPassword(_) => {
            ArchiveError::WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.".into())
        }
        Error::FileOpen(e, _) => ArchiveError::Io(e),
        Error::Io(e, _) if !matches!(e.kind(), std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof) => {
            ArchiveError::Io(e)
        }
        Error::UnsupportedCompressionMethod(m) => {
            ArchiveError::msg(format!("지원하지 않는 7z 압축 방식입니다: {m}"))
        }
        _ if password.is_some() => {
            ArchiveError::WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.".into())
        }
        _ => ArchiveError::corrupt(),
    }
}

fn open(path: &Path, password: Option<&str>) -> Result<ArchiveReader<BufReader<File>>> {
    let f = BufReader::new(File::open(path)?);
    ArchiveReader::new(f, pw(password)).map_err(|e| {
        // 파일 이름까지 암호화된 7z는 열 때 암호를 요구한다
        map_err(e, password)
    })
}

pub fn list(path: &Path, password: Option<&str>) -> Result<Vec<Entry>> {
    let r = open(path, password)?;
    Ok(r.archive()
        .files
        .iter()
        .map(|e| Entry {
            name: e.name().replace('\\', "/"),
            compressed: if e.compressed_size > 0 { Some(e.compressed_size) } else { None },
            size: e.size,
            is_dir: e.is_directory(),
        })
        .collect())
}

fn needs_password(r: &ArchiveReader<BufReader<File>>) -> bool {
    (0..r.archive().files.len()).any(|i| r.archive().is_file_encrypted(i))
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
    let mut r = open(path, password)?;
    if needs_password(&r) && password.is_none() {
        return Err(ArchiveError::PasswordRequired("암호가 필요한 7z 파일입니다.".into()));
    }
    let total: u64 = r
        .archive()
        .files
        .iter()
        .filter(|e| wanted(e.name(), only))
        .map(|e| e.size)
        .sum();
    let mut sink = Sink::new(out_dir, conflict, total, p, cancel)?;
    for e in r.archive().files.iter().filter(|e| wanted(e.name(), only)) {
        sink.validate(e.name())?;
    }
    let mut failure: Option<ArchiveError> = None;
    let res = r.for_each_entries(|entry, reader| {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            failure = Some(ArchiveError::Cancelled);
            return Ok(false);
        }
        if !wanted(entry.name(), only) {
            // 솔리드 블록은 앞 데이터를 읽어야 하므로 건너뛸 항목도 소비해야 한다
            let mut buf = [0u8; 64 * 1024];
            while reader.read(&mut buf)? > 0 {}
            return Ok(true);
        }
        let name = entry.name().replace('\\', "/");
        let step = if entry.is_directory() {
            sink.dir(&name)
        } else {
            sink.file(&name, entry.size, reader)
        };
        match step {
            Ok(()) => Ok(true),
            Err(e) => {
                failure = Some(e);
                Ok(false)
            }
        }
    });
    if let Some(e) = failure {
        return Err(e);
    }
    res.map_err(|e| map_err(e, password))?;
    sink.finish();
    Ok((sink.extracted, sink.skipped))
}

pub fn test(path: &Path, password: Option<&str>, p: Progress, cancel: Cancel) -> Result<usize> {
    let mut r = open(path, password)?;
    if needs_password(&r) && password.is_none() {
        return Err(ArchiveError::PasswordRequired("암호가 필요한 7z 파일입니다.".into()));
    }
    let count = r.archive().files.len();
    let total: u64 = r.archive().files.iter().map(|e| e.size).sum();
    let mut done = 0u64;
    let mut failure: Option<ArchiveError> = None;
    let res = r.for_each_entries(|entry, reader| {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            failure = Some(ArchiveError::Cancelled);
            return Ok(false);
        }
        let name = entry.name().replace('\\', "/");
        p(done, total, &name);
        // CRC는 블록 읽기가 끝날 때 검증된다
        if let Err(e) = copy_with(reader, &mut std::io::sink(), cancel, &mut |n| {
            done += n;
            p(done, total, &name);
        }) {
            failure = Some(e);
            return Ok(false);
        }
        Ok(true)
    });
    if let Some(e) = failure {
        return Err(e);
    }
    res.map_err(|e| match map_err(e, password) {
        ArchiveError::Msg(_) => ArchiveError::msg("손상된 항목이 있습니다."),
        other => other,
    })?;
    p(total, total, "");
    Ok(count)
}

pub fn create(
    items: &[Item],
    tmp: &Path,
    level: u32,
    password: Option<&str>,
    p: Progress,
    cancel: Cancel,
) -> Result<()> {
    let total: u64 = items.iter().map(|i| std::fs::metadata(&i.path).map(|m| m.len()).unwrap_or(0)).sum();
    let mut w = ArchiveWriter::create(tmp).map_err(|e| map_err(e, None))?;
    let mut methods: Vec<EncoderConfiguration> = Vec::new();
    if let Some(pass) = password {
        methods.push(AesEncoderOptions::new(Password::new(pass)).into());
        w.set_encrypt_header(true); // 파일 이름까지 암호화
    } else {
        w.set_encrypt_header(false);
    }
    methods.push(Lzma2Options::from_level(level).into());
    w.set_content_methods(methods);
    let mut done = 0u64;
    for it in items {
        check(cancel)?;
        p(done, total, &it.arc);
        let entry = ArchiveEntry::from_path(&it.path, it.arc.clone());
        if it.is_dir {
            w.push_archive_entry::<File>(entry, None).map_err(|e| map_err(e, None))?;
        } else {
            let f = ProgressReader { inner: File::open(&it.path)?, cancel, done: &mut done, total, p, name: &it.arc };
            w.push_archive_entry(entry, Some(f)).map_err(|e| map_err(e, None))?;
        }
    }
    check(cancel)?;
    w.finish()?;
    Ok(())
}

struct ProgressReader<'a, R> {
    inner: R,
    cancel: Cancel<'a>,
    done: &'a mut u64,
    total: u64,
    p: Progress<'a>,
    name: &'a str,
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        (self.p)(*self.done, self.total, self.name);
        Ok(n)
    }
}
