//! yt-dlp 실행 파일을 자식 프로세스로 실행하는 계층.
use crate::util::*;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// 외부 도구 위치.
#[derive(Clone, Debug)]
pub struct Env {
    pub ytdlp: PathBuf,
    pub ffmpeg_dir: Option<PathBuf>,
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn find_ytdlp() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent().map(|d| d.join("yt-dlp.exe")).filter(|p| p.is_file()) {
            return Some(p);
        }
    }
    which("yt-dlp.exe").or_else(|| which("yt-dlp"))
}

/// 기본 설치 경로 → PATH 의 ffmpeg 순으로 찾는다.
pub fn find_ffmpeg_dir() -> Option<PathBuf> {
    let d = PathBuf::from(DEFAULT_FFMPEG_DIR);
    if d.join("ffmpeg.exe").is_file() {
        return Some(d);
    }
    which("ffmpeg.exe").and_then(|p| p.parent().map(Path::to_path_buf))
}

impl Env {
    pub fn detect() -> Option<Env> {
        Some(Env { ytdlp: find_ytdlp()?, ffmpeg_dir: find_ffmpeg_dir() })
    }
}

fn base_command(program: &Path) -> Command {
    let mut c = Command::new(program);
    // 파이프 출력이 한글 파일명에서 깨지지 않도록 UTF-8 강제
    c.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

fn kill_tree(pid: u32) {
    // pip 로 설치된 yt-dlp.exe 는 python 자식을 띄우므로 트리 전체를 종료한다.
    let mut c = base_command(Path::new("taskkill"));
    let _ = c.args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub fn ytdlp_version(env: &Env) -> Option<String> {
    let out = base_command(&env.ytdlp).arg("--version").output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Clone, Debug, Default)]
pub struct VideoInfo {
    pub title: String,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
}

pub fn parse_info(json: &str) -> Result<VideoInfo, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("정보 파싱 실패: {e}"))?;
    Ok(VideoInfo {
        title: v["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("제목 없음").to_string(),
        duration: v["duration"].as_f64(),
        thumbnail: v["thumbnail"].as_str().map(str::to_string),
    })
}

/// 제목/재생시간/썸네일 조회. 쿠키 재시도 규칙은 Python 판과 같다(기본 → Chrome → Edge).
pub fn fetch_info(env: &Env, url: &str, auto_cookie: bool) -> Result<VideoInfo, String> {
    let mut tries: Vec<Option<&str>> = vec![None];
    if auto_cookie {
        tries.extend([Some("chrome"), Some("edge")]);
    }
    let mut last = String::new();
    for browser in tries {
        let mut c = base_command(&env.ytdlp);
        c.args(["--dump-single-json", "--no-playlist", "--skip-download", "--no-warnings"]);
        c.args(["--user-agent", DEFAULT_USER_AGENT]);
        if let Some(b) = browser {
            c.args(["--cookies-from-browser", b]);
        }
        c.arg(url).stdin(Stdio::null());
        match c.output() {
            Ok(out) if out.status.success() => {
                return parse_info(&String::from_utf8_lossy(&out.stdout));
            }
            Ok(out) => last = String::from_utf8_lossy(&out.stderr).into_owned(),
            Err(e) => return Err(format!("yt-dlp 실행 실패: {e}")),
        }
        if !should_retry(&last) {
            break;
        }
    }
    Err(friendly_error(&last))
}

#[derive(Clone, Debug)]
pub struct Job {
    pub url: String,
    pub mode: Mode,
    /// MP3 이면 kbps("320"), 동영상이면 최대 높이("2160").
    pub quality: String,
    pub out_dir: PathBuf,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
}

/// 진행 이벤트
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Status(String),
    Progress { pct: f64, speed: Option<f64>, eta: Option<u64> },
    /// 다운로드 끝, 변환/병합 중
    Converting,
    File(String),
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done(Option<PathBuf>),
    /// 사용자가 중단 (.part 유지, 다시 시작하면 이어받기)
    Cancelled,
    Failed(String),
}

