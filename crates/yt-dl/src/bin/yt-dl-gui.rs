#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! YouTube Downloader GUI (egui). 워커 스레드는 UI 를 건드리지 않고 `Msg` 를 mpsc 로 보내며,
//! `App::handle_events` 가 매 프레임 비운다 (gemini-srt-gui 와 같은 구조).
use eframe::egui::{self, Align, Color32, FontFamily, FontId, Layout, Margin, RichText, Sense, Stroke, vec2};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use yt_dl::util::*;
use yt_dl::ytdlp::*;

const BG: Color32 = Color32::from_rgb(0x19, 0x19, 0x1f);
const CARD: Color32 = Color32::from_rgb(0x24, 0x24, 0x2d);
const CARD_SEL: Color32 = Color32::from_rgb(0x34, 0x3b, 0x75);
const LINE: Color32 = Color32::from_rgb(0x30, 0x30, 0x3a);
const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x67, 0xf1);
const TEXT: Color32 = Color32::from_rgb(0xee, 0xee, 0xf2);
const MUTED: Color32 = Color32::from_rgb(0x8d, 0x8f, 0xa0);
const GREEN: Color32 = Color32::from_rgb(0x63, 0xe7, 0xa4);
const RED: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
const PLACEHOLDER: &str = "https://www.youtube.com/watch?v=...";

enum Msg {
    Info(u64, Result<VideoInfo, String>),
    Thumb(u64, egui::ColorImage),
    Row(u64, String),
    Detail(String),
    Current(String),
    Progress { pct: f64, speed: Option<f64>, eta: Option<u64> },
    /// 다운로드 스레드 종료 (paused = 사용자가 일시정지)
    Finished { paused: bool },
    Alert(String, String),
}

#[derive(Clone)]
struct Notifier {
    tx: mpsc::Sender<Msg>,
    ctx: egui::Context,
}
impl Notifier {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.ctx.request_repaint();
    }
}

struct Item {
    id: u64,
    url: String,
    title: String,
    duration: String,
    status: String,
    mode: Mode,
    mp3_q: String,
    video_q: String,
    thumb: Option<egui::TextureHandle>,
}

struct App {
    env: Option<Env>,
    items: Vec<Item>,
    selected: Vec<u64>,
    next_id: u64,
    url: String,
    out_dir: PathBuf,
    auto_cookie: bool,
    embed_thumb: bool,
    embed_meta: bool,
    browser: usize,
    running: bool,
    paused: bool,
    cancel: Arc<AtomicBool>,
    cur_title: String,
    pct: f64,
    status: String,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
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
        if *n == "malgun" { prop.insert(0, (*n).into()) } else { prop.push((*n).into()) }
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
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        let mut v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.extreme_bg_color = Color32::from_rgb(0x11, 0x11, 0x16);
        v.override_text_color = Some(Color32::from_rgb(0xdd, 0xdd, 0xe5));
        v.selection.bg_fill = ACCENT;
        let r = egui::CornerRadius::same(6);
        for st in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            st.corner_radius = r;
        }
        v.widgets.inactive.weak_bg_fill = CARD;
        v.widgets.inactive.bg_fill = CARD;
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x30, 0x30, 0x3b);
        s.visuals = v;
        s.spacing.item_spacing = vec2(8.0, 6.0);
        if let Some(f) = s.text_styles.get_mut(&egui::TextStyle::Body) {
            f.size = 13.0;
        }
    });
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn btn(ui: &mut egui::Ui, text: &str, accent: bool, enabled: bool) -> bool {
    let fill = if accent { ACCENT } else { CARD };
    let b = egui::Button::new(RichText::new(text).color(Color32::WHITE).font(if accent { bold(13.0) } else { FontId::proportional(12.0) }))
        .fill(if enabled { fill } else { Color32::from_rgb(0x3d, 0x42, 0x60) })
        .corner_radius(egui::CornerRadius::same(6))
        .min_size(vec2(0.0, 30.0));
    ui.add_enabled(enabled, b).clicked()
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).font(bold(12.0)).color(Color32::from_rgb(0x77, 0x79, 0x87)));
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, LINE);
}

