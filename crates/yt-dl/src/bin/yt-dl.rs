//! 헤드리스 CLI: yt-dl <URL> [--video [높이] | --mp3 [kbps]] [-o 폴더] [--no-cookie]
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use yt_dl::util::*;
use yt_dl::ytdlp::*;

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let (mut url, mut mode, mut quality) = (None, Mode::Mp3, "320".to_string());
    let mut out = dirs_music();
    let mut cookie = true;
    let mut no_thumb = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--video" => {
                mode = Mode::Video;
                quality = "2160".into();
                if let Some(q) = args.next_if(|n| n.chars().all(|c| c.is_ascii_digit())) {
                    quality = q;
                }
            }
            "--mp3" => {
                mode = Mode::Mp3;
                if let Some(q) = args.next_if(|n| n.chars().all(|c| c.is_ascii_digit())) {
                    quality = q;
                }
            }
            "-o" => out = PathBuf::from(args.next().unwrap_or_default()),
            "--no-cookie" => cookie = false,
            "--no-thumbnail" => no_thumb = true,
            _ => url = Some(a),
        }
    }
    let Some(url) = url else {
        eprintln!("사용법: yt-dl <URL> [--video [높이] | --mp3 [kbps]] [-o 폴더] [--no-cookie] [--no-thumbnail]");
        std::process::exit(2);
    };
    if !valid_youtube_url(&url) {
        eprintln!("YouTube URL 이 아닙니다.");
        std::process::exit(2);
    }
    let Some(env) = Env::detect() else {
        eprintln!("yt-dlp 를 찾을 수 없습니다 (pip install -U yt-dlp).");
        std::process::exit(1);
    };
    println!("yt-dlp {}  ffmpeg: {:?}", ytdlp_version(&env).unwrap_or_default(), env.ffmpeg_dir);
    match fetch_info(&env, &url, cookie) {
        Ok(i) => println!("제목: {}  ({})", i.title, format_duration(i.duration)),
        Err(e) => {
            eprintln!("정보 조회 실패: {e}");
            std::process::exit(1);
        }
    }
    let job = Job { url, mode, quality, out_dir: out, embed_thumbnail: !no_thumb, embed_metadata: true };
    let cancel = AtomicBool::new(false);
    let mut last_pct = -10.0;
    let res = download_with_strategies(&env, &job, cookie, &cancel, &mut |ev| match ev {
        Event::Status(s) => println!("{s}"),
        Event::Progress { pct, speed, .. } => {
            if pct - last_pct >= 10.0 || pct >= 100.0 {
                last_pct = pct;
                println!("  {pct:.0}%  {}/s", speed.map_or("--".into(), format_bytes));
                let _ = std::io::stdout().flush();
            }
        }
        Event::Converting => println!("  변환/병합 중..."),
        Event::File(_) => {}
    });
    match res {
        Outcome::Done(p) => println!("완료: {}", p.map_or("(경로 알 수 없음)".into(), |p| p.display().to_string())),
        Outcome::Cancelled => println!("중단됨"),
        Outcome::Failed(m) => {
            eprintln!("실패: {m}");
            std::process::exit(1);
        }
    }
}

fn dirs_music() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    home.join("Music").join("YouTube MP3")
}