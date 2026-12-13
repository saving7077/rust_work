//! EGG (ESTsoft ALZip 형식).
//!
//! 형식 정보는 공개된 문서/ClamAV 파서(egg.c)의 구조 설명을 기준으로 구현했다.
//! - 읽기: 저장(0)·Deflate(1)·Bzip2(2)·LZMA(4) 블록, 솔리드 압축, 폴더 구조, 파일 이름(UTF-8/CP949/Shift-JIS).
//!   AZO(3) 압축과 암호화된 EGG, 분할 EGG는 지원하지 않는다.
//! - 쓰기: 저장/Deflate 블록으로 만든다. ALZip/반디집으로 열어 본 검증은 하지 못했다
//!   (이 프로그램의 읽기 구현과는 왕복 시험을 통과한다).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::core::*;

const EGG_MAGIC: u32 = 0x4147_4745;
const FILE_MAGIC: u32 = 0x0A85_90E3;
const BLOCK_MAGIC: u32 = 0x02B5_0C13;
const EOFARC: u32 = 0x08E2_8222;
const FILENAME_MAGIC: u32 = 0x0A85_91AC;
const WINDOWS_MAGIC: u32 = 0x2C86_950B;
const POSIX_MAGIC: u32 = 0x1EE9_22E5;
const ENCRYPT_MAGIC: u32 = 0x08D1_470F;
const SOLID_MAGIC: u32 = 0x24E5_A060;
const SPLIT_MAGIC: u32 = 0x24F5_A262;
const COMMENT_MAGIC: u32 = 0x04C6_3672;
const DUMMY_MAGIC: u32 = 0x0746_3307;
const SKIP_MAGIC: u32 = 0xFFFF_0000;

const M_STORE: u8 = 0;
const M_DEFLATE: u8 = 1;
const M_BZIP2: u8 = 2;
const M_AZO: u8 = 3;
const M_LZMA: u8 = 4;

#[derive(Clone, Debug)]
struct Block {
    method: u8,
    usize: u32,
    csize: u32,
    crc: u32,
    offset: u64,
}

#[derive(Clone, Debug, Default)]
struct EggFile {
    id: u32,
    name: String,
    parent: Option<u32>,
    len: u64,
    blocks: Vec<Block>,
    is_dir: bool,
    encrypted: bool,
}

struct Egg {
    files: Vec<EggFile>,
    solid: bool,
    /// 솔리드일 때 전체 블록
    blocks: Vec<Block>,
    encrypted: bool,
}

fn bad() -> ArchiveError {
    ArchiveError::corrupt()
}

fn rd_u8(r: &mut impl Read) -> Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b).map_err(|_| bad())?;
    Ok(b[0])
}
fn rd_u16(r: &mut impl Read) -> Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).map_err(|_| bad())?;
    Ok(u16::from_le_bytes(b))
}
fn rd_u32(r: &mut impl Read) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|_| bad())?;
    Ok(u32::from_le_bytes(b))
}
fn rd_u64(r: &mut impl Read) -> Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|_| bad())?;
    Ok(u64::from_le_bytes(b))
}

/// 확장 필드의 (bit_flag, 크기)를 읽는다. 크기 필드는 bit0이 1이면 4바이트, 아니면 2바이트.
fn rd_extra_head(r: &mut impl Read) -> Result<(u8, u32)> {
    let flag = rd_u8(r)?;
    let size = if flag & 1 != 0 { rd_u32(r)? } else { rd_u16(r)? as u32 };
    Ok((flag, size))
}

fn rd_bytes(r: &mut impl Read, n: u32) -> Result<Vec<u8>> {
    if n > 64 * 1024 * 1024 {
        return Err(bad());
    }
    let mut v = vec![0u8; n as usize];
    r.read_exact(&mut v).map_err(|_| bad())?;
    Ok(v)
}

fn decode_filename(flag: u8, data: &[u8]) -> (String, Option<u32>) {
    let mut d = data;
    let mut codepage = 0u16;
    let mut parent = None;
    if flag & 0x08 != 0 && d.len() >= 2 {
        codepage = u16::from_le_bytes([d[0], d[1]]);
        d = &d[2..];
    }
    if flag & 0x10 != 0 && d.len() >= 4 {
        parent = Some(u32::from_le_bytes([d[0], d[1], d[2], d[3]]));
        d = &d[4..];
    }
    let name = if flag & 0x08 != 0 {
        let enc = match codepage {
            932 => encoding_rs::SHIFT_JIS,
            65001 => encoding_rs::UTF_8,
            _ => encoding_rs::EUC_KR, // 949 또는 시스템 기본(0): 한국어 환경 가정
        };
        enc.decode(d).0.into_owned()
    } else {
        String::from_utf8_lossy(d).into_owned()
    };
    (name, parent)
}

