#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Danzi ZIP GUI — 반디집 스타일 (홈 화면 / 압축 내용 보기 / 새 압축·압축 풀기 대화상자 / 진행 창).
//!
//! 작업은 모두 별도 스레드에서 실행하고, 스레드는 UI를 직접 만지지 않고 mpsc 채널로 이벤트만 보낸다.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use danzi_zip::core::{
    ArchiveError, Conflict, Format, Level, absolute, archive_stem, detect_format, fmt_size, folder_size,
    friendly_error,
};
use danzi_zip::jobs::{self, JobResult, Options};
use danzi_zip::{ipc, list_entries, rar, shell};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Sense, Stroke, StrokeKind, pos2,
    vec2,
};

const TITLE: &str = "Danzi ZIP";
const BLUE: Color32 = Color32::from_rgb(0x1a, 0x78, 0xd0);
const BLUE_HOVER: Color32 = Color32::from_rgb(0x3a, 0x90, 0xe0);
const NAVY: Color32 = Color32::from_rgb(0x14, 0x30, 0x5a);
const GREEN: Color32 = Color32::from_rgb(0x06, 0xb0, 0x25);
const FOLDER: Color32 = Color32::from_rgb(0xe0, 0xa8, 0x2e);
const SEL_BG: Color32 = Color32::from_rgb(0xcc, 0xe4, 0xfb);
const ARCHIVE_EXTS: [&str; 13] =
    ["zip", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "rar", "egg", "alz", "part"];
const SHELL_ACTIONS: [&str; 7] = ["zip", "7z", "targz", "here", "folder", "smart", "test"];

// ------------------------------------------------------------------ 작업 스레드 <-> UI
enum Ev {
    File(u64, u64, String),
    All(u64, u64),
    AskPw(String, bool),
    Finish(Vec<JobResult>),
}

/// 작업 스레드가 쓰는 통신 도구.
struct JobIo {
    tx: Sender<Ev>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    pw_rx: Mutex<Receiver<Option<String>>>,
    ctx: egui::Context,
    t0: Instant,
    last_ms: AtomicU64,
}

impl JobIo {
    fn file(&self, d: u64, t: u64, name: &str) {
        while self.pause.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100)); // 일시 정지: 다음 진행 보고 전에 대기
        }
        let now = self.t0.elapsed().as_millis() as u64;
        if d >= t || now.saturating_sub(self.last_ms.load(Ordering::Relaxed)) >= 50 {
            self.last_ms.store(now, Ordering::Relaxed);
            let _ = self.tx.send(Ev::File(d, t, name.to_string()));
            self.ctx.request_repaint();
        }
    }
    fn all(&self, d: u64, t: u64, _name: &str) {
        let _ = self.tx.send(Ev::All(d, t));
        self.ctx.request_repaint();
    }
    fn ask(&self, name: &str, wrong: bool) -> Option<String> {
        let _ = self.tx.send(Ev::AskPw(name.to_string(), wrong));
        self.ctx.request_repaint();
        self.pw_rx.lock().ok()?.recv().ok().flatten()
    }
}

#[derive(Clone)]
enum After {
    None,
    Test,
    Exit,
    /// 탐색기 압축 파일 테스트: 결과를 알림으로 보여 준 뒤 종료
    TestExit,
}

struct Job {
    title: String,
    rx: Receiver<Ev>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    pw_tx: Sender<Option<String>>,
    all: (u64, u64),
    file: (u64, u64),
    name: String,
    t0: Instant,
    open_folder: bool,
    after: After,
}

// ------------------------------------------------------------------ 대화상자 상태
struct NewDlg {
    sources: Vec<PathBuf>,
    sizes: HashMap<PathBuf, u64>,
    size_tx: Sender<(PathBuf, u64)>,
    size_rx: Receiver<(PathBuf, u64)>,
    selected: BTreeSet<PathBuf>,
    name: String,
    name_edited: bool,
    fmt: Format,
    level: Level,
    pw1: String,
    pw2: String,
    show_pw: bool,
    test: bool,
    delete_after: bool,
    separate: bool,
    conflict: Conflict,
    more: bool,
    err: Option<String>,
}

struct ExtDlg {
    archive: PathBuf,
    selected: Option<Vec<String>>,
    where_: u8, // 0=이름 폴더, 1=현재 폴더, 2=지정
    path: String,
    conflict: Conflict,
    pw: String,
    only: bool,
    err: Option<String>,
}

enum PwTarget {
    Job,
    Open(PathBuf),
}

struct PwPrompt {
    name: String,
    wrong: bool,
    input: String,
    show: bool,
    target: PwTarget,
}

enum Modal {
    None,
    New(Box<NewDlg>),
    Extract(Box<ExtDlg>),
    Notice(String, String),
}

// ------------------------------------------------------------------ 압축 내용 보기
struct Browse {
    path: PathBuf,
    dirs: BTreeSet<String>,
    files: BTreeMap<String, (Option<u64>, u64)>,
    cur: String,
    sel: BTreeSet<String>, // "d:경로" / "f:경로"
    anchor: usize,
    archive_size: u64,
    pw: Option<String>,
}

fn parent_of(p: &str) -> &str {
    p.rsplit_once('/').map(|x| x.0).unwrap_or("")
}

fn base_of(p: &str) -> &str {
    p.rsplit_once('/').map(|x| x.1).unwrap_or(p)
}

impl Browse {
    fn new(path: PathBuf, entries: Vec<danzi_zip::Entry>, pw: Option<String>) -> Self {
        let mut dirs = BTreeSet::new();
        let mut files = BTreeMap::new();
        for e in entries {
            let n = e.name.replace('\\', "/");
            let n = n.trim_matches('/');
            if n.is_empty() || n == "." {
                continue;
            }
            let parts: Vec<&str> = n.split('/').collect();
            for k in 1..parts.len() {
                dirs.insert(parts[..k].join("/"));
            }
            if e.is_dir {
                dirs.insert(n.to_string());
            } else {
                files.insert(n.to_string(), (e.compressed, e.size));
            }
        }
        let archive_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Browse { path, dirs, files, cur: String::new(), sel: BTreeSet::new(), anchor: 0, archive_size, pw }
    }

    fn subdirs(&self, d: &str) -> Vec<String> {
        let mut v: Vec<String> = self.dirs.iter().filter(|x| parent_of(x) == d).cloned().collect();
        v.sort_by_key(|s| s.to_lowercase());
        v
    }

    fn children(&self, d: &str) -> (Vec<String>, Vec<String>) {
        let mut files: Vec<String> = self.files.keys().filter(|x| parent_of(x) == d).cloned().collect();
        files.sort_by_key(|s| s.to_lowercase());
        (self.subdirs(d), files)
    }

    fn selected_paths(&self) -> Vec<String> {
        self.sel.iter().map(|s| s[2..].to_string()).collect()
    }
}

enum View {
    Home,
    Browse(Box<Browse>),
}

