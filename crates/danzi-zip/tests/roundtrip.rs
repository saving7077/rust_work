use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use danzi_zip::core::*;
use danzi_zip::{create_archive, extract_archive, list_entries, test_archive};

fn tmpdir(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("danzi_test_{tag}_{}_{n}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut s = seed;
    (0..len)
        .map(|i| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            if i % 7 < 3 { (s >> 24) as u8 } else { b'a' + (i % 13) as u8 }
        })
        .collect()
}

/// src/ 아래에 한글 이름, 하위 폴더, 빈 폴더, 큰 파일을 만든다. 압축 대상은 `root` 폴더.
fn make_tree(base: &Path, big: usize) -> PathBuf {
    let root = base.join("테스트 폴더");
    fs::create_dir_all(root.join("sub/deeper")).unwrap();
    fs::create_dir_all(root.join("빈폴더")).unwrap();
    fs::write(root.join("a.txt"), "hello 안녕하세요\n").unwrap();
    fs::write(root.join("sub/b.bin"), noise(300_000, 1)).unwrap();
    fs::write(root.join("sub/deeper/한글 파일.txt"), "깊은 곳").unwrap();
    fs::write(root.join("empty.txt"), "").unwrap();
    if big > 0 {
        fs::write(root.join("big.dat"), noise(big, 7)).unwrap();
    }
    root
}

fn same_tree(a: &Path, b: &Path) {
    let mut names = |d: &Path| -> Vec<(String, Vec<u8>, bool)> {
        let mut v = vec![];
        fn walk(root: &Path, d: &Path, v: &mut Vec<(String, Vec<u8>, bool)>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if p.is_dir() {
                    v.push((rel, vec![], true));
                    walk(root, &p, v);
                } else {
                    v.push((rel, fs::read(&p).unwrap(), false));
                }
            }
        }
        walk(d, d, &mut v);
        v.sort_by(|x, y| x.0.cmp(&y.0));
        v
    };
    let (x, y) = (names(a), names(b));
    assert_eq!(x.len(), y.len(), "항목 수 불일치");
    for (p, q) in x.iter().zip(y.iter()) {
        assert_eq!(p.0, q.0);
        assert_eq!(p.2, q.2, "{}", p.0);
        assert!(p.1 == q.1, "내용 불일치: {}", p.0);
    }
}

fn roundtrip(fmt: Format, password: Option<&str>, big: usize) {
    let base = tmpdir(fmt.name());
    let root = make_tree(&base, big);
    let cancel = AtomicBool::new(false);
    let dest = base.join(format!("out{}", fmt.ext()));
    let made = create_archive(&[root.clone()], &dest, fmt, Level::Fast, password, Conflict::Rename, &no_progress, &cancel)
        .unwrap_or_else(|e| panic!("{}: 압축 실패: {e}", fmt.name()))
        .unwrap();
    assert_eq!(made, dest);
    assert_eq!(detect_format(&made).unwrap(), fmt);

    // 목록
    let entries = list_entries(&made, password).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.iter().any(|n| n.ends_with("한글 파일.txt")), "{names:?}");
    assert!(entries.iter().any(|e| e.is_dir && e.name.ends_with("빈폴더")), "{names:?}");

    // 테스트
    test_archive(&made, password, &no_progress, &cancel).unwrap();

    // 해제
    let out = base.join("extracted");
    let (n, skipped) =
        extract_archive(&made, &out, password, Conflict::Rename, &no_progress, &cancel, None).unwrap();
    assert!(n >= 4 && skipped == 0, "n={n} skipped={skipped}");
    same_tree(&root, &out.join("테스트 폴더"));

    // 충돌 정책: skip / rename / overwrite
    let (n2, s2) = extract_archive(&made, &out, password, Conflict::Skip, &no_progress, &cancel, None).unwrap();
    assert_eq!(n2, 0);
    assert!(s2 >= 4);
    let (n3, _) = extract_archive(&made, &out, password, Conflict::Rename, &no_progress, &cancel, None).unwrap();
    assert!(n3 >= 4);
    assert!(out.join("테스트 폴더/a (1).txt").exists());

    // 일부만 풀기
    let out2 = base.join("partial");
    let only = vec!["테스트 폴더/sub/deeper".to_string()];
    let (n4, _) =
        extract_archive(&made, &out2, password, Conflict::Overwrite, &no_progress, &cancel, Some(&only)).unwrap();
    assert_eq!(n4, 1);
    assert!(out2.join("테스트 폴더/sub/deeper/한글 파일.txt").exists());
    assert!(!out2.join("테스트 폴더/a.txt").exists());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn zip_roundtrip() {
    roundtrip(Format::Zip, None, 0);
}