fn notice(title: &str, text: &str) {
    rfd::MessageDialog::new().set_title(title).set_description(text).show();
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_theme(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let env = Env::detect();
        let status = match &env {
            Some(e) => format!(
                "yt-dlp {} | FFmpeg {} | Deno {}",
                ytdlp_version(e).unwrap_or_else(|| "?".into()),
                if e.ffmpeg_dir.is_some() { "✔" } else { "✘" },
                if which("deno.exe").is_some() { "✔" } else { "⚠" }
            ),
            None => "yt-dlp 를 찾을 수 없습니다 (python -m pip install -U \"yt-dlp[default]\")".into(),
        };
        let out_dir = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Music").join("YouTube MP3");
        App {
            env, items: vec![], selected: vec![], next_id: 1, url: String::new(), out_dir,
            auto_cookie: true, embed_thumb: true, embed_meta: true, browser: 0,
            running: false, paused: false, cancel: Arc::new(AtomicBool::new(false)),
            cur_title: "준비".into(), pct: 0.0, status, tx, rx,
        }
    }

    fn notifier(&self, ctx: &egui::Context) -> Notifier {
        Notifier { tx: self.tx.clone(), ctx: ctx.clone() }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Info(id, r) => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        match r {
                            Ok(i) => {
                                it.title = i.title;
                                it.duration = format_duration(i.duration);
                                it.status = "대기".into();
                            }
                            Err(e) => {
                                it.status = "오류".into();
                                self.status = e;
                            }
                        }
                    }
                }
                Msg::Thumb(id, img) => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.thumb = Some(ctx.load_texture(format!("thumb{id}"), img, egui::TextureOptions::LINEAR));
                    }
                }
                Msg::Row(id, s) => {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                        it.status = s;
                    }
                }
                Msg::Detail(s) => self.status = s,
                Msg::Current(t) => self.cur_title = t,
                Msg::Progress { pct, speed, eta } => {
                    self.pct = pct;
                    self.status = format!(
                        "진행률 {pct:.0}%  |  속도 {}  |  남은 시간 {}",
                        speed.map_or("--".into(), |s| format!("{}/s", format_bytes(s))),
                        eta.map_or("--".into(), |e| format!("{e}s"))
                    );
                }
                Msg::Finished { paused } => {
                    self.running = false;
                    self.pct = 0.0;
                    self.paused = paused;
                    self.status = if paused {
                        "일시정지되었습니다. ▶ 다운로드 재개를 누르면 이어받습니다.".into()
                    } else if self.cancel.load(Ordering::SeqCst) {
                        "다운로드가 중지되었습니다.".into()
                    } else {
                        "모든 다운로드 작업이 완료되었습니다.".into()
                    };
                }
                Msg::Alert(t, s) => notice(&t, &s),
            }
        }
    }

    fn add_url(&mut self, ctx: &egui::Context) {
        let url = self.url.trim().to_string();
        if url.is_empty() || url == PLACEHOLDER {
            return notice("URL 입력", "YouTube URL을 입력하세요.");
        }
        if !valid_youtube_url(&url) {
            return notice("잘못된 URL", "YouTube URL이 아닙니다.\n\n예:\nhttps://www.youtube.com/watch?v=...\nhttps://youtu.be/...");
        }
        if self.items.iter().any(|i| i.url == url) {
            return notice("중복", "이미 다운로드 목록에 추가된 URL입니다.");
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Item {
            id, url: url.clone(), title: "영상 정보 확인 중...".into(), duration: "--:--".into(),
            status: "확인 중".into(), mode: Mode::Mp3, mp3_q: "320".into(), video_q: "2160".into(), thumb: None,
        });
        self.selected = vec![id];
        self.url.clear();
        let Some(env) = self.env.clone() else {
            self.items.last_mut().unwrap().status = "오류".into();
            self.status = "yt-dlp 미설치".into();
            return;
        };
        let (n, cookie) = (self.notifier(ctx), self.auto_cookie);
        std::thread::spawn(move || {
            n.send(Msg::Detail("영상 정보 확인 중...".into()));
            let r = fetch_info(&env, &url, cookie);
            if let Ok(i) = &r {
                if let Some(t) = &i.thumbnail {
                    if let Some(img) = fetch_thumb(t) {
                        n.send(Msg::Thumb(id, img));
                    }
                }
            }
            n.send(Msg::Info(id, r));
        });
    }

    fn job_for(&self, it: &Item) -> Job {
        Job {
            url: it.url.clone(), mode: it.mode,
            quality: if it.mode == Mode::Video { it.video_q.clone() } else { it.mp3_q.clone() },
            out_dir: self.out_dir.clone(), embed_thumbnail: self.embed_thumb, embed_metadata: self.embed_meta,
        }
    }

    /// `manual`: 지정하면 그 전략으로 한 번만 시도 (수동 브라우저 재시도).
    fn start(&mut self, ctx: &egui::Context, only: Option<u64>, manual: Option<Strategy>) {
        let Some(env) = self.env.clone() else {
            return notice("yt-dlp 없음", "먼저 다음 명령을 실행하세요.\n\npython -m pip install -U \"yt-dlp[default]\"");
        };
        if env.ffmpeg_dir.is_none() {
            return notice("FFmpeg 없음", &format!("ffmpeg.exe 를 찾을 수 없습니다.\n\n{DEFAULT_FFMPEG_DIR}"));
        }
        let jobs: Vec<(u64, String, Job)> = self.items.iter()
            .filter(|i| only.map_or(i.status != "완료", |o| o == i.id))
            .map(|i| (i.id, i.title.clone(), self.job_for(i))).collect();
        if jobs.is_empty() {
            return notice("다운로드 목록", "다운로드할 YouTube URL을 추가하세요.");
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.running = true;
        self.paused = false;
        let (cancel, n, cookie) = (self.cancel.clone(), self.notifier(ctx), self.auto_cookie);
        std::thread::spawn(move || {
            let mut paused = false;
            for (id, title, job) in jobs {
                n.send(Msg::Current(title));
                n.send(Msg::Row(id, format!("{} 준비", job.mode.label())));
                let n2 = n.clone();
                let label = job.mode.label();
                let mut on_ev = |ev: Event| match ev {
                    Event::Status(s) => n2.send(Msg::Detail(s)),
                    Event::Progress { pct, speed, eta } => {
                        n2.send(Msg::Progress { pct, speed, eta });
                        n2.send(Msg::Row(id, "다운로드".into()));
                    }
                    Event::Converting => {
                        n2.send(Msg::Progress { pct: 100.0, speed: None, eta: None });
                        n2.send(Msg::Row(id, if label == "MP3" { "MP3 변환".into() } else { "동영상 병합".into() }));
                    }
                    Event::File(_) => {}
                };
                let out = match &manual {
                    Some(st) => match run_once(&env, &job, st, &cancel, &mut on_ev) {
                        (Outcome::Failed(l), _) => Outcome::Failed(friendly_error(&l)),
                        (o, _) => o,
                    },
                    None => download_with_strategies(&env, &job, cookie, &cancel, &mut on_ev),
                };
                match out {
                    Outcome::Done(_) => n.send(Msg::Row(id, "완료".into())),
                    Outcome::Cancelled => {
                        paused = true;
                        n.send(Msg::Row(id, "일시정지".into()));
                        break;
                    }
                    Outcome::Failed(m) => {
                        n.send(Msg::Row(id, "실패".into()));
                        n.send(Msg::Detail(format!("다운로드 실패: {m}")));
                    }
                }
            }
            n.send(Msg::Finished { paused });
        });
    }

    fn delete_selected(&mut self) {
        let busy = self.running;
        if busy {
            return notice("다운로드 중", "다운로드 중에는 항목을 삭제할 수 없습니다.\n일시정지하거나 완료 후 삭제하세요.");
        }
        let sel = std::mem::take(&mut self.selected);
        self.items.retain(|i| !sel.contains(&i.id));
    }

    fn clear_all(&mut self) {
        if self.items.is_empty() { return; }
        if self.running {
            return notice("다운로드 중", "다운로드가 진행 중일 때는 전체 삭제할 수 없습니다.");
        }
        let ok = rfd::MessageDialog::new().set_title("전체 삭제").set_description("다운로드 목록을 모두 삭제할까요?")
            .set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes;
        if ok {
            self.items.clear();
            self.selected.clear();
        }
    }

    fn update_ytdlp(&mut self, ctx: &egui::Context) {
        let ok = rfd::MessageDialog::new().set_title("yt-dlp 업데이트")
            .set_description("yt-dlp 및 EJS 구성요소를 최신 버전(pre-release 포함)으로 업데이트합니다.\n\n실행:\npython -m pip install -U --pre \"yt-dlp[default]\"\n\n계속할까요?")
            .set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes;
        if !ok { return; }
        self.status = "yt-dlp 업데이트 중...".into();
        let n = self.notifier(ctx);
        std::thread::spawn(move || {
            let mut c = std::process::Command::new("python");
            c.args(["-m", "pip", "install", "-U", "--pre", "yt-dlp[default]"]);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
            match c.output() {
                Ok(o) if o.status.success() => n.send(Msg::Alert("업데이트 완료".into(), "yt-dlp 업데이트가 완료되었습니다.\n\n프로그램을 다시 실행하면 새 버전이 적용됩니다.".into())),
                Ok(o) => n.send(Msg::Alert("업데이트 실패".into(), friendly_error(&String::from_utf8_lossy(&o.stderr)))),
                Err(e) => n.send(Msg::Alert("업데이트 실패".into(), e.to_string())),
            }
            n.send(Msg::Detail("업데이트 작업 종료".into()));
        });
    }

    fn environment_check(&self) {
        let mut l = vec![];
        match &self.env {
            Some(e) => l.push(format!("yt-dlp: {} ({})", ytdlp_version(e).unwrap_or_default(), e.ytdlp.display())),
            None => l.push("yt-dlp: ❌ 미설치".into()),
        }
        let ff = self.env.as_ref().and_then(|e| e.ffmpeg_dir.clone());
        l.push(format!("FFmpeg: {}", ff.as_ref().map_or("❌ 없음".into(), |d| format!("✔ {}", d.display()))));
        l.push(format!("ffprobe: {}", if ff.is_some_and(|d| d.join("ffprobe.exe").is_file()) { "✔" } else { "⚠ 없음" }));
        l.push(format!("Deno: {}", if which("deno.exe").is_some() { "✔" } else { "⚠ 미설치 (YouTube 전체 지원에 권장)" }));
        l.push("\n권장 설치:\npython -m pip install -U --pre \"yt-dlp[default]\"".into());
        notice("환경 검사", &l.join("\n"));
    }

    fn sel_item(&mut self) -> Option<&mut Item> {
        let id = *self.selected.first()?;
        self.items.iter_mut().find(|i| i.id == id)
    }

    // ───────────────────────── UI ─────────────────────────
    fn ui_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 28.0), Sense::hover());
            ui.painter().rect_filled(r, 8.0, Color32::from_rgb(0xff, 0, 0));
            let c = r.center();
            ui.painter().add(egui::Shape::convex_polygon(
                vec![c + vec2(-4.0, -7.0), c + vec2(-4.0, 7.0), c + vec2(8.0, 0.0)], Color32::WHITE, Stroke::NONE));
            ui.label(RichText::new("YouTube").font(bold(22.0)).color(Color32::from_rgb(0xff, 0x4d, 0x58)));
            ui.label(RichText::new("Downloader").font(bold(22.0)).color(Color32::from_rgb(0x63, 0x70, 0xff)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("v{APP_VERSION}")).color(Color32::from_rgb(0x4e, 0x4e, 0x5b)));
            });
        });
        ui.add_space(4.0);
        egui::Frame::new().fill(Color32::from_rgb(0x29, 0x29, 0x32)).corner_radius(egui::CornerRadius::same(8))
            .inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("URL").color(MUTED));
                    let w = ui.available_width() - 90.0;
                    let r = ui.add(egui::TextEdit::singleline(&mut self.url).hint_text(PLACEHOLDER).desired_width(w).margin(vec2(8.0, 6.0)));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if btn(ui, "＋ 추가", true, true) || enter {
                        self.add_url(ctx);
                    }
                });
            });
    }

    fn ui_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("다운로드 목록").font(bold(15.0)).color(TEXT));
            ui.label(RichText::new(if self.items.is_empty() { "항목 없음".into() } else { format!("{}개", self.items.len()) }).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if btn(ui, "전체 삭제", false, true) { self.clear_all(); }
                if btn(ui, "선택 삭제", false, true) { self.delete_selected(); }
            });
        });
        let ctrl = ui.input(|i| i.modifiers.command);
        let click = ui.input(|i| i.pointer.primary_clicked()).then(|| ui.input(|i| i.pointer.interact_pos())).flatten();
        let mut clicked: Option<u64> = None;
        let mut mode_changed: Option<u64> = None;
        let h = ui.available_height();
        egui::Frame::new().fill(Color32::from_rgb(0x1e, 0x1e, 0x25)).inner_margin(Margin::same(6)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(h - 14.0).show(ui, |ui| {
                if self.items.is_empty() {
                    ui.add_space(80.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("YouTube URL을 붙여넣고\n＋ 추가 버튼을 눌러주세요").size(15.0).color(Color32::from_rgb(0x4c, 0x4e, 0x60)));
                    });
                }
                for (n, it) in self.items.iter_mut().enumerate() {
                    let sel = self.selected.contains(&it.id);
                    let r = egui::Frame::new().fill(if sel { CARD_SEL } else { CARD }).stroke(Stroke::new(1.0, LINE))
                        .corner_radius(egui::CornerRadius::same(6)).inner_margin(Margin::same(8)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{}", n + 1)).font(bold(12.0)).color(MUTED));
                                // 제목은 왼쪽 정렬, 나머지(상태/방식/시간)는 오른쪽 고정폭
                                let title_w = (ui.available_width() - 340.0).max(60.0);
                                ui.allocate_ui_with_layout(vec2(title_w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(&it.title).font(bold(13.0)).color(TEXT)).truncate());
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let sc = match it.status.as_str() {
                                        "완료" => GREEN,
                                        "실패" | "오류" => RED,
                                        "다운로드" => Color32::from_rgb(0x8f, 0x9b, 0xff),
                                        _ => MUTED,
                                    };
                                    ui.add_sized([78.0, 18.0], egui::Label::new(RichText::new(&it.status).color(sc)).truncate());
                                    let a = ui.radio_value(&mut it.mode, Mode::Video, "동영상").changed();
                                    let b = ui.radio_value(&mut it.mode, Mode::Mp3, "MP3").changed();
                                    if a || b { mode_changed = Some(it.id); }
                                    ui.add_sized([60.0, 18.0], egui::Label::new(RichText::new(&it.duration).color(MUTED)));
                                });
                            });
                            let (tr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 112.0), Sense::hover());
                            ui.painter().rect_filled(tr, 4.0, Color32::from_rgb(0x11, 0x11, 0x16));
                            match &it.thumb {
                                Some(t) => {
                                    let s = t.resolution_vec2();
                                    let k = (tr.height() / s.y).min(tr.width() / s.x);
                                    let rect = egui::Rect::from_center_size(tr.center(), s * k);
                                    ui.painter().image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    ui.painter().text(tr.center(), egui::Align2::CENTER_CENTER, "썸네일 불러오는 중...", FontId::proportional(12.0), Color32::from_rgb(0x5b, 0x5d, 0x6d));
                                }
                            }
                        });
                    if click.is_some_and(|p| r.response.rect.contains(p)) {
                        clicked = Some(it.id);
                    }
                    ui.add_space(4.0);
                }
            });
        });
        if let Some(id) = mode_changed.or(clicked) {
            if ctrl && mode_changed.is_none() {
                if let Some(p) = self.selected.iter().position(|s| *s == id) { self.selected.remove(p); } else { self.selected.push(id); }
            } else {
                self.selected = vec![id];
            }
        }
    }

    fn ui_right(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let sel_mode = self.sel_item().map(|i| i.mode).unwrap_or(Mode::Mp3);
            if let Some(it) = self.sel_item() {
                if sel_mode == Mode::Video {
                    section(ui, "동영상 화질");
                    for (l, v) in VIDEO_QUALITIES { ui.radio_value(&mut it.video_q, v.to_string(), format!("{l} ({v}P)")); }
                    ui.label(RichText::new("※ 해당 화질이 없으면 가능한\n   가장 높은 화질로 받습니다.").size(11.0).color(MUTED));
                } else {
                    section(ui, "음질 설정");
                    for (l, v) in MP3_QUALITIES { ui.radio_value(&mut it.mp3_q, v.to_string(), format!("{l} ({v} kbps)")); }
                }
            } else {
                section(ui, "음질 설정");
                ui.label(RichText::new("목록에서 항목을 선택하세요").color(MUTED));
            }
            section(ui, "저장 폴더");
            ui.label(RichText::new(self.out_dir.to_string_lossy()).size(11.0));
            if btn(ui, "▣  폴더 선택", false, true) {
                if let Some(d) = rfd::FileDialog::new().set_title("저장 폴더 선택").set_directory(&self.out_dir).pick_folder() {
                    self.out_dir = d;
                }
            }
            section(ui, "추가 옵션");
            ui.checkbox(&mut self.embed_thumb, "앨범 아트 삽입 (썸네일)");
            ui.checkbox(&mut self.embed_meta, "메타데이터 자동 삽입");
            section(ui, "403 / 로그인 자동 해결");
            ui.checkbox(&mut self.auto_cookie, RichText::new("403 발생 시 자동 재시도").color(GREEN));
            ui.label(RichText::new("자동 순서: 기본 → android → tv →\nChrome → Edge 쿠키").size(11.0).color(MUTED));
            ui.label(RichText::new("※ Chrome/Edge 실행 중이면 쿠키 읽기가\n   실패할 수 있습니다.").size(11.0).color(MUTED));
            section(ui, "수동 브라우저 쿠키");
            const BROWSERS: [&str; 3] = ["Chrome", "Edge", "Firefox"];
            egui::ComboBox::from_id_salt("browser").selected_text(BROWSERS[self.browser]).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
                for (i, b) in BROWSERS.iter().enumerate() { ui.selectable_value(&mut self.browser, i, *b); }
            });
            if btn(ui, "선택 브라우저로 재시도", false, true) {
                if self.running {
                    notice("다운로드 중", "현재 다운로드가 끝난 후 다시 시도하세요.");
                } else if self.selected.len() != 1 {
                    notice("선택 필요", "재시도할 영상 하나를 선택하세요.");
                } else {
                    let st = Strategy { name: "수동", browser: Some(["chrome", "edge", "firefox"][self.browser]), player_client: PLAYER_CLIENT_STRATEGIES[3] };
                    let id = self.selected[0];
                    self.start(ctx, Some(id), Some(st));
                }
            }
            section(ui, "yt-dlp");
            if btn(ui, "↻ yt-dlp 최신버전 업데이트", false, true) { self.update_ytdlp(ctx); }
            if btn(ui, "✔ 환경 검사", false, true) { self.environment_check(); }
        });
    }

    fn ui_bottom(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new(&self.cur_title).size(12.0).color(Color32::from_rgb(0xa6, 0xa8, 0xb4)));
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
        ui.painter().rect_filled(r, 4.0, Color32::from_rgb(0x2b, 0x2b, 0x35));
        let mut f = r;
        f.set_right(r.left() + r.width() * (self.pct as f32 / 100.0).clamp(0.0, 1.0));
        ui.painter().rect_filled(f, 4.0, ACCENT);
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.status).size(12.0).color(Color32::from_rgb(0x88, 0x8a, 0x97)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if btn(ui, "Ⅱ  일시정지", false, self.running && !self.cancel.load(Ordering::SeqCst)) {
                    self.cancel.store(true, Ordering::SeqCst);
                    self.status = "일시정지 요청 중...".into();
                }
                let label = if self.paused { "▶  다운로드 재개" } else { "▶  다운로드 시작" };
                if btn(ui, label, true, !self.running) {
                    self.start(ctx, None, None);
                }
            });
        });
    }
}