// ------------------------------------------------------------------ 앱
struct App {
    view: View,
    modal: Modal,
    job: Option<Job>,
    pw: Option<PwPrompt>,
    compact: bool,
    pending: Option<(String, Vec<PathBuf>)>,
    drop_paths: Vec<PathBuf>,
    fonts_ready: bool,
    /// 알림 창을 닫으면 프로그램도 종료 (탐색기 메뉴로 실행한 경우)
    exit_on_close: bool,
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut loaded = Vec::new();
    for (name, path) in [
        ("malgun", r"C:\Windows\Fonts\malgun.ttf"),
        ("malgunbd", r"C:\Windows\Fonts\malgunbd.ttf"),
        ("seguisym", r"C:\Windows\Fonts\seguisym.ttf"),
        ("yugoth", r"C:\Windows\Fonts\YuGothM.ttc"),
    ] {
        if let Ok(b) = std::fs::read(path) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(b)));
            loaded.push(name);
        }
    }
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    for n in loaded.iter().filter(|n| **n != "malgunbd") {
        if *n == "malgun" {
            prop.insert(0, (*n).into())
        } else {
            prop.push((*n).into())
        }
    }
    let mut bold: Vec<String> = Vec::new();
    if loaded.contains(&"malgunbd") {
        bold.push("malgunbd".into());
    }
    bold.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("bold".into()), bold);
    ctx.set_fonts(fonts);
}

fn setup_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.style_mut_of(egui::Theme::Light, |s| {
        let mut v = egui::Visuals::light();
        v.panel_fill = Color32::from_rgb(0xf0, 0xf0, 0xf0);
        v.window_fill = Color32::from_rgb(0xf0, 0xf0, 0xf0);
        v.override_text_color = Some(Color32::BLACK);
        v.selection.bg_fill = SEL_BG;
        v.selection.stroke = Stroke::new(1.0, Color32::BLACK);
        v.widgets.inactive.bg_fill = Color32::from_gray(0xc8);
        s.visuals = v;
        s.spacing.item_spacing = vec2(8.0, 6.0);
        if let Some(f) = s.text_styles.get_mut(&egui::TextStyle::Body) {
            f.size = 13.0;
        }
        if let Some(f) = s.text_styles.get_mut(&egui::TextStyle::Button) {
            f.size = 13.0;
        }
    });
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn fmt_time(sec: u64) -> String {
    format!("{:02}:{:02}:{:02}", sec / 3600, sec % 3600 / 60, sec % 60)
}

fn green_bar(ui: &mut egui::Ui, frac: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(0xe6, 0xe6, 0xe6));
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, 0.0, GREEN);
    ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, Color32::from_rgb(0xbc, 0xbc, 0xbc)), StrokeKind::Inside);
}

fn level_label(l: Level) -> &'static str {
    match l {
        Level::Fast => "1-빠른 압축",
        Level::Normal => "2-일반 압축",
        Level::Max => "3-최대 압축",
    }
}

fn conflict_label(c: Conflict) -> &'static str {
    match c {
        Conflict::Overwrite => "덮어쓰기",
        Conflict::Skip => "건너뛰기",
        Conflict::Rename => "이름 변경",
    }
}

fn format_label(f: Format) -> String {
    match f {
        Format::Rar => "rar (WinRAR 필요)".into(),
        Format::Egg => "egg (실험적)".into(),
        f => f.name().into(),
    }
}

fn strip_ext(name: &str) -> String {
    let low = name.to_lowercase();
    let mut exts: Vec<&str> = Format::ALL.iter().map(|f| f.ext()).collect();
    exts.sort_by_key(|e| std::cmp::Reverse(e.len()));
    for e in exts {
        if low.ends_with(e) {
            return name[..name.len() - e.len()].to_string();
        }
    }
    name.to_string()
}

