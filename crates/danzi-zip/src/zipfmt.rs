//! ZIP (암호는 AES-256).

use std::fs::File;
use std::io::{self, BufReader};
use std::path::Path;

use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use crate::core::*;

type Zip = ZipArchive<BufReader<File>>;

/// UTF-8 플래그가 없는 이름은 CP949로 복원한다.
fn decode_name(raw: &[u8]) -> String {
    let s = match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, had_err) = encoding_rs::EUC_KR.decode(raw);
            if had_err { String::from_utf8_lossy(raw).into_owned() } else { cow.into_owned() }
        }
    };
    s.replace('\\', "/")
}

fn open(path: &Path) -> Result<Zip> {
    let f = File::open(path)?;
    ZipArchive::new(BufReader::new(f)).map_err(map_err)
}

fn map_err(e: ZipError) -> ArchiveError {
    match e {
        ZipError::Io(e) => e.into(),
        ZipError::InvalidPassword => ArchiveError::WrongPassword("암호가 올바르지 않습니다.".into()),
        ZipError::CompressionMethodNotSupported(m) => {
            ArchiveError::msg(format!("지원하지 않는 ZIP 압축 방식입니다. (방식 {m})"))
        }
        _ => ArchiveError::corrupt(),
    }
}

struct Info {
    name: String,
    comp: u64,
    size: u64,
    is_dir: bool,
    encrypted: bool,
}

fn infos(z: &mut Zip) -> Result<Vec<Info>> {
    let mut v = Vec::with_capacity(z.len());
    for i in 0..z.len() {
        let f = z.by_index_raw(i).map_err(map_err)?;
        let mut name = decode_name(f.name_raw());
        let is_dir = f.is_dir() || name.ends_with('/');
        if is_dir {
            name = name.trim_end_matches('/').to_string();
        }
        v.push(Info { name, comp: f.compressed_size(), size: f.size(), is_dir, encrypted: f.encrypted() });
    }
    Ok(v)
}

pub fn list(path: &Path, _password: Option<&str>) -> Result<Vec<Entry>> {
    let mut z = open(path)?;
    Ok(infos(&mut z)?
        .into_iter()
        .map(|i| Entry { name: i.name, compressed: Some(i.comp), size: i.size, is_dir: i.is_dir })
        .collect())
}

/// 항목 하나를 열어 reader로 넘긴다. 암호/손상 오류를 사용자용 오류로 바꾼다.
fn with_entry<T>(
    z: &mut Zip,
    idx: usize,
    password: Option<&str>,
    f: impl FnOnce(&mut dyn io::Read) -> Result<T>,
) -> Result<T> {
    let res = match password {
        Some(pw) => z.by_index_decrypt(idx, pw.as_bytes()),
        None => z.by_index(idx),
    };
    let mut file = res.map_err(|e| match (&e, password) {
        (ZipError::InvalidPassword, _) => ArchiveError::WrongPassword("암호가 올바르지 않습니다.".into()),
        (_, Some(_)) => ArchiveError::WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.".into()),
        _ => map_err(e),
    })?;
    match f(&mut file) {
        // 잘못된 암호로 읽으면 CRC/인증 오류가 난다
        Err(ArchiveError::Msg(_)) if password.is_some() => {
            Err(ArchiveError::WrongPassword("암호가 올바르지 않거나 파일이 손상되었습니다.".into()))
        }
        other => other,
    }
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
    let mut z = open(path)?;
    let all = infos(&mut z)?;
    let members: Vec<(usize, &Info)> =
        all.iter().enumerate().filter(|(_, i)| wanted(&i.name, only)).collect();
    if members.iter().any(|(_, i)| i.encrypted) && password.is_none() {
        return Err(ArchiveError::PasswordRequired("암호가 필요한 ZIP 파일입니다.".into()));
    }
    let total: u64 = members.iter().map(|(_, i)| i.size).sum();
    let mut sink = Sink::new(out_dir, conflict, total, p, cancel)?;
    for (_, i) in &members {
        sink.validate(&i.name)?;
    }
    for (idx, info) in members {
        if info.is_dir {
            sink.dir(&info.name)?;
            continue;
        }
        with_entry(&mut z, idx, password, |r| sink.file(&info.name, info.size, r))?;
    }
    sink.finish();
    Ok((sink.extracted, sink.skipped))
}

pub fn test(path: &Path, password: Option<&str>, p: Progress, cancel: Cancel) -> Result<usize> {
    let mut z = open(path)?;
    let all = infos(&mut z)?;
    if all.iter().any(|i| i.encrypted) && password.is_none() {
        return Err(ArchiveError::PasswordRequired("암호가 필요한 ZIP 파일입니다.".into()));
    }
    let total: u64 = all.iter().map(|i| i.size).sum();
    let mut done = 0u64;
    for (idx, info) in all.iter().enumerate() {
        check(cancel)?;
        p(done, total, &info.name);
        if info.is_dir {
            continue;
        }
        with_entry(&mut z, idx, password, |r| {
            copy_with(r, &mut io::sink(), cancel, &mut |n| {
                done += n;
                p(done, total, &info.name);
            })
            .map(|_| ())
            .map_err(|e| match e {
                ArchiveError::Cancelled => e,
                _ => ArchiveError::msg(format!("손상된 항목이 있습니다: {}", info.name)),
            })
        })?;
    }
    p(total, total, "");
    Ok(all.len())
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
    let mut zw = ZipWriter::new(File::create(tmp)?);
    let mut done = 0u64;
    for it in items {
        check(cancel)?;
        p(done, total, &it.arc);
        let base = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(level as i64));
        let opts = match password {
            Some(pw) => base.with_aes_encryption(AesMode::Aes256, pw),
            None => base,
        };
        if it.is_dir {
            zw.add_directory(it.arc.clone(), opts).map_err(map_err)?;
            continue;
        }
        let mut f = File::open(&it.path)?;
        let size = f.metadata()?.len();
        zw.start_file(it.arc.clone(), opts.large_file(size >= 0xFFFF_FFFF)).map_err(map_err)?;
        copy_with(&mut f, &mut zw, cancel, &mut |n| {
            done += n;
            p(done, total, &it.arc);
        })?;
    }
    zw.finish().map_err(map_err)?;
    Ok(())
}