impl eframe::App for App {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events(&ctx);

        if ctx.input(|i| i.viewport().close_requested()) && self.running {
            let ok = rfd::MessageDialog::new().set_title("종료")
                .set_description("다운로드가 진행 중입니다.\n종료하면 현재 작업을 중단합니다.\n\n종료할까요?")
                .set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes;
            if ok {
                self.cancel.store(true, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(400)); // yt-dlp 프로세스 정리 대기
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }

        egui::Frame::NONE.inner_margin(Margin::same(16)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            self.ui_header(ui, &ctx);
            let body_h = (ui.available_height() - 82.0).max(200.0);
            ui.horizontal_top(|ui| {
                let total = ui.available_width();
                let right_w = 250.0;
                ui.allocate_ui_with_layout(vec2(total - right_w - 14.0, body_h), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_size(vec2(total - right_w - 14.0, body_h));
                    self.ui_list(ui);
                });
                ui.allocate_ui_with_layout(vec2(right_w, body_h), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_size(vec2(right_w, body_h));
                    ui.set_max_width(right_w);
                    self.ui_right(ui, &ctx);
                });
            });
            self.ui_bottom(ui, &ctx);
        });
    }
}

fn fetch_thumb(url: &str) -> Option<egui::ColorImage> {
    let bytes = reqwest::blocking::get(url).ok()?.bytes().ok()?;
    let img = image::load_from_memory(&bytes).ok()?.thumbnail(380, 220).into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

/// 창 아이콘 (youtube.ico). 디코딩 실패 시 기본 아이콘.
fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../youtube.ico")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width, height })
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default().with_title(format!("{APP_TITLE} v{APP_VERSION}")).with_inner_size([1100.0, 780.0]).with_min_inner_size([950.0, 680.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(APP_TITLE, options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}