fn open_in_explorer(p: &Path) {
    let target = if p.is_file() { p.parent().unwrap_or(p).to_path_buf() } else { p.to_path_buf() };
    let _ = std::process::Command::new("explorer").arg(target).spawn();
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>, action: Option<String>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_theme(&cc.egui_ctx);
        let compact = action.as_deref().is_some_and(|a| SHELL_ACTIONS.contains(&a)) && !paths.is_empty();
        let pending = if paths.is_empty() { None } else { Some((action.unwrap_or_default(), paths)) };
        App {
            view: View::Home,
            modal: Modal::None,
            job: None,
            pw: None,
            compact,
            pending,
            drop_paths: vec![],
            fonts_ready: true,
            exit_on_close: false,
        }
    }

    // ---------------------------------------------------------- 작업 시작
    fn start_job(
        &mut self,
        ctx: &egui::Context,
        title: String,
        after: After,
        work: impl FnOnce(&JobIo) -> Vec<JobResult> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let (pw_tx, pw_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let io = JobIo {
            tx: tx.clone(),
            cancel: cancel.clone(),
            pause: pause.clone(),
            pw_rx: Mutex::new(pw_rx),
            ctx: ctx.clone(),
            t0: Instant::now(),
            last_ms: AtomicU64::new(0),
        };
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&io))).unwrap_or_else(|_| {
                vec![JobResult { name: "작업".into(), ok: false, message: "내부 오류가 발생했습니다.".into(), output: None }]
            });
            let _ = tx.send(Ev::Finish(res));
            ctx2.request_repaint();
        });
        self.job = Some(Job {
            title,
            rx,
            cancel,
            pause,
            pw_tx,
            all: (0, 1),
            file: (0, 0),
            name: String::new(),
            t0: Instant::now(),
            open_folder: false,
            after,
        });
    }

    fn start_compress(
        &mut self,
        ctx: &egui::Context,
        sources: Vec<PathBuf>,
        dest: PathBuf,
        opt: Options,
        test: bool,
        delete_after: bool,
    ) {
        let title = format!("압축 중 - {}", dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        self.start_job(ctx, title, After::None, move |io| {
            let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
            let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
            let mut res = if opt.separate {
                let dir = dest.parent().map(Path::to_path_buf).unwrap_or_default();
                jobs::run_compress(&sources, &dir, &opt, &on_file, &on_all, &io.cancel)
            } else {
                jobs::run_compress_to(&sources, &dest, &opt, &on_file, &on_all, &io.cancel)
            };
            if test {
                for r in res.iter_mut() {
                    if let (true, Some(out)) = (r.ok, r.output.clone()) {
                        if io.cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let t = jobs::run_test(&out, opt.password.as_deref(), &on_file, &|_, _, _| {}, &io.cancel, None);
                        if !t[0].ok {
                            r.ok = false;
                            r.message = format!("압축 후 테스트 실패: {}", t[0].message);
                        }
                    }
                }
            }
            if delete_after && !res.is_empty() && !io.cancel.load(Ordering::Relaxed) && res.iter().all(|r| r.ok && r.output.is_some()) {
                let mut errors = vec![];
                for p in &sources {
                    let r = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
                    if let Err(e) = r {
                        errors.push(format!("{}: {e}", p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
                    }
                }
                if !errors.is_empty() {
                    res.push(JobResult { name: "원본 삭제".into(), ok: false, message: errors.join("; "), output: None });
                }
            }
            res
        });
    }

    fn start_extract(&mut self, ctx: &egui::Context, archive: PathBuf, out_dir: PathBuf, opt: Options, only: Option<Vec<String>>) {
        let title = format!("압축 푸는 중 - {}", archive.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        self.start_job(ctx, title, After::None, move |io| {
            let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
            let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
            let ask = |n: &str, w: bool| io.ask(n, w);
            jobs::run_extract(&[archive], &opt, Some(&out_dir), &on_file, &on_all, &io.cancel, Some(&ask), only.as_deref())
        });
    }

    fn start_test(&mut self, ctx: &egui::Context, archive: PathBuf, pw: Option<String>) {
        let title = format!("테스트 중 - {}", archive.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        self.start_job(ctx, title, After::Test, move |io| {
            let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
            let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
            let ask = |n: &str, w: bool| io.ask(n, w);
            jobs::run_test(&archive, pw.as_deref(), &on_file, &on_all, &io.cancel, Some(&ask))
        });
    }

    /// 탐색기 메뉴에서 호출된 동작.
    fn run_shell_action(&mut self, ctx: &egui::Context, action: &str, paths: Vec<PathBuf>) {
        if let Some(fmt) = shell::action_format(action) {
            let opt = Options { fmt, ..Options::default() };
            let out_dir = absolute(&paths[0]).parent().map(Path::to_path_buf).unwrap_or_default();
            self.start_job(ctx, "압축 중".into(), After::Exit, move |io| {
                let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
                let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
                jobs::run_compress(&paths, &out_dir, &opt, &on_file, &on_all, &io.cancel)
            });
        } else if action == "test" {
            self.start_job(ctx, "압축 파일 테스트 중".into(), After::TestExit, move |io| {
                let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
                let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
                let ask = |n: &str, w: bool| io.ask(n, w);
                let mut all = vec![];
                for p in &paths {
                    if io.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    all.extend(jobs::run_test(p, None, &on_file, &on_all, &io.cancel, Some(&ask)));
                }
                all
            });
        } else {
            let opt = Options { extract_here: action == "here", smart: action == "smart", ..Options::default() };
            self.start_job(ctx, "압축 푸는 중".into(), After::Exit, move |io| {
                let on_file = |d: u64, t: u64, n: &str| io.file(d, t, n);
                let on_all = |d: u64, t: u64, n: &str| io.all(d, t, n);
                let ask = |n: &str, w: bool| io.ask(n, w);
                jobs::run_extract(&paths, &opt, None, &on_file, &on_all, &io.cancel, Some(&ask), None)
            });
        }
    }

    // ---------------------------------------------------------- 열기
    fn open_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.len() == 1 && paths[0].is_file() && detect_format(&paths[0]).is_ok() {
            return self.open_archive(ctx, paths[0].clone(), None);
        }
        self.new_dialog(ctx, paths);
    }

    fn open_archive(&mut self, ctx: &egui::Context, path: PathBuf, pw: Option<String>) {
        match list_entries(&path, pw.as_deref()) {
            Ok(entries) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                    "{} - {TITLE}",
                    path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
                )));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(820.0, 600.0)));
                self.view = View::Browse(Box::new(Browse::new(path, entries, pw)));
            }
            Err(e) if e.is_password() => {
                self.pw = Some(PwPrompt {
                    name: path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
                    wrong: matches!(e, ArchiveError::WrongPassword(_)),
                    input: String::new(),
                    show: false,
                    target: PwTarget::Open(path),
                });
            }
            Err(e) => {
                jobs::log("ERROR", &format!("열기 실패: {}: {e:?}", path.display()));
                self.modal = Modal::Notice(TITLE.into(), friendly_error(&e));
            }
        }
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        if let Some(p) = rfd::FileDialog::new().set_title("압축 파일 열기").add_filter("압축 파일", &ARCHIVE_EXTS).add_filter("모든 파일", &["*"]).pick_file() {
            self.open_archive(ctx, p, None);
        }
    }

    fn new_dialog(&mut self, ctx: &egui::Context, sources: Vec<PathBuf>) {
        let (size_tx, size_rx) = mpsc::channel();
        let mut d = NewDlg {
            sources: vec![],
            sizes: HashMap::new(),
            size_tx,
            size_rx,
            selected: BTreeSet::new(),
            name: String::new(),
            name_edited: false,
            fmt: Format::Zip,
            level: Level::Normal,
            pw1: String::new(),
            pw2: String::new(),
            show_pw: false,
            test: false,
            delete_after: false,
            separate: false,
            conflict: Conflict::Rename,
            more: true,
            err: None,
        };
        d.add_paths(ctx, sources);
        // 대화상자가 들어갈 만큼 창을 키운다
        let cur = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())).unwrap_or(vec2(0.0, 0.0));
        let want = vec2(cur.x.max(700.0), cur.y.max(680.0));
        if want != cur {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
        }
        self.modal = Modal::New(Box::new(d));
    }

    fn extract_dialog(&mut self, archive: PathBuf, selected: Option<Vec<String>>, pw: Option<String>) {
        let path = archive_stem(&archive).to_string_lossy().to_string();
        self.modal = Modal::Extract(Box::new(ExtDlg {
            archive,
            only: selected.is_some(),
            selected,
            where_: 0,
            path,
            conflict: Conflict::Rename,
            pw: pw.unwrap_or_default(),
            err: None,
        }));
    }

    // ---------------------------------------------------------- 이벤트 처리
    fn handle_events(&mut self, ctx: &egui::Context) {
        let mut finished: Option<Vec<JobResult>> = None;
        if let Some(job) = &mut self.job {
            while let Ok(ev) = job.rx.try_recv() {
                match ev {
                    Ev::File(d, t, n) => {
                        job.file = (d, t);
                        if !n.is_empty() {
                            job.name = n;
                        }
                    }
                    Ev::All(d, t) => {
                        job.all = (d, t.max(1));
                        job.file = (0, 0);
                    }
                    Ev::AskPw(name, wrong) => {
                        self.pw = Some(PwPrompt { name, wrong, input: String::new(), show: false, target: PwTarget::Job });
                    }
                    Ev::Finish(r) => finished = Some(r),
                }
            }
        }
        if let Some(results) = finished {
            let job = self.job.take().unwrap();
            self.pw = None;
            let ok = results.iter().all(|r| r.ok);
            let cancelled = job.cancel.load(Ordering::Relaxed);
            if ok && job.open_folder {
                if let Some(p) = results.iter().find_map(|r| r.output.clone()) {
                    open_in_explorer(&p);
                }
            }
            if !ok && !cancelled {
                self.modal = Modal::Notice(TITLE.into(), jobs::summarize(&results));
            } else if ok && matches!(job.after, After::TestExit) {
                self.modal = Modal::Notice(TITLE.into(), jobs::summarize(&results));
            } else if ok && matches!(job.after, After::Test) {
                if let Some(r) = results.first() {
                    self.modal = Modal::Notice("테스트".into(), format!("{}: {}", r.name, r.message));
                }
            }
            if matches!(job.after, After::Exit | After::TestExit) {
                if self.modal_is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.exit_on_close = true; // 알림을 닫으면 종료
                }
            }
        }
    }

    fn modal_is_none(&self) -> bool {
        matches!(self.modal, Modal::None)
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() || self.job.is_some() {
            return;
        }
        if let Modal::New(d) = &mut self.modal {
            d.add_paths(ctx, dropped);
        } else if self.modal_is_none() {
            self.open_paths(ctx, dropped);
        }
        let _ = &self.drop_paths;
    }

    // ---------------------------------------------------------- 그리기: 메뉴 / 홈 / 보기
    fn ui_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("파일", |ui| {
                if ui.button("압축 파일 열기...    Ctrl+O").clicked() {
                    ui.close();
                    self.open_dialog(ctx);
                }
                if ui.button("새 압축...    Ctrl+N").clicked() {
                    ui.close();
                    self.new_dialog(ctx, vec![]);
                }
                ui.separator();
                if ui.button("종료").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("도구", |ui| {
                if ui.button("탐색기 우클릭 메뉴 등록").clicked() {
                    ui.close();
                    self.modal = match shell::install() {
                        Ok(_) => Modal::Notice(TITLE.into(), "우클릭 메뉴를 등록했습니다.\n(Windows 11에서는 '추가 옵션 표시' 아래에 나타납니다.)".into()),
                        Err(e) => Modal::Notice(TITLE.into(), format!("등록하지 못했습니다: {e}")),
                    };
                }
                if ui.button("탐색기 우클릭 메뉴 해제").clicked() {
                    ui.close();
                    self.modal = match shell::uninstall() {
                        Ok(_) => Modal::Notice(TITLE.into(), "우클릭 메뉴를 해제했습니다.".into()),
                        Err(e) => Modal::Notice(TITLE.into(), format!("해제하지 못했습니다: {e}")),
                    };
                }
                ui.separator();
                if ui.button("로그 폴더 열기").clicked() {
                    ui.close();
                    let d = jobs::log_dir();
                    let _ = std::fs::create_dir_all(&d);
                    open_in_explorer(&d);
                }
            });
            ui.menu_button("도움말", |ui| {
                if ui.button("Danzi ZIP 정보").clicked() {
                    ui.close();
                    let rar_note = match rar::find_rar() {
                        Some(p) => format!("RAR 압축 만들기: 사용 가능 ({})", p.display()),
                        None => "RAR 압축 만들기: WinRAR의 rar.exe가 없어 사용할 수 없음 (풀기는 가능)".into(),
                    };
                    self.modal = Modal::Notice(
                        "Danzi ZIP".into(),
                        format!("ZIP · 7z · TAR · RAR · EGG 압축 프로그램\n(화면 구성은 반디집을 참고했습니다.)\n\n{rar_note}\nEGG: 풀기/보기/테스트 지원, 만들기는 실험적(AZO·암호화·분할 EGG는 풀 수 없음)"),
                    );
                }
            });
        });
    }

    fn ui_home(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.available_rect_before_wrap();
        let p = ui.painter_at(rect);
        // 위(밝음) -> 아래(진함) 그라데이션
        let steps = 60;
        for i in 0..steps {
            let f = i as f32 / steps as f32;
            let c = Color32::from_rgb((70.0 + (10.0 - 70.0) * f) as u8, (150.0 + (100.0 - 150.0) * f) as u8, (225.0 + (190.0 - 225.0) * f) as u8);
            let y0 = (rect.top() + rect.height() * f).floor();
            // 다음 조각 아래까지 겹쳐 칠해 반올림 틈(가로줄)을 없앤다
            p.rect_filled(egui::Rect::from_min_max(pos2(rect.left(), y0), pos2(rect.right(), rect.bottom())), 0.0, c);
        }
        let bar_h = 46.0;
        let bar = egui::Rect::from_min_max(pos2(rect.left(), rect.bottom() - bar_h), rect.max);
        p.rect_filled(bar, 0.0, NAVY);
        p.text(bar.center(), Align2::CENTER_CENTER, "Danzi ZIP — ZIP · 7z · TAR · RAR · EGG 압축 프로그램", FontId::new(13.0, FontFamily::Proportional), Color32::WHITE);

        let cy = rect.top() + (rect.height() - bar_h) / 2.0 + 10.0;
        for (i, (label, is_open)) in [("압축 열기", true), ("새 압축", false)].into_iter().enumerate() {
            let center = pos2(rect.center().x + if i == 0 { -68.0 } else { 68.0 }, cy);
            let tile = egui::Rect::from_center_size(center, vec2(130.0, 108.0));
            let resp = ui.interact(tile, ui.make_persistent_id(("tile", i)), Sense::click());
            let bg = if resp.hovered() { Color32::from_rgb(0xee, 0xf5, 0xff) } else { Color32::WHITE };
            p.rect_filled(tile, 2.0, bg);
            // 아이콘 (직접 그림)
            let ic = pos2(tile.center().x, tile.top() + 40.0);
            let dark = Color32::from_rgb(0x33, 0x33, 0x33);
            if is_open {
                p.rect_filled(egui::Rect::from_min_size(pos2(ic.x - 20.0, ic.y - 16.0), vec2(16.0, 8.0)), 2.0, FOLDER);
                p.rect_filled(egui::Rect::from_min_size(pos2(ic.x - 20.0, ic.y - 10.0), vec2(40.0, 28.0)), 3.0, Color32::from_rgb(0xf7, 0xcf, 0x5b));
            } else {
                p.rect_stroke(egui::Rect::from_min_size(pos2(ic.x - 15.0, ic.y - 18.0), vec2(30.0, 38.0)), 3.0, Stroke::new(2.5, dark), StrokeKind::Inside);
                p.line_segment([pos2(ic.x - 7.0, ic.y), pos2(ic.x + 7.0, ic.y)], Stroke::new(2.5, BLUE));
                p.line_segment([pos2(ic.x, ic.y - 7.0), pos2(ic.x, ic.y + 7.0)], Stroke::new(2.5, BLUE));
            }
            p.text(pos2(tile.center().x, tile.bottom() - 26.0), Align2::CENTER_CENTER, label, FontId::new(14.0, FontFamily::Proportional), Color32::BLACK);
            if resp.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                if is_open {
                    self.open_dialog(ctx);
                } else {
                    self.new_dialog(ctx, vec![]);
                }
            }
        }
        ui.allocate_rect(rect, Sense::hover());
    }

    fn ui_browse(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // 도구 모음 (파란 띠)
        let mut action: Option<&str> = None;
        let bar_rect = {
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
            r
        };
        ui.painter().rect_filled(bar_rect, 0.0, BLUE);
        let mut x = bar_rect.left() + 4.0;
        for (id, glyph, label) in [("open", "▤", "열기"), ("extract", "▼", "풀기"), ("new", "＋", "새 압축"), ("test", "✔", "테스트")] {
            let r = egui::Rect::from_min_size(pos2(x, bar_rect.top() + 2.0), vec2(70.0, 54.0));
            let resp = ui.interact(r, ui.make_persistent_id(("tb", id)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, BLUE_HOVER);
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter().text(pos2(r.center().x, r.top() + 18.0), Align2::CENTER_CENTER, glyph, FontId::new(22.0, FontFamily::Proportional), Color32::WHITE);
            ui.painter().text(pos2(r.center().x, r.top() + 42.0), Align2::CENTER_CENTER, label, FontId::new(12.0, FontFamily::Proportional), Color32::WHITE);
            if resp.clicked() {
                action = Some(id);
            }
            x += 72.0;
        }

        let View::Browse(b) = &mut self.view else { return };
        let status_h = 26.0;
        let body_h = (ui.available_height() - status_h).max(60.0);
        let total_w = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            // 왼쪽: 폴더 트리
            ui.allocate_ui_with_layout(vec2(220.0, body_h), egui::Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(220.0, body_h));
                egui::Frame::NONE.fill(Color32::WHITE).stroke(Stroke::new(1.0, Color32::from_gray(0xc0))).show(ui, |ui| {
                    ui.set_min_size(vec2(218.0, body_h - 2.0));
                    egui::ScrollArea::both().id_salt("tree").auto_shrink([false, false]).show(ui, |ui| {
                        let root_name = b.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        tree_ui(ui, b, "", &root_name, true);
                    });
                });
            });
            ui.add_space(4.0);
            let right_w = total_w - 224.0;
            ui.allocate_ui_with_layout(vec2(right_w, body_h), egui::Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(right_w, body_h));
                list_ui(ui, b, body_h);
            });
        });

        // 상태 표시줄
        ui.horizontal(|ui| {
            let sel = b.selected_paths();
            if !sel.is_empty() {
                let total: u64 = sel.iter().filter_map(|p| b.files.get(p).map(|f| f.1)).sum();
                ui.label(format!("{}개 선택됨, 크기 {}", sel.len(), fmt_size(total)));
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(format!("파일: {}, 폴더: {}, 압축 파일 크기: {}", b.files.len(), b.dirs.len(), fmt_size(b.archive_size)));
            });
        });

        let (path, pw, sel) = (b.path.clone(), b.pw.clone(), b.selected_paths());
        match action {
            Some("open") => self.open_dialog(ctx),
            Some("extract") => self.extract_dialog(path, if sel.is_empty() { None } else { Some(sel) }, pw),
            Some("new") => self.new_dialog(ctx, vec![]),
            Some("test") => self.start_test(ctx, path, pw),
            _ => {}
        }
    }

    // ---------------------------------------------------------- 그리기: 대화상자
    fn show_modals(&mut self, ctx: &egui::Context) {
        // 새 압축 / 압축 풀기 / 알림
        let mut modal = std::mem::replace(&mut self.modal, Modal::None);
        let mut keep = true;
        let mut start_new: Option<(Vec<PathBuf>, PathBuf, Options, bool, bool)> = None;
        let mut start_ext: Option<(PathBuf, PathBuf, Options, Option<Vec<String>>)> = None;
        match &mut modal {
            Modal::None => keep = false,
            Modal::Notice(title, text) => {
                egui::Window::new(title.as_str()).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.set_max_width(520.0);
                    ui.label(text.as_str());
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_sized([80.0, 26.0], egui::Button::new("확인")).clicked() {
                            keep = false;
                        }
                    });
                });
                if ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter)) {
                    keep = false;
                }
            }
            Modal::New(d) => {
                let (open, start) = new_dialog_ui(ctx, d);
                keep = open;
                start_new = start;
            }
            Modal::Extract(d) => {
                let (open, start) = extract_dialog_ui(ctx, d);
                keep = open;
                start_ext = start;
            }
        }
        if keep {
            self.modal = modal;
        } else if self.exit_on_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some((sources, dest, opt, test, del)) = start_new {
            self.start_compress(ctx, sources, dest, opt, test, del);
        }
        if let Some((arc, out, opt, only)) = start_ext {
            self.start_extract(ctx, arc, out, opt, only);
        }

        // 암호 입력
        if let Some(pw) = &mut self.pw {
            let mut done: Option<Option<String>> = None;
            egui::Window::new("암호 필요").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                if pw.wrong {
                    ui.colored_label(Color32::from_rgb(0xc0, 0x20, 0x20), "암호가 올바르지 않습니다.");
                }
                ui.label(format!("'{}'의 암호를 입력하세요.", pw.name));
                let r = ui.add(egui::TextEdit::singleline(&mut pw.input).password(!pw.show).desired_width(280.0));
                r.request_focus();
                ui.checkbox(&mut pw.show, "암호 표시");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add_sized([80.0, 26.0], egui::Button::new("확인")).clicked() || ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = Some(if pw.input.is_empty() { None } else { Some(pw.input.clone()) });
                    }
                    if ui.add_sized([80.0, 26.0], egui::Button::new("취소")).clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(None);
                    }
                });
            });
            if let Some(answer) = done {
                let p = self.pw.take().unwrap();
                match p.target {
                    PwTarget::Job => {
                        if let Some(job) = &self.job {
                            let _ = job.pw_tx.send(answer);
                        }
                    }
                    PwTarget::Open(path) => {
                        if let Some(a) = answer {
                            self.open_archive(ctx, path, Some(a));
                        }
                    }
                }
            }
        }

        // 진행 창
        if let Some(job) = &mut self.job {
            let mut stop = false;
            let mut toggle_pause = false;
            let frac_file = if job.file.1 > 0 { job.file.0 as f64 / job.file.1 as f64 } else { 0.0 };
            let overall = ((job.all.0 as f64 + frac_file) / job.all.1.max(1) as f64).clamp(0.0, 1.0);
            let el = job.t0.elapsed().as_secs_f64();
            let est = if overall > 0.02 { el / overall } else { 0.0 };
            let paused = job.pause.load(Ordering::Relaxed);
            egui::Window::new(job.title.as_str()).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_width(520.0);
                ui.horizontal(|ui| {
                    ui.label(format!("{}%", (overall * 100.0) as u32));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.label(format!("{} / {}", fmt_time(el as u64), fmt_time(est as u64)));
                    });
                });
                green_bar(ui, overall as f32, 520.0);
                ui.label(format!("{}%", (frac_file * 100.0) as u32));
                green_bar(ui, frac_file as f32, 520.0);
                let mut name = job.name.clone();
                if name.chars().count() > 70 {
                    name = format!("…{}", name.chars().rev().take(68).collect::<Vec<_>>().into_iter().rev().collect::<String>());
                }
                ui.label(if name.is_empty() { " ".to_string() } else { name });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut job.open_folder, "완료 후 폴더 열기");
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_sized([80.0, 26.0], egui::Button::new("중지")).clicked() {
                            stop = true;
                        }
                        if ui.add_sized([80.0, 26.0], egui::Button::new(if paused { "계속" } else { "일시 정지" })).clicked() {
                            toggle_pause = true;
                        }
                    });
                });
            });
            if stop {
                job.cancel.store(true, Ordering::Relaxed);
                job.pause.store(false, Ordering::Relaxed);
            }
            if toggle_pause {
                job.pause.store(!paused, Ordering::Relaxed);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

// ------------------------------------------------------------------ 트리 / 목록
fn tree_ui(ui: &mut egui::Ui, b: &mut Browse, dir: &str, label: &str, root: bool) {
    let subs = b.subdirs(dir);
    let selected = b.cur == dir;
    let icon = RichText::new("■").color(FOLDER);
    if subs.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(if root { 0.0 } else { 18.0 });
            ui.label(icon);
            if ui.selectable_label(selected, label).clicked() {
                b.cur = dir.to_string();
                b.sel.clear();
            }
        });
        return;
    }
    let id = ui.make_persistent_id(("tree", dir));
    let state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, root);
    state
        .show_header(ui, |ui| {
            ui.label(icon);
            if ui.selectable_label(selected, label).clicked() {
                b.cur = dir.to_string();
                b.sel.clear();
            }
        })
        .body(|ui| {
            for s in subs {
                tree_ui(ui, b, &s, base_of(&s).to_string().as_str(), false);
            }
        });
}

