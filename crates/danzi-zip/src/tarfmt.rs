//! TAR, TAR.GZ, TAR.BZ2, TAR.XZ (암호 없음).

use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lzma_rust2::{XzOptions, XzReader, XzWriter};
use tar::{Archive, Builder, EntryType, Header};

use crate::core::*;

fn reader(path: &Path, fmt: Format) -> Result<(Box<dyn Read>, Arc<AtomicU64>, u64)> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    let count = Arc::new(AtomicU64::new(0));
    let src = BufReader::new(CountingReader { inner: f, count: count.clone() });
    let r: Box<dyn Read> = match fmt {
        Format::TarGz => Box::new(flate2::bufread::MultiGzDecoder::new(src)),
        Format::TarBz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(src)),
        Format::TarXz => Box::new(XzReader::new(src, true)),
        _ => Box::new(src),
    };
    Ok((r, count, len))
}

fn entry_name(e: &tar::Entry<'_, impl Read>) -> String {
    e.path().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

pub fn list(path: &Path, fmt: Format) -> Result<Vec<Entry>> {
    let (r, _, _) = reader(path, fmt)?;
    let mut a = Archive::new(r);
    let mut out = Vec::new();
    for e in a.entries()? {
        let e = e?;
        let ty = e.header().entry_type();
        // pax 전역 헤더 등 메타 항목은 목록에서 뺀다
        if matches!(ty, EntryType::XGlobalHeader | EntryType::XHeader | EntryType::GNULongName | EntryType::GNULongLink) {
            continue;
        }
        let name = entry_name(&e).trim_end_matches('/').to_string();
        out.push(Entry { name, compressed: None, size: e.size(), is_dir: ty.is_dir() });
    }
    Ok(out)
}

pub fn extract(
    path: &Path,
    fmt: Format,
    out_dir: &Path,
    conflict: Conflict,
    p: Progress,
    cancel: Cancel,
    only: Option<&[String]>,
) -> Result<(usize, usize)> {
    let (r, count, len) = reader(path, fmt)?;
    let mut sink = Sink::new(out_dir, conflict, len, p, cancel)?;
    sink.use_counter(count.clone(), len);
    let mut a = Archive::new(r);
    for e in a.entries()? {
        check(cancel)?;
        let mut e = e?;
        let name = entry_name(&e).trim_end_matches('/').to_string();
        let ty = e.header().entry_type();
        sink.validate(&name)?;
        if !wanted(&name, only) {
            continue;
        }
        if ty.is_symlink() || ty.is_hard_link() {
            continue; // 링크는 보안상 건너뜀
        }
        if ty.is_dir() {
            sink.dir(&name)?;
        } else if ty.is_file() || ty == EntryType::Continuous {
            sink.file(&name, 0, &mut e)?;
        }
    }
    sink.finish();
    Ok((sink.extracted, sink.skipped))
}

pub fn test(path: &Path, fmt: Format, p: Progress, cancel: Cancel) -> Result<usize> {
    let (r, count, len) = reader(path, fmt)?;
    let mut a = Archive::new(r);
    let mut n = 0usize;
    for e in a.entries()? {
        check(cancel)?;
        let mut e = e?;
        let name = entry_name(&e);
        p(count.load(Ordering::Relaxed).min(len), len, &name);
        if e.header().entry_type().is_file() {
            copy_with(&mut e, &mut io::sink(), cancel, &mut |_| {
                p(count.load(Ordering::Relaxed).min(len), len, &name);
            })?;
        }
        n += 1;
    }
    p(len, len, "");
    Ok(n)
}

pub fn create(
    items: &[Item],
    tmp: &Path,
    fmt: Format,
    level: u32,
    p: Progress,
    cancel: Cancel,
) -> Result<()> {
    let file = io::BufWriter::new(File::create(tmp)?);
    // 압축 스트림은 build가 돌려준 뒤 명시적으로 finish해야 파일이 완성된다
    match fmt {
        Format::TarGz => {
            build(flate2::write::GzEncoder::new(file, flate2::Compression::new(level)), items, p, cancel)?
                .finish()?
                .flush()?;
        }
        Format::TarBz2 => {
            build(bzip2::write::BzEncoder::new(file, bzip2::Compression::new(level)), items, p, cancel)?
                .finish()?
                .flush()?;
        }
        Format::TarXz => {
            let w = XzWriter::new(file, XzOptions::with_preset(level))
                .map_err(|e| ArchiveError::msg(format!("xz 압축을 시작할 수 없습니다: {e}")))?;
            build(w, items, p, cancel)?
                .finish()
                .map_err(|e| ArchiveError::msg(format!("xz 압축을 마칠 수 없습니다: {e}")))?
                .flush()?;
        }
        _ => {
            build(file, items, p, cancel)?.flush()?;
        }
    }
    Ok(())
}

fn build<W: Write>(w: W, items: &[Item], p: Progress, cancel: Cancel) -> Result<W> {
    let total: u64 = items.iter().map(|i| std::fs::metadata(&i.path).map(|m| m.len()).unwrap_or(0)).sum();
    let mut b = Builder::new(w);
    b.mode(tar::HeaderMode::Complete);
    let mut done = 0u64;
    for it in items {
        check(cancel)?;
        p(done, total, &it.arc);
        if it.is_dir {
            b.append_dir(&it.arc, &it.path)?;
            continue;
        }
        let mut f = File::open(&it.path)?;
        let mut h = Header::new_gnu();
        h.set_metadata(&f.metadata()?);
        let pr = ProgressRead { inner: &mut f, cancel, done: &mut done, total, p, name: &it.arc };
        b.append_data(&mut h, &it.arc, pr)?;
    }
    let w = b.into_inner()?;
    p(total, total, "");
    Ok(w)
}
struct ProgressRead<'a, R> {
    inner: R,
    cancel: Cancel<'a>,
    done: &'a mut u64,
    total: u64,
    p: Progress<'a>,
    name: &'a str,
}

impl<R: Read> Read for ProgressRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        (self.p)(*self.done, self.total, self.name);
        Ok(n)
    }
}