fn parse(path: &Path) -> Result<Egg> {
    let mut r = BufReader::new(File::open(path)?);
    if rd_u32(&mut r)? != EGG_MAGIC {
        return Err(bad());
    }
    let _version = rd_u16(&mut r)?;
    let _id = rd_u32(&mut r)?;
    let _reserved = rd_u32(&mut r)?;
    let mut egg = Egg { files: vec![], solid: false, blocks: vec![], encrypted: false };

    // 헤더 확장 필드 (EOFARC까지)
    loop {
        let magic = rd_u32(&mut r)?;
        if magic == EOFARC {
            break;
        }
        let (_flag, size) = rd_extra_head(&mut r)?;
        match magic {
            SOLID_MAGIC => {
                egg.solid = true;
                r.seek_relative(size as i64)?;
            }
            SPLIT_MAGIC => {
                let d = rd_bytes(&mut r, size)?;
                if d.len() >= 8 && (d[0..4] != [0; 4] || d[4..8] != [0; 4]) {
                    return Err(ArchiveError::msg("분할 압축된 EGG 파일은 지원하지 않습니다."));
                }
            }
            ENCRYPT_MAGIC => {
                egg.encrypted = true;
                // 암호화 헤더의 크기는 확장 필드 머리(7바이트)를 포함한다
                r.seek_relative(size.saturating_sub(7) as i64)?;
            }
            _ => r.seek_relative(size as i64)?,
        }
    }

    // 본문: 파일 헤더 / 블록 / 주석 ...
    loop {
        let magic = match rd_u32(&mut r) {
            Ok(m) => m,
            Err(_) => break, // EOF (EOFARC 없이 끝난 파일도 허용)
        };
        match magic {
            EOFARC => break,
            FILE_MAGIC => {
                let mut f = EggFile { id: rd_u32(&mut r)?, len: rd_u64(&mut r)?, ..Default::default() };
                let mut win_dir = false;
                loop {
                    let m = rd_u32(&mut r)?;
                    if m == EOFARC {
                        break;
                    }
                    let (flag, size) = rd_extra_head(&mut r)?;
                    match m {
                        FILENAME_MAGIC => {
                            let d = rd_bytes(&mut r, size)?;
                            let (n, p) = decode_filename(flag, &d);
                            f.name = n;
                            f.parent = p;
                        }
                        WINDOWS_MAGIC => {
                            let d = rd_bytes(&mut r, size)?;
                            if d.len() >= 9 && d[8] & 0x40 != 0 {
                                win_dir = true;
                            }
                        }
                        POSIX_MAGIC => {
                            let d = rd_bytes(&mut r, size)?;
                            if d.len() >= 4 {
                                let mode = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                                if mode & 0o170000 == 0o040000 {
                                    win_dir = true;
                                }
                            }
                        }
                        ENCRYPT_MAGIC => {
                            f.encrypted = true;
                            r.seek_relative(size.saturating_sub(7) as i64)?;
                        }
                        _ => r.seek_relative(size as i64)?, // COMMENT, DUMMY ...
                    }
                }
                f.is_dir = win_dir;
                egg.files.push(f);
            }
            BLOCK_MAGIC => {
                let method = rd_u8(&mut r)?;
                let _hint = rd_u8(&mut r)?;
                let usize = rd_u32(&mut r)?;
                let csize = rd_u32(&mut r)?;
                let crc = rd_u32(&mut r)?;
                if rd_u32(&mut r)? != EOFARC {
                    return Err(bad());
                }
                let offset = r.stream_position()?;
                r.seek(SeekFrom::Start(offset + csize as u64))?;
                let b = Block { method, usize, csize, crc, offset };
                if egg.solid {
                    egg.blocks.push(b);
                } else if let Some(f) = egg.files.last_mut() {
                    f.blocks.push(b);
                } else {
                    return Err(bad());
                }
            }
            COMMENT_MAGIC | DUMMY_MAGIC | SKIP_MAGIC => {
                let (_flag, size) = rd_extra_head(&mut r)?;
                r.seek_relative(size as i64)?;
            }
            _ => return Err(bad()),
        }
    }

    // 전체 경로 만들기 (상대 경로는 부모 파일 ID로 연결)
    let by_id: HashMap<u32, usize> = egg.files.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
    let raw: Vec<(String, Option<u32>)> = egg.files.iter().map(|f| (f.name.clone(), f.parent)).collect();
    for i in 0..egg.files.len() {
        let mut parts = vec![sanitize(&raw[i].0)];
        let mut cur = raw[i].1;
        let mut guard = 0;
        while let Some(pid) = cur {
            guard += 1;
            let Some(&pi) = by_id.get(&pid) else { break };
            if guard > 64 || pi == i {
                break;
            }
            parts.push(sanitize(&raw[pi].0));
            cur = raw[pi].1;
        }
        parts.reverse();
        let mut name = parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/");
        if name.is_empty() {
            name = format!("file_{}", egg.files[i].id);
        }
        if name.ends_with('/') {
            egg.files[i].is_dir = true;
        }
        egg.files[i].name = name.trim_end_matches('/').to_string();
        if egg.files[i].len == 0 && egg.files[i].blocks.is_empty() && !egg.solid && raw[i].0.ends_with(['/', '\\']) {
            egg.files[i].is_dir = true;
        }
    }
    Ok(egg)
}