fn list_ui(ui: &mut egui::Ui, b: &mut Browse, height: f32) {
    let w = ui.available_width();
    let (comp_w, orig_w, type_w) = (100.0, 100.0, 120.0);
    let name_w = (w - comp_w - orig_w - type_w).max(120.0);
    let row_h = 22.0;
    let font = FontId::new(13.0, FontFamily::Proportional);

    // 머리글
    let (hr, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    ui.painter().rect_filled(hr, 0.0, Color32::from_rgb(0xe8, 0xe8, 0xe8));
    let cols = [hr.left() + 6.0, hr.left() + name_w, hr.left() + name_w + comp_w, hr.left() + name_w + comp_w + orig_w];
    ui.painter().text(pos2(cols[0], hr.center().y), Align2::LEFT_CENTER, "이름", bold(13.0), Color32::BLACK);
    ui.painter().text(pos2(cols[2] - 8.0, hr.center().y), Align2::RIGHT_CENTER, "압축 크기", bold(13.0), Color32::BLACK);
    ui.painter().text(pos2(cols[3] - 8.0, hr.center().y), Align2::RIGHT_CENTER, "원본 크기", bold(13.0), Color32::BLACK);
    ui.painter().text(pos2(cols[3] + 8.0, hr.center().y), Align2::LEFT_CENTER, "종류", bold(13.0), Color32::BLACK);

    let (dirs, files) = b.children(&b.cur.clone());
    let rows: Vec<(String, bool)> = dirs.into_iter().map(|d| (d, true)).chain(files.into_iter().map(|f| (f, false))).collect();
    let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
    let mut open_dir: Option<String> = None;
    let mut clicked: Option<(usize, bool)> = None;

    egui::Frame::NONE.fill(Color32::WHITE).show(ui, |ui| {
        ui.set_min_size(vec2(w, height - 26.0));
        egui::ScrollArea::vertical().id_salt("list").auto_shrink([false, false]).max_height(height - 28.0).show_rows(ui, row_h, rows.len(), |ui, range| {
            for i in range {
                let (path, is_dir) = &rows[i];
                let key = format!("{}:{}", if *is_dir { "d" } else { "f" }, path);
                let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
                let selected = b.sel.contains(&key);
                if selected {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, SEL_BG);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(0xee, 0xf5, 0xff));
                }
                let name = base_of(path);
                let cy = rect.center().y;
                let x0 = rect.left() - hr.left();
                let icon_rect = egui::Rect::from_min_size(pos2(cols[0] + x0 * 0.0, cy - 6.0), vec2(14.0, 12.0));
                if *is_dir {
                    ui.painter().rect_filled(icon_rect, 2.0, FOLDER);
                } else {
                    ui.painter().rect_stroke(icon_rect.shrink2(vec2(2.0, 0.0)), 1.0, Stroke::new(1.2, Color32::from_gray(0x80)), StrokeKind::Inside);
                }
                let clip = egui::Rect::from_min_max(pos2(cols[0] + 20.0, rect.top()), pos2(cols[1] - 4.0, rect.bottom()));
                ui.painter_at(clip).text(pos2(cols[0] + 22.0, cy), Align2::LEFT_CENTER, name, font.clone(), Color32::BLACK);
                if let Some((comp, orig)) = b.files.get(path).filter(|_| !is_dir) {
                    let c = comp.map(|c| format!("{c}")).unwrap_or_else(|| "-".into());
                    ui.painter().text(pos2(cols[2] - 8.0, cy), Align2::RIGHT_CENTER, thousands(&c), font.clone(), Color32::BLACK);
                    ui.painter().text(pos2(cols[3] - 8.0, cy), Align2::RIGHT_CENTER, thousands(&orig.to_string()), font.clone(), Color32::BLACK);
                    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_uppercase());
                    let t = ext.map(|e| format!("{e} 파일")).unwrap_or_else(|| "파일".into());
                    ui.painter().text(pos2(cols[3] + 8.0, cy), Align2::LEFT_CENTER, t, font.clone(), Color32::BLACK);
                } else {
                    ui.painter().text(pos2(cols[3] + 8.0, cy), Align2::LEFT_CENTER, "파일 폴더", font.clone(), Color32::BLACK);
                }
                if resp.clicked() {
                    clicked = Some((i, true));
                }
                if resp.double_clicked() && *is_dir {
                    open_dir = Some(path.clone());
                }
            }
        });
    });

    if let Some((i, _)) = clicked {
        let key = |i: usize| format!("{}:{}", if rows[i].1 { "d" } else { "f" }, rows[i].0);
        if shift {
            let (a, z) = (b.anchor.min(i), b.anchor.max(i));
            b.sel.clear();
            for k in a..=z.min(rows.len() - 1) {
                b.sel.insert(key(k));
            }
        } else if ctrl {
            let k = key(i);
            if !b.sel.remove(&k) {
                b.sel.insert(k);
            }
            b.anchor = i;
        } else {
            b.sel.clear();
            b.sel.insert(key(i));
            b.anchor = i;
        }
    }
    if let Some(d) = open_dir {
        b.cur = d;
        b.sel.clear();
    }
}