pub fn build_args(env: &Env, job: &Job, st: &Strategy) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    push(&["--quiet", "--progress", "--newline", "--no-warnings", "--no-playlist", "--windows-filenames"]);
    push(&["--progress-template", "download:[PROG]%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s"]);
    push(&["--progress-template", "postprocess:[PP]%(progress.status)s"]);
    push(&["--print", "after_move:[FILE]%(filepath)s"]);
    push(&["--continue", "--no-overwrites", "--retries", "10", "--fragment-retries", "10"]);
    push(&["--extractor-retries", "5", "--socket-timeout", "30", "--http-chunk-size", "10M"]);
    push(&["--user-agent", DEFAULT_USER_AGENT]);
    if let Some(dir) = &env.ffmpeg_dir {
        push(&["--ffmpeg-location", &dir.to_string_lossy()]);
    }
    let tmpl = job.out_dir.join("%(title)s.%(ext)s");
    push(&["-o", &tmpl.to_string_lossy()]);
    if job.embed_metadata {
        push(&["--embed-metadata"]);
    }
    match job.mode {
        Mode::Video => {
            let h: u32 = job.quality.parse().unwrap_or(2160);
            push(&["-f", &format!("bestvideo[height<={h}]+bestaudio/best[height<={h}]")]);
            push(&["--merge-output-format", "mp4"]);
        }
        Mode::Mp3 => {
            push(&["-f", "bestaudio/best", "-x", "--audio-format", "mp3"]);
            push(&["--audio-quality", &format!("{}K", job.quality)]);
            push(&["--postprocessor-args", "ExtractAudio:-id3v2_version 3"]);
            if job.embed_thumbnail {
                push(&["--embed-thumbnail", "--convert-thumbnails", "jpg"]);
            }
        }
    }
    if let Some(b) = st.browser {
        push(&["--cookies-from-browser", b]);
    }
    if let Some(pc) = st.player_client {
        push(&["--extractor-args", &format!("youtube:player_client={pc}")]);
    }
    push(&[&job.url]);
    a
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok()
}

/// yt-dlp 가 출력한 한 줄을 이벤트로 해석한다.
pub fn parse_line(line: &str) -> Option<Event> {
    let line = line.trim_end();
    if let Some(rest) = line.strip_prefix("[PROG]") {
        let f: Vec<&str> = rest.split('|').collect();
        if f.len() < 6 {
            return None;
        }
        return match f[0] {
            "downloading" => {
                let done = num(f[1]).unwrap_or(0.0);
                let total = num(f[2]).or_else(|| num(f[3]));
                let pct = total.filter(|t| *t > 0.0).map_or(0.0, |t| (done * 100.0 / t).clamp(0.0, 100.0));
                Some(Event::Progress { pct, speed: num(f[4]), eta: num(f[5]).map(|e| e as u64) })
            }
            "finished" => Some(Event::Converting),
            _ => None,
        };
    }
    if line.starts_with("[PP]") {
        return Some(Event::Converting);
    }
    line.strip_prefix("[FILE]").map(|p| Event::File(p.to_string()))
}

enum Line {
    Out(String),
    Err(String),
}