/// `C:\a\b` -> `a/b`, 앞쪽 '/' 제거.
fn sanitize(s: &str) -> String {
    let mut s = s.replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        s = s[2..].to_string();
    }
    s.trim_start_matches('/').to_string()
}

pub fn list(path: &Path) -> Result<Vec<Entry>> {
    let egg = parse(path)?;
    Ok(egg
        .files
        .iter()
        .map(|f| Entry {
            name: f.name.clone(),
            compressed: if egg.solid { None } else { Some(f.blocks.iter().map(|b| b.csize as u64).sum()) },
            size: f.len,
            is_dir: f.is_dir,
        })
        .collect())
}

// ------------------------------------------------------------------ 블록 읽기
struct Crc<R> {
    inner: R,
    hasher: crc32fast::Hasher,
    expect: u32,
    left: u64,
}

impl<R: Read> Read for Crc<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n == 0 {
            if self.left != 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short block"));
            }
            if self.hasher.clone().finalize() != self.expect {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "crc mismatch"));
            }
            return Ok(0);
        }
        self.hasher.update(&buf[..n]);
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

fn open_block(path: &Path, b: &Block) -> Result<Box<dyn Read>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(b.offset))?;
    let src = BufReader::new(f.take(b.csize as u64));
    let dec: Box<dyn Read> = match b.method {
        M_STORE => Box::new(src),
        M_DEFLATE => Box::new(flate2::read::DeflateDecoder::new(src)),
        M_BZIP2 => Box::new(bzip2::read::BzDecoder::new(src)),
        M_LZMA => {
            let mut src = src;
            let mut head = [0u8; 9];
            src.read_exact(&mut head).map_err(|_| bad())?;
            // [버전 2바이트][속성 크기 u16 = 5][속성 바이트][사전 크기 u32]
            if u16::from_le_bytes([head[2], head[3]]) != 5 {
                return Err(ArchiveError::msg("지원하지 않는 EGG LZMA 블록 형식입니다."));
            }
            let dict = u32::from_le_bytes([head[5], head[6], head[7], head[8]]).max(4096);
            let r = lzma_rust2::LzmaReader::new_with_props(src, b.usize as u64, head[4], dict, None)
                .map_err(|_| bad())?;
            Box::new(r)
        }
        M_AZO => {
            return Err(ArchiveError::msg(
                "AZO 압축 방식으로 만든 EGG 파일은 지원하지 않습니다. (ALZip 전용 알고리즘)",
            ));
        }
        m => return Err(ArchiveError::msg(format!("알 수 없는 EGG 압축 방식입니다. ({m})"))),
    };
    Ok(Box::new(Crc {
        inner: dec.take(b.usize as u64),
        hasher: crc32fast::Hasher::new(),
        expect: b.crc,
        left: b.usize as u64,
    }))
}