#[test]
fn zip_password() {
    roundtrip(Format::Zip, Some("비밀pw1"), 0);
}

#[test]
fn zip_password_errors() {
    let base = tmpdir("zippw");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(false);
    let dest = base.join("p.zip");
    create_archive(&[root], &dest, Format::Zip, Level::Fast, Some("good"), Conflict::Rename, &no_progress, &cancel)
        .unwrap();
    let out = base.join("o");
    let e = extract_archive(&dest, &out, None, Conflict::Rename, &no_progress, &cancel, None).unwrap_err();
    assert!(matches!(e, ArchiveError::PasswordRequired(_)), "{e:?}");
    let e = extract_archive(&dest, &out, Some("bad"), Conflict::Rename, &no_progress, &cancel, None).unwrap_err();
    assert!(matches!(e, ArchiveError::WrongPassword(_)), "{e:?}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sevenz_roundtrip() {
    roundtrip(Format::SevenZ, None, 0);
}

#[test]
fn sevenz_password() {
    roundtrip(Format::SevenZ, Some("비밀pw1"), 0);
}

#[test]
fn sevenz_password_errors() {
    let base = tmpdir("7zpw");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(false);
    let dest = base.join("p.7z");
    create_archive(&[root], &dest, Format::SevenZ, Level::Fast, Some("good"), Conflict::Rename, &no_progress, &cancel)
        .unwrap();
    let out = base.join("o");
    let e = extract_archive(&dest, &out, None, Conflict::Rename, &no_progress, &cancel, None).unwrap_err();
    assert!(e.is_password(), "{e:?}");
    let e = extract_archive(&dest, &out, Some("bad"), Conflict::Rename, &no_progress, &cancel, None).unwrap_err();
    assert!(matches!(e, ArchiveError::WrongPassword(_)), "{e:?}");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn tar_family_roundtrip() {
    for f in [Format::Tar, Format::TarGz, Format::TarBz2, Format::TarXz] {
        roundtrip(f, None, 0);
    }
}

#[test]
fn egg_roundtrip_multi_block() {
    // 9MB 파일 -> 블록 2개
    roundtrip(Format::Egg, None, 9 * 1024 * 1024);
}

#[test]
fn password_rejected_for_tar_and_egg() {
    let base = tmpdir("pwrej");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(false);
    for f in [Format::Tar, Format::TarGz, Format::Egg] {
        let e = create_archive(&[root.clone()], &base.join(format!("x{}", f.ext())), f, Level::Fast, Some("pw"), Conflict::Rename, &no_progress, &cancel)
            .unwrap_err();
        assert!(e.to_string().contains("암호"), "{e}");
    }
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn zip_slip_rejected() {
    // 이름에 ../ 가 들어간 ZIP을 직접 만들어 해제가 거부되는지 확인
    use std::io::Write;
    let base = tmpdir("slip");
    let path = base.join("evil.zip");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        z.start_file("../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }
    let cancel = AtomicBool::new(false);
    let out = base.join("out");
    let e = extract_archive(&path, &out, None, Conflict::Overwrite, &no_progress, &cancel, None).unwrap_err();
    assert!(e.to_string().contains("안전하지 않은"), "{e}");
    assert!(!base.join("evil.txt").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn conflict_on_create() {
    let base = tmpdir("cc");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(false);
    let dest = base.join("a.zip");
    let mk = |c| create_archive(&[root.clone()], &dest, Format::Zip, Level::Fast, None, c, &no_progress, &cancel).unwrap();
    assert_eq!(mk(Conflict::Rename).unwrap(), dest);
    assert_eq!(mk(Conflict::Rename).unwrap(), base.join("a (1).zip"));
    assert!(mk(Conflict::Skip).is_none());
    assert_eq!(mk(Conflict::Overwrite).unwrap(), dest);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cancel_removes_partial_file() {
    let base = tmpdir("cancel");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(true);
    let dest = base.join("c.zip");
    let e = create_archive(&[root], &dest, Format::Zip, Level::Fast, None, Conflict::Rename, &no_progress, &cancel)
        .unwrap_err();
    assert!(matches!(e, ArchiveError::Cancelled));
    assert!(!dest.exists() && !base.join("c.zip.part").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn rar_create_without_rar_exe_is_clear_error() {
    if danzi_zip::rar::find_rar().is_some() {
        return; // rar.exe가 있으면 이 시험은 의미가 없다
    }
    let base = tmpdir("rarerr");
    let root = make_tree(&base, 0);
    let cancel = AtomicBool::new(false);
    let e = create_archive(&[root], &base.join("a.rar"), Format::Rar, Level::Fast, None, Conflict::Rename, &no_progress, &cancel)
        .unwrap_err();
    assert!(e.to_string().contains("rar.exe"), "{e}");
    assert!(!base.join("a.rar").exists() && !base.join("a.rar.part").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn name_helpers() {
    assert_eq!(archive_stem(Path::new("C:/x/y.tar.gz")), PathBuf::from("C:/x/y"));
    assert_eq!(archive_stem(Path::new("C:/x/y.egg")), PathBuf::from("C:/x/y"));
    assert_eq!(archive_stem(Path::new("C:/x/y.rar")), PathBuf::from("C:/x/y"));
    assert!(safe_target(Path::new("C:/o"), "../a").is_err());
    assert!(safe_target(Path::new("C:/o"), "C:/a").is_err());
    assert!(safe_target(Path::new("C:/o"), "a\\b/c").is_ok());
}

// ---- RAR: 직접 만든 최소 RAR5(저장) 파일로 unrar 연동(목록/테스트/해제)을 확인한다.
fn vint(mut v: u64) -> Vec<u8> {
    let mut out = vec![];
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

fn rar5_block(body: Vec<u8>) -> Vec<u8> {
    // [CRC32][크기 vint][본문]; CRC는 크기 필드부터 본문 끝까지
    let mut covered = vint(body.len() as u64);
    covered.extend(&body);
    let mut out = crc32fast::hash(&covered).to_le_bytes().to_vec();
    out.extend(covered);
    out
}

fn make_rar5(name: &str, data: &[u8]) -> Vec<u8> {
    let mut v = b"Rar!\x1a\x07\x01\x00".to_vec();
    v.extend(rar5_block(vec![1, 0, 0])); // 메인 헤더: 종류 1, 플래그 0, 아카이브 플래그 0
    let mut b = vec![];
    b.extend(vint(2)); // 파일 헤더
    b.extend(vint(0x02)); // 헤더 플래그: 데이터 영역 있음
    b.extend(vint(data.len() as u64)); // 데이터 크기
    b.extend(vint(0x04)); // 파일 플래그: CRC32 있음
    b.extend(vint(data.len() as u64)); // 원본 크기
    b.extend(vint(0x20)); // 속성
    b.extend(crc32fast::hash(data).to_le_bytes());
    b.extend(vint(0)); // 압축 정보: 저장
    b.extend(vint(0)); // 호스트 OS
    b.extend(vint(name.len() as u64));
    b.extend(name.as_bytes());
    v.extend(rar5_block(b));
    v.extend(data);
    v.extend(rar5_block(vec![5, 0, 0])); // 끝 헤더
    v
}

#[test]
fn rar_extract_handcrafted() {
    let base = tmpdir("rar");
    let path = base.join("t.rar");
    let data = "RAR 안의 내용\n".repeat(50).into_bytes();
    fs::write(&path, make_rar5("폴더/hello.txt", &data)).unwrap();
    assert_eq!(detect_format(&path).unwrap(), Format::Rar);
    let entries = list_entries(&path, None).unwrap();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].name, "폴더/hello.txt");
    assert_eq!(entries[0].size, data.len() as u64);
    let cancel = AtomicBool::new(false);
    assert_eq!(test_archive(&path, None, &no_progress, &cancel).unwrap(), 1);
    let out = base.join("o");
    let (n, s) = extract_archive(&path, &out, None, Conflict::Rename, &no_progress, &cancel, None).unwrap();
    assert_eq!((n, s), (1, 0));
    assert_eq!(fs::read(out.join("폴더/hello.txt")).unwrap(), data);
    // 손상(데이터 한 바이트 변경) 감지
    let mut bad = fs::read(&path).unwrap();
    let pos = bad.len() - 20;
    bad[pos] ^= 0xff;
    let badp = base.join("bad.rar");
    fs::write(&badp, bad).unwrap();
    assert!(test_archive(&badp, None, &no_progress, &cancel).is_err());
    let _ = fs::remove_dir_all(&base);
}