fn thousands(s: &str) -> String {
    if s == "-" {
        return s.into();
    }
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ------------------------------------------------------------------ 새 압축 / 압축 풀기 대화상자
impl NewDlg {
    fn add_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let mut new = vec![];
        for p in paths {
            let p = absolute(&p);
            if !self.sources.contains(&p) {
                self.sources.push(p.clone());
                new.push(p);
            }
        }
        if new.is_empty() {
            return;
        }
        let tx = self.size_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for p in new {
                let n = folder_size(&p);
                let _ = tx.send((p, n));
                ctx.request_repaint();
            }
        });
        if !self.name_edited {
            self.default_name();
        }
    }

    fn default_name(&mut self) {
        let Some(first) = self.sources.first() else { return };
        let base = first.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "archive".into());
        let mut stem = if first.is_dir() { base.clone() } else { Path::new(&base).file_stem().map(|s| s.to_string_lossy().to_string()).filter(|s| !s.is_empty()).unwrap_or(base.clone()) };
        if self.sources.len() > 1 {
            stem = format!("{stem} 외 {}개", self.sources.len() - 1);
        }
        let dir = first.parent().map(Path::to_path_buf).unwrap_or_default();
        self.name = dir.join(format!("{stem}{}", self.fmt.ext())).to_string_lossy().to_string();
    }
}