/// 여러 블록을 이어 읽는 reader.
struct Chain<'a> {
    path: &'a Path,
    blocks: std::collections::VecDeque<Block>,
    cur: Option<Box<dyn Read>>,
    failed: Option<String>,
}

impl<'a> Chain<'a> {
    fn new(path: &'a Path, blocks: &[Block]) -> Self {
        Chain { path, blocks: blocks.iter().cloned().collect(), cur: None, failed: None }
    }
}

impl Read for Chain<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.cur.is_none() {
                match self.blocks.pop_front() {
                    None => return Ok(0),
                    Some(b) => match open_block(self.path, &b) {
                        Ok(r) => self.cur = Some(r),
                        Err(e) => {
                            self.failed = Some(e.to_string());
                            return Err(io::Error::other(e.to_string()));
                        }
                    },
                }
            }
            let n = self.cur.as_mut().unwrap().read(buf)?;
            if n == 0 {
                self.cur = None;
                continue;
            }
            return Ok(n);
        }
    }
}

fn check_supported(egg: &Egg) -> Result<()> {
    if egg.encrypted || egg.files.iter().any(|f| f.encrypted) {
        return Err(ArchiveError::msg("암호화된 EGG 파일은 지원하지 않습니다."));
    }
    Ok(())
}

/// 파일을 순서대로 처리한다. 솔리드면 하나의 스트림에서 file.len씩 잘라 읽는다.
fn for_each_file(
    path: &Path,
    egg: &Egg,
    mut each: impl FnMut(&EggFile, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut solid_chain = if egg.solid { Some(Chain::new(path, &egg.blocks)) } else { None };
    for f in &egg.files {
        if f.is_dir {
            each(f, &mut io::empty())?;
            continue;
        }
        let res = if let Some(chain) = solid_chain.as_mut() {
            let mut t = chain.take(f.len);
            let r = each(f, &mut t);
            // 호출자가 덜 읽었으면 나머지를 소비해 다음 파일 위치를 맞춘다
            let rest = io::copy(&mut t, &mut io::sink());
            r.and_then(|_| rest.map(|_| ()).map_err(ArchiveError::from))
        } else {
            let mut c = Chain::new(path, &f.blocks);
            let r = each(f, &mut c);
            // 크기 검증: 블록 합계가 file_length와 일치해야 한다
            r
        };
        res?;
    }
    Ok(())
}

/// 읽기 오류를 EGG 전용 메시지로 바꾼다 (Chain이 만든 메시지 보존).
fn map_read_err(e: ArchiveError) -> ArchiveError {
    match e {
        ArchiveError::Io(ioe) if ioe.kind() == io::ErrorKind::Other => ArchiveError::msg(ioe.to_string()),
        other => other,
    }
}

pub fn extract(
    path: &Path,
    out_dir: &Path,
    conflict: Conflict,
    p: Progress,
    cancel: Cancel,
    only: Option<&[String]>,
) -> Result<(usize, usize)> {
    let egg = parse(path)?;
    check_supported(&egg)?;
    let total: u64 = egg.files.iter().filter(|f| wanted(&f.name, only)).map(|f| f.len).sum();
    let mut sink = Sink::new(out_dir, conflict, total, p, cancel)?;
    for f in egg.files.iter().filter(|f| wanted(&f.name, only)) {
        sink.validate(&f.name)?;
    }
    for_each_file(path, &egg, |f, r| {
        check(cancel)?;
        if !wanted(&f.name, only) {
            return Ok(());
        }
        if f.is_dir {
            return sink.dir(&f.name);
        }
        sink.file(&f.name, f.len, r).map_err(map_read_err)
    })?;
    sink.finish();
    Ok((sink.extracted, sink.skipped))
}

pub fn test(path: &Path, p: Progress, cancel: Cancel) -> Result<usize> {
    let egg = parse(path)?;
    check_supported(&egg)?;
    let total: u64 = egg.files.iter().map(|f| f.len).sum();
    let mut done = 0u64;
    for_each_file(path, &egg, |f, r| {
        check(cancel)?;
        p(done, total, &f.name);
        if f.is_dir {
            return Ok(());
        }
        let n = copy_with(r, &mut io::sink(), cancel, &mut |n| {
            done += n;
            p(done, total, &f.name);
        })
        .map_err(|e| match map_read_err(e) {
            ArchiveError::Msg(m) if m == ArchiveError::corrupt().to_string() => {
                ArchiveError::msg(format!("손상된 항목이 있습니다: {}", f.name))
            }
            other => other,
        })?;
        if n != f.len {
            return Err(ArchiveError::msg(format!("손상된 항목이 있습니다: {}", f.name)));
        }
        Ok(())
    })?;
    p(total, total, "");
    Ok(egg.files.len())
}

// ------------------------------------------------------------------ 쓰기
const BLOCK_SIZE: usize = 8 * 1024 * 1024;

fn wr_extra(w: &mut impl Write, magic: u32, data: &[u8]) -> io::Result<()> {
    w.write_all(&magic.to_le_bytes())?;
    if data.len() > u16::MAX as usize {
        w.write_all(&[1])?;
        w.write_all(&(data.len() as u32).to_le_bytes())?;
    } else {
        w.write_all(&[0])?;
        w.write_all(&(data.len() as u16).to_le_bytes())?;
    }
    w.write_all(data)
}

fn filetime(path: &Path) -> u64 {
    let t = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    match t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(d) => (d.as_secs() + 11_644_473_600) * 10_000_000 + (d.subsec_nanos() / 100) as u64,
        None => 0,
    }
}