/// yt-dlp 한 번 실행. `cancel` 이 켜지면 프로세스 트리를 종료하고 `Cancelled`.
pub fn run_once(env: &Env, job: &Job, st: &Strategy, cancel: &AtomicBool, on_event: &mut dyn FnMut(Event)) -> (Outcome, String) {
    let _ = std::fs::create_dir_all(&job.out_dir);
    let mut cmd = base_command(&env.ytdlp);
    cmd.args(build_args(env, job, st)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (Outcome::Failed(format!("yt-dlp 실행 실패: {e}")), String::new()),
    };
    let (tx, rx) = mpsc::channel::<Line>();
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let t1 = tx.clone();
    std::thread::spawn(move || {
        for l in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let _ = t1.send(Line::Out(String::from_utf8_lossy(&l).into_owned()));
        }
    });
    std::thread::spawn(move || {
        for l in BufReader::new(err).split(b'\n').map_while(Result::ok) {
            let _ = tx.send(Line::Err(String::from_utf8_lossy(&l).into_owned()));
        }
    });

    let mut log: Vec<String> = Vec::new();
    let mut file: Option<PathBuf> = None;
    // 변환/병합(후처리) 중에 프로세스를 죽이면 잘린 mp3/mp4 가 최종 이름으로 남고, 재개 시
    // `--no-overwrites` 가 그것을 완성본으로 착각한다. 후처리가 시작되면 끝날 때까지 기다린다.
    let mut postprocessing = false;
    loop {
        if cancel.load(Ordering::SeqCst) && !postprocessing {
            kill_tree(child.id());
            let _ = child.wait();
            return (Outcome::Cancelled, String::new());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Line::Out(l)) => match {
                postprocessing |= l.starts_with("[PP]");
                parse_line(&l)
            } {
                Some(Event::File(p)) => file = Some(PathBuf::from(p.trim())),
                Some(ev) => on_event(ev),
                None => {
                    if !l.trim().is_empty() {
                        log.push(l);
                    }
                }
            },
            Ok(Line::Err(l)) => {
                if !l.trim().is_empty() {
                    log.push(l);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait();
    let start = log.len().saturating_sub(30);
    let text = log[start..].join("\n");
    match status {
        Ok(s) if s.success() => (Outcome::Done(file), text),
        _ => (Outcome::Failed(text.clone()), text),
    }
}

/// 전략을 순서대로 바꿔가며 다운로드 (Python `_download_with_strategies`).
pub fn download_with_strategies(env: &Env, job: &Job, auto_cookie: bool, cancel: &AtomicBool, on_event: &mut dyn FnMut(Event)) -> Outcome {
    let mut last = String::new();
    for (i, st) in download_strategies(auto_cookie).iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return Outcome::Cancelled;
        }
        if i > 0 && !should_retry(&last) {
            break;
        }
        on_event(Event::Status(format!("{} 시도 중...", st.name)));
        match run_once(env, job, st, cancel, on_event) {
            (Outcome::Done(p), _) => return Outcome::Done(p),
            (Outcome::Cancelled, _) => return Outcome::Cancelled,
            (Outcome::Failed(_), log) => last = log,
        }
    }
    Outcome::Failed(friendly_error(&last))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(mode: Mode, q: &str) -> Job {
        Job { url: "https://youtu.be/x".into(), mode, quality: q.into(), out_dir: PathBuf::from("out"), embed_thumbnail: true, embed_metadata: true }
    }
    fn env() -> Env {
        Env { ytdlp: "yt-dlp".into(), ffmpeg_dir: Some(PathBuf::from("ff")) }
    }
    const BASE: Strategy = Strategy { name: "t", browser: None, player_client: None };

    #[test]
    fn mp3_args() {
        let a = build_args(&env(), &job(Mode::Mp3, "256"), &BASE).join(" ");
        assert!(a.contains("-x --audio-format mp3"));
        assert!(a.contains("--audio-quality 256K"));
        assert!(a.contains("--embed-thumbnail"));
        assert!(a.ends_with("https://youtu.be/x"));
    }

    #[test]
    fn video_args_with_client_and_cookie() {
        let st = Strategy { name: "c", browser: Some("chrome"), player_client: Some("tv,web_safari") };
        let a = build_args(&env(), &job(Mode::Video, "1080"), &st).join(" ");
        assert!(a.contains("bestvideo[height<=1080]+bestaudio/best[height<=1080]"));
        assert!(a.contains("--merge-output-format mp4"));
        assert!(a.contains("--cookies-from-browser chrome"));
        assert!(a.contains("youtube:player_client=tv,web_safari"));
        assert!(!a.contains("--embed-thumbnail"));
    }

    #[test]
    fn progress_lines() {
        assert_eq!(
            parse_line("[PROG]downloading|500|1000|NA|2048.5|12"),
            Some(Event::Progress { pct: 50.0, speed: Some(2048.5), eta: Some(12) })
        );
        // total 없으면 estimate 사용
        assert_eq!(
            parse_line("[PROG]downloading|250|NA|1000|NA|NA"),
            Some(Event::Progress { pct: 25.0, speed: None, eta: None })
        );
        assert_eq!(parse_line("[PROG]finished|1|1|NA|NA|NA"), Some(Event::Converting));
        assert_eq!(parse_line("[FILE]C:\\a\\b.mp3"), Some(Event::File("C:\\a\\b.mp3".into())));
        assert_eq!(parse_line("random"), None);
    }

    #[test]
    fn info_json() {
        let i = parse_info(r#"{"title":"곡","duration":213,"thumbnail":"http://x/t.jpg"}"#).unwrap();
        assert_eq!(i.title, "곡");
        assert_eq!(i.duration, Some(213.0));
        assert!(parse_info("not json").is_err());
    }
}