type NewStart = Option<(Vec<PathBuf>, PathBuf, Options, bool, bool)>;

fn new_dialog_ui(ctx: &egui::Context, d: &mut NewDlg) -> (bool, NewStart) {
    while let Ok((p, n)) = d.size_rx.try_recv() {
        d.sizes.insert(p, n);
    }
    let mut open = true;
    let mut start: NewStart = None;
    egui::Window::new("새 압축").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_width(620.0);
        ui.label(RichText::new("압축할 파일 추가").font(bold(13.0)));
        egui::Frame::NONE.fill(Color32::WHITE).stroke(Stroke::new(1.0, Color32::from_gray(0xb0))).show(ui, |ui| {
            ui.set_min_size(vec2(618.0, 150.0));
            egui::ScrollArea::vertical().id_salt("srcs").max_height(150.0).auto_shrink([false, false]).show(ui, |ui| {
                if d.sources.is_empty() {
                    ui.add_space(50.0);
                    ui.vertical_centered(|ui| ui.weak("파일이나 폴더를 끌어다 놓거나 [추가...]를 누르세요."));
                }
                for p in d.sources.clone() {
                    let sel = d.selected.contains(&p);
                    let size = d.sizes.get(&p).map(|n| fmt_size(*n)).unwrap_or_else(|| "계산 중...".into());
                    let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string());
                    let folder = if p.is_dir() { p.clone() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
                    let r = ui.selectable_label(sel, format!("{name}    [{size}]    {}", folder.display()));
                    if r.clicked() {
                        if ui.input(|i| i.modifiers.command) {
                            if !d.selected.remove(&p) {
                                d.selected.insert(p.clone());
                            }
                        } else {
                            d.selected.clear();
                            d.selected.insert(p.clone());
                        }
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(format!("총 크기: {}", fmt_size(d.sizes.values().sum())));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!d.selected.is_empty(), egui::Button::new("삭제").min_size(vec2(80.0, 24.0))).clicked() {
                    let sel = std::mem::take(&mut d.selected);
                    d.sources.retain(|p| !sel.contains(p));
                    for p in &sel {
                        d.sizes.remove(p);
                    }
                }
                ui.menu_button("추가...", |ui| {
                    if ui.button("파일 추가...").clicked() {
                        ui.close();
                        if let Some(v) = rfd::FileDialog::new().set_title("파일 선택").pick_files() {
                            d.add_paths(ctx, v);
                        }
                    }
                    if ui.button("폴더 추가...").clicked() {
                        ui.close();
                        if let Some(p) = rfd::FileDialog::new().set_title("폴더 선택").pick_folder() {
                            d.add_paths(ctx, vec![p]);
                        }
                    }
                });
            });
        });
        ui.separator();
        ui.label(RichText::new("압축 설정").font(bold(13.0)));
        egui::Grid::new("settings").num_columns(3).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label("파일 이름");
            let r = ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(360.0));
            if r.changed() {
                d.name_edited = true;
            }
            if ui.button("찾아보기...").clicked() {
                let cur = PathBuf::from(&d.name);
                let mut dlg = rfd::FileDialog::new().set_title("저장할 압축 파일");
                if let Some(dir) = cur.parent().filter(|p| p.exists()) {
                    dlg = dlg.set_directory(dir);
                }
                if let Some(f) = cur.file_name() {
                    dlg = dlg.set_file_name(f.to_string_lossy().to_string());
                }
                if let Some(p) = dlg.save_file() {
                    d.name = p.to_string_lossy().to_string();
                    d.name_edited = true;
                }
            }
            ui.end_row();

            ui.label("압축 형식");
            let prev = d.fmt;
            egui::ComboBox::from_id_salt("fmt").selected_text(format_label(d.fmt)).width(200.0).show_ui(ui, |ui| {
                for f in Format::ALL {
                    ui.selectable_value(&mut d.fmt, f, format_label(f));
                }
            });
            if d.fmt != prev {
                if !d.name.is_empty() {
                    d.name = format!("{}{}", strip_ext(&d.name), d.fmt.ext());
                }
                if !d.fmt.can_password() {
                    d.pw1.clear();
                    d.pw2.clear();
                }
            }
            ui.label("");
            ui.end_row();

            ui.label("압축 수준");
            egui::ComboBox::from_id_salt("lvl").selected_text(level_label(d.level)).width(200.0).show_ui(ui, |ui| {
                for l in [Level::Fast, Level::Normal, Level::Max] {
                    ui.selectable_value(&mut d.level, l, level_label(l));
                }
            });
            ui.label("");
            ui.end_row();

            ui.label("암호");
            ui.add_enabled_ui(d.fmt.can_password(), |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.pw1).password(!d.show_pw).desired_width(150.0).hint_text("암호"));
                    ui.add(egui::TextEdit::singleline(&mut d.pw2).password(!d.show_pw).desired_width(150.0).hint_text("암호 확인"));
                    ui.checkbox(&mut d.show_pw, "표시");
                });
            });
            ui.label("");
            ui.end_row();
        });
        match d.fmt {
            Format::Rar if rar::find_rar().is_none() => {
                ui.colored_label(Color32::from_rgb(0xc0, 0x20, 0x20), "RAR 압축을 만들려면 WinRAR의 rar.exe가 필요합니다. (풀기는 rar.exe 없이 가능)");
            }
            Format::Egg => {
                ui.colored_label(Color32::from_rgb(0x80, 0x60, 0x00), "EGG 만들기는 실험적입니다. (ALZip/반디집에서 열리는지 검증하지 못했습니다.)");
            }
            f if !f.can_password() => {
                ui.weak(format!("{} 형식은 암호를 지원하지 않습니다.", f.name().to_uppercase()));
            }
            _ => {}
        }
        if d.more {
            ui.horizontal(|ui| {
                ui.checkbox(&mut d.test, "압축 후 테스트");
                ui.checkbox(&mut d.delete_after, "압축 후 원본 삭제");
                ui.checkbox(&mut d.separate, "각 파일/폴더 이름으로 압축");
            });
            ui.horizontal(|ui| {
                ui.label("같은 이름이 있을 때");
                egui::ComboBox::from_id_salt("cf").selected_text(conflict_label(d.conflict)).show_ui(ui, |ui| {
                    for c in [Conflict::Overwrite, Conflict::Skip, Conflict::Rename] {
                        ui.selectable_value(&mut d.conflict, c, conflict_label(c));
                    }
                });
            });
        }
        if let Some(e) = &d.err {
            ui.colored_label(Color32::from_rgb(0xc0, 0x20, 0x20), e);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.checkbox(&mut d.more, "추가 옵션");
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.add_sized([80.0, 26.0], egui::Button::new("취소")).clicked() {
                    open = false;
                }
                if ui.add_sized([80.0, 26.0], egui::Button::new("시작")).clicked() {
                    start = validate_new(d);
                }
            });
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }
    if start.is_some() {
        open = false;
    }
    (open, start)
}