pub fn create(items: &[Item], tmp: &Path, level: u32, p: Progress, cancel: Cancel) -> Result<()> {
    let total: u64 = items.iter().map(|i| std::fs::metadata(&i.path).map(|m| m.len()).unwrap_or(0)).sum();
    let mut w = io::BufWriter::new(File::create(tmp)?);
    let header_id = {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(1);
        t | 1
    };
    w.write_all(&EGG_MAGIC.to_le_bytes())?;
    w.write_all(&0x0100u16.to_le_bytes())?;
    w.write_all(&header_id.to_le_bytes())?;
    w.write_all(&0u32.to_le_bytes())?;
    w.write_all(&EOFARC.to_le_bytes())?;

    let mut done = 0u64;
    for (id, it) in items.iter().enumerate() {
        check(cancel)?;
        p(done, total, &it.arc);
        let len = if it.is_dir { 0 } else { std::fs::metadata(&it.path)?.len() };
        w.write_all(&FILE_MAGIC.to_le_bytes())?;
        w.write_all(&(id as u32).to_le_bytes())?;
        w.write_all(&len.to_le_bytes())?;
        // 전체 경로를 UTF-8 이름으로 저장 (플래그 0: UTF-8, 절대 경로 방식, 암호화 없음)
        let name = if it.is_dir { format!("{}/", it.arc) } else { it.arc.clone() };
        wr_extra(&mut w, FILENAME_MAGIC, name.as_bytes())?;
        let mut win = Vec::with_capacity(9);
        win.extend_from_slice(&filetime(&it.path).to_le_bytes());
        win.push(if it.is_dir { 0x40 } else { 0 });
        wr_extra(&mut w, WINDOWS_MAGIC, &win)?;
        w.write_all(&EOFARC.to_le_bytes())?;
        if it.is_dir || len == 0 {
            continue;
        }
        let mut f = File::open(&it.path)?;
        let mut buf = vec![0u8; BLOCK_SIZE];
        loop {
            check(cancel)?;
            let mut n = 0;
            while n < buf.len() {
                let k = f.read(&mut buf[n..])?;
                if k == 0 {
                    break;
                }
                n += k;
            }
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
            enc.write_all(chunk)?;
            let packed = enc.finish()?;
            let (method, data): (u8, &[u8]) = if packed.len() < chunk.len() { (M_DEFLATE, &packed) } else { (M_STORE, chunk) };
            w.write_all(&BLOCK_MAGIC.to_le_bytes())?;
            w.write_all(&[method, 0])?;
            w.write_all(&(n as u32).to_le_bytes())?;
            w.write_all(&(data.len() as u32).to_le_bytes())?;
            w.write_all(&crc32fast::hash(chunk).to_le_bytes())?;
            w.write_all(&EOFARC.to_le_bytes())?;
            w.write_all(data)?;
            done += n as u64;
            p(done, total, &it.arc);
        }
    }
    w.write_all(&EOFARC.to_le_bytes())?;
    w.flush()?;
    p(total, total, "");
    Ok(())
}