fn validate_new(d: &mut NewDlg) -> NewStart {
    d.err = None;
    if d.sources.is_empty() {
        d.err = Some("압축할 파일이나 폴더를 추가하세요.".into());
        return None;
    }
    let name = d.name.trim().to_string();
    if name.is_empty() {
        d.err = Some("파일 이름을 입력하세요.".into());
        return None;
    }
    if d.pw1 != d.pw2 {
        d.err = Some("암호가 서로 다릅니다.".into());
        return None;
    }
    if d.fmt == Format::Rar && rar::find_rar().is_none() {
        d.err = Some("RAR 압축을 만들려면 WinRAR의 rar.exe가 필요합니다.".into());
        return None;
    }
    let mut dest = PathBuf::from(&name);
    if dest.parent().is_none_or(|p| p.as_os_str().is_empty()) {
        dest = d.sources[0].parent().map(Path::to_path_buf).unwrap_or_default().join(&name);
    }
    if d.delete_after
        && rfd::MessageDialog::new()
            .set_title("새 압축")
            .set_description("압축이 끝나면 원본 파일/폴더가 삭제됩니다.\n계속하시겠습니까?")
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            != rfd::MessageDialogResult::Yes
    {
        return None;
    }
    let opt = Options {
        fmt: d.fmt,
        level: d.level,
        password: if d.pw1.is_empty() || !d.fmt.can_password() { None } else { Some(d.pw1.clone()) },
        conflict: d.conflict,
        separate: d.separate,
        extract_here: false,
        smart: false,
    };
    Some((d.sources.clone(), absolute(&dest), opt, d.test, d.delete_after))
}

type ExtStart = Option<(PathBuf, PathBuf, Options, Option<Vec<String>>)>;

fn extract_dialog_ui(ctx: &egui::Context, d: &mut ExtDlg) -> (bool, ExtStart) {
    let mut open = true;
    let mut start: ExtStart = None;
    egui::Window::new("압축 풀기").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_width(560.0);
        ui.label(RichText::new(d.archive.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()).font(bold(13.0)));
        ui.add_space(6.0);
        ui.label("풀 위치");
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut d.path).desired_width(450.0));
            if r.changed() {
                d.where_ = 2;
            }
            if ui.button("찾아보기...").clicked() {
                let mut dlg = rfd::FileDialog::new().set_title("풀 위치 선택");
                if let Some(p) = d.archive.parent() {
                    dlg = dlg.set_directory(p);
                }
                if let Some(p) = dlg.pick_folder() {
                    d.where_ = 2;
                    d.path = p.to_string_lossy().to_string();
                }
            }
        });
        let before = d.where_;
        ui.radio_value(&mut d.where_, 0, "압축 파일 이름의 폴더에 풀기");
        ui.radio_value(&mut d.where_, 1, "현재 폴더(압축 파일이 있는 곳)에 풀기");
        ui.radio_value(&mut d.where_, 2, "지정한 폴더에 풀기");
        if d.where_ != before {
            match d.where_ {
                0 => d.path = archive_stem(&d.archive).to_string_lossy().to_string(),
                1 => d.path = absolute(&d.archive).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                _ => {}
            }
        }
        ui.add_space(6.0);
        egui::Grid::new("extset").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("같은 이름이 있을 때");
            egui::ComboBox::from_id_salt("ecf").selected_text(conflict_label(d.conflict)).show_ui(ui, |ui| {
                for c in [Conflict::Overwrite, Conflict::Skip, Conflict::Rename] {
                    ui.selectable_value(&mut d.conflict, c, conflict_label(c));
                }
            });
            ui.end_row();
            ui.label("암호(필요한 경우)");
            ui.add(egui::TextEdit::singleline(&mut d.pw).password(true).desired_width(200.0));
            ui.end_row();
        });
        if let Some(sel) = &d.selected {
            ui.checkbox(&mut d.only, format!("선택한 항목만 풀기 ({}개)", sel.len()));
        }
        if let Some(e) = &d.err {
            ui.colored_label(Color32::from_rgb(0xc0, 0x20, 0x20), e);
        }
        ui.add_space(6.0);
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui.add_sized([80.0, 26.0], egui::Button::new("취소")).clicked() {
                open = false;
            }
            if ui.add_sized([80.0, 26.0], egui::Button::new("확인")).clicked() || ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                let out = d.path.trim();
                if out.is_empty() {
                    d.err = Some("풀 위치를 입력하세요.".into());
                } else {
                    let opt = Options { password: if d.pw.is_empty() { None } else { Some(d.pw.clone()) }, conflict: d.conflict, ..Options::default() };
                    let only = if d.only { d.selected.clone() } else { None };
                    start = Some((d.archive.clone(), PathBuf::from(out), opt, only));
                }
            }
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }
    if start.is_some() {
        open = false;
    }
    (open, start)
}

// ------------------------------------------------------------------ eframe
impl eframe::App for App {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        Color32::from_rgb(0xf0, 0xf0, 0xf0).to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let _ = self.fonts_ready;
        if let Some((action, paths)) = self.pending.take() {
            if self.compact {
                self.run_shell_action(&ctx, &action, paths);
            } else {
                self.open_paths(&ctx, paths);
            }
        }
        self.handle_events(&ctx);
        self.handle_drops(&ctx);

        // 작업 중 창 닫기: 확인 후 중단
        if ctx.input(|i| i.viewport().close_requested()) {
            if let Some(job) = &self.job {
                let ok = rfd::MessageDialog::new()
                    .set_title("종료")
                    .set_description("작업이 진행 중입니다.\n종료하면 작업을 중단합니다.\n\n종료할까요?")
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    == rfd::MessageDialogResult::Yes;
                if ok {
                    job.cancel.store(true, Ordering::Relaxed);
                    job.pause.store(false, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(400)); // 임시 파일 정리 대기
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            }
        }

        let modal_open = !self.modal_is_none() || self.job.is_some() || self.pw.is_some();
        if !modal_open {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::O)) {
                self.open_dialog(&ctx);
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::N)) {
                self.new_dialog(&ctx, vec![]);
            }
        }

        if !self.compact {
            egui::Frame::NONE.inner_margin(Margin::ZERO).show(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    self.ui_menu(ui, &ctx);
                    ui.add_space(0.0);
                    match &self.view {
                        View::Home => self.ui_home(ui, &ctx),
                        View::Browse(_) => self.ui_browse(ui, &ctx),
                    }
                });
            });
            // 파일을 끌고 오는 중이면 테두리 강조
            if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
                ui.painter().rect_stroke(ui.max_rect().shrink(3.0), 6.0, Stroke::new(3.0, BLUE), StrokeKind::Inside);
            }
        }
        self.show_modals(&ctx);
    }
}

fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../danzi.ico")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width, height })
}

fn main() -> eframe::Result {
    // 인자: [shell-run --action X] 경로... / [gui] 경로...
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut action: Option<String> = None;
    if args.first().is_some_and(|a| a == "shell-run" || a == "gui") {
        let is_shell = args[0] == "shell-run";
        args.remove(0);
        if is_shell && args.first().is_some_and(|a| a == "--action") && args.len() >= 2 {
            action = Some(args[1].clone());
            args.drain(0..2);
        }
    }
    let mut paths: Vec<PathBuf> = args.into_iter().map(|a| absolute(Path::new(&a))).collect();
    if action.is_some() {
        // 탐색기는 선택한 파일마다 프로세스를 띄우므로 경로를 모아 하나의 작업으로 처리한다
        let (primary, all) = ipc::collect(paths);
        if !primary {
            return Ok(());
        }
        paths = all;
    }
    let compact = action.as_deref().is_some_and(|a| SHELL_ACTIONS.contains(&a)) && !paths.is_empty();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size(if compact { [560.0, 220.0] } else { [540.0, 400.0] })
        .with_min_inner_size(if compact { [560.0, 220.0] } else { [520.0, 380.0] })
        .with_drag_and_drop(true);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native(TITLE, options, Box::new(move |cc| Ok(Box::new(App::new(cc, paths, action)))))
}
