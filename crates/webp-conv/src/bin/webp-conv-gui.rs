//! WEBP 변환기 GUI — "Convert WEBP Files" 카드형 디자인 (THREADS / VIP / Comment 제외).
//!
//! 스레딩: 변환은 작업 스레드에서 하고 UI 는 건드리지 않는다. 스레드는 `Event` 를 채널로 보내고
//! `App::handle_events` 가 매 프레임 UI 스레드에서 처리한다.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontFamily, FontId, Margin, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, vec2,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use webp_conv::converter::{FORMATS, collect_webp, convert_one};
use webp_conv::sound;

const TITLE: &str = "WEBP Converter";

const BG: Color32 = Color32::from_rgb(0xF2, 0xF6, 0xFD);
const CARD_BORDER: Color32 = Color32::from_rgb(0xE3, 0xE8, 0xF1);
const LINE: Color32 = Color32::from_rgb(0xEC, 0xEF, 0xF5);
const BLUE1: Color32 = Color32::from_rgb(0x1F, 0xA9, 0xF2);
const BLUE2: Color32 = Color32::from_rgb(0x2F, 0x66, 0xEA);
const BLUE_TXT: Color32 = Color32::from_rgb(0x1E, 0x7F, 0xD8);
const CYAN: Color32 = Color32::from_rgb(0x1A, 0xA5, 0xD6);
const DARK: Color32 = Color32::from_rgb(0x1B, 0x23, 0x33);
const GRAY: Color32 = Color32::from_rgb(0x6B, 0x72, 0x80);
const GRAY_LIGHT: Color32 = Color32::from_rgb(0x9A, 0xA1, 0xAF);
const GREEN: Color32 = Color32::from_rgb(0x1F, 0x9A, 0x4B);
const RED: Color32 = Color32::from_rgb(0xE5, 0x48, 0x4D);

const ROW_H: f32 = 50.0;
const LIST_HEAD_H: f32 = 40.0;
const LIST_FOOT_H: f32 = 34.0;
const BOTTOM_H: f32 = 120.0;

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
fn reg(size: f32) -> FontId {
    FontId::proportional(size)
}

fn setup_fonts(ctx: &egui::Context) {
    // 맑은 고딕 기본(+Bold) + 일본어/기호 대체 글꼴
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        ("malgun", r"C:\Windows\Fonts\malgun.ttf"),
        ("malgunbd", r"C:\Windows\Fonts\malgunbd.ttf"),
        ("seguisym", r"C:\Windows\Fonts\seguisym.ttf"),
        ("yugoth", r"C:\Windows\Fonts\YuGothM.ttc"),
        ("msgothic", r"C:\Windows\Fonts\msgothic.ttc"),
    ];
    let mut loaded = Vec::new();
    for (name, path) in candidates {
        let Ok(bytes) = std::fs::read(path) else { continue };
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        loaded.push(name);
    }
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    for n in loaded.iter().filter(|n| **n != "malgunbd") {
        if *n == "malgun" {
            prop.insert(0, (*n).into());
        } else {
            prop.push((*n).into());
        }
    }
    let mut bold_list: Vec<String> = Vec::new();
    if loaded.contains(&"malgunbd") {
        bold_list.push("malgunbd".into());
    }
    bold_list.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("bold".into()), bold_list);
    ctx.set_fonts(fonts);
}

fn setup_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.style_mut_of(egui::Theme::Light, |s| {
        let mut v = egui::Visuals::light();
        v.panel_fill = BG;
        v.window_fill = Color32::WHITE;
        v.extreme_bg_color = Color32::WHITE;
        v.override_text_color = Some(DARK);
        v.selection.bg_fill = Color32::from_rgb(0x2F, 0x80, 0xED);
        let r = egui::CornerRadius::same(6);
        let w = &mut v.widgets;
        for (st, fill, border) in [
            (&mut w.inactive, Color32::WHITE, Color32::from_rgb(0xD1, 0xD8, 0xE6)),
            (&mut w.hovered, Color32::from_rgb(0xF4, 0xF8, 0xFE), BLUE1),
            (&mut w.active, Color32::from_rgb(0xE6, 0xF1, 0xFD), BLUE2),
        ] {
            st.weak_bg_fill = fill;
            st.bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, border);
            st.corner_radius = r;
        }
        s.visuals = v;
        s.spacing.item_spacing = vec2(8.0, 12.0);
        if let Some(f) = s.text_styles.get_mut(&egui::TextStyle::Body) {
            f.size = 13.0;
        }
    });
}

// ───────────────────────── 그리기 도우미 ─────────────────────────

/// 둥근 모서리를 가진 가로 그라데이션 사각형.
fn gradient_rounded(p: &egui::Painter, rect: Rect, r: f32, c1: Color32, c2: Color32) {
    let mut mesh = egui::Mesh::default();
    let (w, step) = (rect.width(), 2.0);
    let n = (w / step).ceil() as i32;
    let inset = |x: f32| {
        let d = (rect.left() + r - x).max(x - (rect.right() - r)).max(0.0);
        if d > 0.0 { r - (r * r - d * d).max(0.0).sqrt() } else { 0.0 }
    };
    for k in 0..n {
        let x0 = rect.left() + k as f32 * step;
        let x1 = (x0 + step).min(rect.right());
        let (i0, i1) = (inset(x0), inset(x1));
        let col = |x: f32| c1.lerp_to_gamma(c2, ((x - rect.left()) / w).clamp(0.0, 1.0));
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(Pos2::new(x0, rect.top() + i0), col(x0));
        mesh.colored_vertex(Pos2::new(x1, rect.top() + i1), col(x1));
        mesh.colored_vertex(Pos2::new(x1, rect.bottom() - i1), col(x1));
        mesh.colored_vertex(Pos2::new(x0, rect.bottom() - i0), col(x0));
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    p.add(Shape::mesh(mesh));
}

fn card(p: &egui::Painter, rect: Rect) {
    p.rect_filled(rect, 12.0, Color32::WHITE);
    p.rect_stroke(rect, 12.0, Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);
}

#[derive(Clone, Copy)]
enum Icon {
    Plus,
    Cross,
    Folder,
    Trash,
    Image,
}

fn draw_icon(p: &egui::Painter, icon: Icon, c: Pos2, col: Color32) {
    let st = Stroke::new(1.6, col);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([c + vec2(a.0, a.1), c + vec2(b.0, b.1)], st);
    };
    match icon {
        Icon::Plus => {
            line((-6.0, 0.0), (6.0, 0.0));
            line((0.0, -6.0), (0.0, 6.0));
        }
        Icon::Cross => {
            line((-5.0, -5.0), (5.0, 5.0));
            line((-5.0, 5.0), (5.0, -5.0));
        }
        Icon::Folder => {
            p.rect_stroke(Rect::from_center_size(c + vec2(0.0, 1.5), vec2(15.0, 10.5)), 2.0, st, StrokeKind::Middle);
            line((-7.5, -3.8), (-2.0, -3.8));
            line((-2.0, -3.8), (-0.5, -6.0));
            line((-7.5, -6.0), (-0.5, -6.0));
        }
        Icon::Trash => {
            line((-6.0, -4.5), (6.0, -4.5));
            line((-2.0, -4.5), (-2.0, -6.5));
            line((2.0, -4.5), (2.0, -6.5));
            line((-2.0, -6.5), (2.0, -6.5));
            p.rect_stroke(Rect::from_center_size(c + vec2(0.0, 2.0), vec2(10.0, 10.0)), 1.5, st, StrokeKind::Middle);
        }
        Icon::Image => {
            p.rect_stroke(Rect::from_center_size(c, vec2(15.0, 13.0)), 2.5, st, StrokeKind::Middle);
            p.circle_stroke(c + vec2(-2.8, -2.2), 1.6, Stroke::new(1.3, col));
            p.add(Shape::line(
                vec![c + vec2(-7.0, 4.5), c + vec2(-2.0, 0.5), c + vec2(1.0, 3.0), c + vec2(3.0, 1.5), c + vec2(7.0, 5.0)],
                Stroke::new(1.3, col),
            ));
        }
    }
}

/// 가운데 정렬된 알약. 그린 영역을 돌려준다.
fn pill(p: &egui::Painter, center: Pos2, text: &str, fg: Color32, bg: Color32, dot: bool, size: f32) -> Rect {
    let g = p.layout_no_wrap(text.to_string(), bold(size), fg);
    let w = g.size().x + 20.0 + if dot { 12.0 } else { 0.0 };
    let rect = Rect::from_center_size(center, vec2(w, size + 11.0));
    p.rect_filled(rect, rect.height() / 2.0, bg);
    let mut x = rect.left() + 10.0;
    if dot {
        p.circle_filled(Pos2::new(x + 2.5, center.y), 2.5, fg);
        x += 12.0;
    }
    p.galley(Pos2::new(x, center.y - g.size().y / 2.0), g, fg);
    rect
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Primary,
    Outline,
    Subtle,
}

/// 지정한 영역에 버튼을 그리고 클릭 여부를 돌려준다.
fn button(ui: &mut egui::Ui, rect: Rect, kind: Kind, label: &str, icon: Option<Icon>, enabled: bool) -> bool {
    let id = ui.scope_id().with(("btn", label, rect.min.x as i32, rect.min.y as i32));
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && resp.hovered();
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let r = 9.0;
    let fg = match (kind, enabled) {
        (Kind::Primary, true) => Color32::WHITE,
        (Kind::Primary, false) => Color32::from_rgb(0xF4, 0xF6, 0xFA),
        (Kind::Outline, true) => Color32::from_rgb(0x12, 0x6E, 0x96),
        (Kind::Subtle, true) => Color32::from_rgb(0x37, 0x3F, 0x4E),
        (_, false) => Color32::from_rgb(0xB4, 0xBB, 0xC8),
    };
    match kind {
        Kind::Primary if enabled => {
            let (a, b) = if resp.is_pointer_button_down_on() {
                (BLUE1.gamma_multiply(0.85), BLUE2.gamma_multiply(0.85))
            } else {
                (BLUE1, BLUE2)
            };
            gradient_rounded(p, rect, r, a, b);
        }
        Kind::Primary => {
            p.rect_filled(rect, r, Color32::from_rgb(0xB8, 0xC1, 0xD2));
        }
        Kind::Outline => {
            p.rect_filled(rect, r, if hot { Color32::from_rgb(0xEE, 0xF9, 0xFD) } else { Color32::WHITE });
            let c = if enabled { CYAN } else { Color32::from_rgb(0xC9, 0xE6, 0xF0) };
            p.rect_stroke(rect, r, Stroke::new(1.3, c), StrokeKind::Inside);
        }
        Kind::Subtle => {
            let fill = if hot { Color32::from_rgb(0xEB, 0xEE, 0xF4) } else { Color32::from_rgb(0xF4, 0xF5, 0xF8) };
            p.rect_filled(rect, r, fill);
            p.rect_stroke(rect, r, Stroke::new(1.0, Color32::from_rgb(0xE2, 0xE5, 0xEC)), StrokeKind::Inside);
        }
    }
    let g = p.layout_no_wrap(label.to_string(), bold(13.5), fg);
    let icon_w = if icon.is_some() { 24.0 } else { 0.0 };
    let total = icon_w + g.size().x;
    let x0 = rect.center().x - total / 2.0;
    if let Some(ic) = icon {
        draw_icon(p, ic, Pos2::new(x0 + 8.0, rect.center().y), fg);
    }
    p.galley(Pos2::new(x0 + icon_w, rect.center().y - g.size().y / 2.0), g, fg);
    enabled && resp.clicked()
}

fn small_caps(p: &egui::Painter, pos: Pos2, text: &str) {
    p.text(pos, Align2::LEFT_CENTER, text, bold(11.0), GRAY);
}

fn quality_slider(ui: &mut egui::Ui, value: &mut u8, enabled: bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(200.0, 22.0), Sense::click_and_drag());
    let (l, rr) = (rect.left() + 9.0, rect.right() - 9.0);
    if enabled && (resp.dragged() || resp.clicked()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - l) / (rr - l)).clamp(0.0, 1.0);
            *value = (1.0 + t * 99.0).round() as u8;
        }
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let t = (*value as f32 - 1.0) / 99.0;
    let hx = l + t * (rr - l);
    let cy = rect.center().y;
    let p = ui.painter();
    let (c_fill, c_rail) = if enabled {
        (BLUE1.lerp_to_gamma(BLUE2, t), Color32::from_rgb(0xD6, 0xDE, 0xEE))
    } else {
        (Color32::from_rgb(0xB8, 0xC1, 0xD2), Color32::from_rgb(0xE6, 0xE9, 0xF0))
    };
    p.rect_filled(Rect::from_min_max(Pos2::new(l, cy - 2.0), Pos2::new(rr, cy + 2.0)), 2.0, c_rail);
    p.rect_filled(Rect::from_min_max(Pos2::new(l, cy - 2.0), Pos2::new(hx, cy + 2.0)), 2.0, c_fill);
    let h = Rect::from_center_size(Pos2::new(hx, cy), vec2(15.0, 15.0));
    p.rect_filled(h, 4.0, Color32::WHITE);
    p.rect_stroke(h, 4.0, Stroke::new(2.0, c_fill), StrokeKind::Inside);
}

/// 변환 중 표시용 회전 링.
fn spinner(p: &egui::Painter, c: Pos2, time: f64) {
    p.circle_stroke(c, 11.0, Stroke::new(3.0, Color32::from_rgb(0xDD, 0xE6, 0xFA)));
    let a0 = (time * 4.5) as f32;
    let pts: Vec<Pos2> = (0..=16)
        .map(|i| {
            let a = a0 + i as f32 / 16.0 * 4.2;
            c + vec2(a.cos(), a.sin()) * 11.0
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(3.0, BLUE2)));
}

fn format_size(b: u64) -> String {
    let b = b as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.2} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.2} KB", b / 1024.0)
    }
}

fn disp(fmt: &str) -> &str {
    match fmt {
        "JPEG" => "JPG",
        "JPEG XL" => "JXL",
        x => x,
    }
}

/// ~/Downloads/png_1 처럼 아직 없는 폴더 이름을 고른다.
fn default_out(fmt: &str) -> String {
    let base = dirs::home_dir().unwrap_or_default().join("Downloads");
    let name = fmt.to_lowercase().replace(' ', "_"); // "JPEG XL" → jpeg_xl
    let mut n = 1;
    while base.join(format!("{name}_{n}")).exists() {
        n += 1;
    }
    base.join(format!("{name}_{n}")).display().to_string()
}

fn reveal(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
}

// ───────────────────────── 앱 ─────────────────────────

enum Event {
    Start(usize),
    Done(usize, PathBuf),
    Fail(usize, String),
    Finish,
}

enum St {
    Queued,
    Running,
    Done(PathBuf),
    Failed(String),
}

struct Row {
    src: PathBuf,
    size: u64,
    st: St,
}

struct App {
    rows: Vec<Row>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    running: bool,
    done: bool,
    out_auto: bool, // 저장 경로를 사용자가 바꾸지 않았으면 형식에 따라 갱신
    fmt: String,
    out: String,
    quality: u8,
    auto_open: bool,
    scroll_to: Option<usize>,
    list_off: f32, // 목록의 현재 스크롤 위치
    notice: Option<String>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_theme(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = Self {
            rows: Vec::new(),
            tx,
            rx,
            running: false,
            done: false,
            out_auto: true,
            fmt: "JPEG".into(),
            out: default_out("JPEG"),
            quality: 100,
            auto_open: true,
            scroll_to: None,
            list_off: 0.0,
            notice: None,
        };
        // 명령줄 인자(파일/폴더, "연결 프로그램"·드래그로 exe 에 놓기)로 목록을 미리 채운다.
        let mut files = Vec::new();
        for p in std::env::args_os().skip(1).map(PathBuf::from) {
            if p.is_dir() {
                files.extend(collect_webp(&p).unwrap_or_default());
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("webp")) {
                files.push(p);
            }
        }
        app.add_files(files);
        app
    }

    fn add_files(&mut self, files: Vec<PathBuf>) {
        for p in files {
            if self.rows.iter().any(|r| r.src == p) {
                continue;
            }
            let size = std::fs::metadata(&p).map_or(0, |m| m.len());
            self.rows.push(Row { src: p, size, st: St::Queued });
        }
        if self.done {
            for r in &mut self.rows {
                r.st = St::Queued;
            }
        }
        self.done = false;
    }

    fn pick_folder(&mut self) {
        let Some(d) = rfd::FileDialog::new().set_title("Select folder with WebP files").pick_folder() else {
            return;
        };
        let files = collect_webp(&d).unwrap_or_default();
        if files.is_empty() {
            self.notice = Some("선택한 폴더에 webp 파일이 없습니다.".into());
            return;
        }
        self.add_files(files);
    }

    fn pick_files(&mut self) {
        if let Some(fs) = rfd::FileDialog::new()
            .set_title("Select WebP images")
            .add_filter("WEBP", &["webp"])
            .pick_files()
        {
            self.add_files(fs);
        }
    }

    fn pick_out(&mut self) {
        let mut dlg = rfd::FileDialog::new().set_title("Output folder");
        let cur = self.out.trim();
        if !cur.is_empty() && Path::new(cur).is_dir() {
            dlg = dlg.set_directory(cur);
        }
        if let Some(d) = dlg.pick_folder() {
            self.out_auto = false;
            self.out = d.display().to_string();
        }
    }

    fn open_out(&mut self) {
        let out = self.out.trim();
        if !out.is_empty() && Path::new(out).is_dir() {
            let _ = std::process::Command::new("explorer").arg(out).spawn();
        } else {
            self.notice = Some("저장 폴더가 아직 없습니다. 변환하면 만들어집니다.".into());
        }
    }

    fn reset(&mut self) {
        if !self.running {
            self.rows.clear();
            self.done = false;
        }
    }

    /// 창에 끌어다 놓은 파일/폴더 추가.
    fn handle_drop(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() || self.running {
            return;
        }
        let mut files = Vec::new();
        for p in dropped {
            if p.is_dir() {
                files.extend(collect_webp(&p).unwrap_or_default());
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("webp")) {
                files.push(p);
            }
        }
        if files.is_empty() {
            self.notice = Some("webp 파일이 없습니다.".into());
        } else {
            self.add_files(files);
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.running || self.done {
            return;
        }
        if self.rows.is_empty() {
            self.notice = Some("먼저 폴더 또는 파일을 추가하세요.".into());
            return;
        }
        let out = self.out.trim().to_string();
        if out.is_empty() {
            self.notice = Some("저장 폴더를 지정하세요.".into());
            return;
        }
        self.running = true;
        for r in &mut self.rows {
            r.st = St::Queued;
        }
        let files: Vec<PathBuf> = self.rows.iter().map(|r| r.src.clone()).collect();
        let (fmt, quality, tx, ctx) = (self.fmt.clone(), self.quality, self.tx.clone(), ctx.clone());
        // 여러 파일을 동시에 변환한다 (CPU 코어 수만큼, 최대 8). 각 스레드가 다음 번호를 가져가는 방식.
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8).min(files.len());
        std::thread::spawn(move || {
            let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let files = Arc::new(files);
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let (next, files, tx, ctx, fmt, out) =
                        (next.clone(), files.clone(), tx.clone(), ctx.clone(), fmt.clone(), out.clone());
                    std::thread::spawn(move || {
                        let send = |e: Event| {
                            let _ = tx.send(e);
                            ctx.request_repaint();
                        };
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let Some(src) = files.get(i) else { break };
                            send(Event::Start(i));
                            match convert_one(src, Path::new(&out), &fmt, quality) {
                                Ok(dst) => send(Event::Done(i, dst)),
                                Err(e) => send(Event::Fail(i, e)), // 한 파일 실패가 전체를 막지 않게
                            }
                        }
                    })
                })
                .collect();
            for h in handles {
                let _ = h.join();
            }
            let _ = tx.send(Event::Finish);
            ctx.request_repaint();
        });
    }
    fn handle_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Start(i) => {
                    self.set_row(i, St::Running);
                    self.scroll_to = Some(i); // 변환 중인 파일이 보이도록 목록을 따라 스크롤
                }
                Event::Done(i, dst) => self.set_row(i, St::Done(dst)),
                Event::Fail(i, msg) => self.set_row(i, St::Failed(msg)),
                Event::Finish => {
                    self.running = false;
                    self.done = true; // Clear All 이나 파일 추가 후 다시 시작
                    sound::play_done();
                    let ok = self.rows.iter().any(|r| matches!(r.st, St::Done(_)));
                    if self.auto_open && ok {
                        self.open_out();
                    }
                }
            }
        }
    }

    fn set_row(&mut self, i: usize, st: St) {
        if let Some(r) = self.rows.get_mut(i) {
            r.st = st;
        }
    }

    // ───────── 화면 ─────────

    fn ui_header(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
        let p = ui.painter();
        p.text(rect.left_top(), Align2::LEFT_TOP, "Convert WEBP Files", bold(24.0), DARK);
        p.text(
            rect.left_top() + vec2(0.0, 33.0),
            Align2::LEFT_TOP,
            "Batch convert webp images to PNG, JPG or JPEG XL in seconds.",
            reg(13.0),
            GRAY,
        );
        let total: u64 = self.rows.iter().map(|r| r.size).sum();
        let text = format!("{} files • {}", self.rows.len(), format_size(total));
        let g = p.layout_no_wrap(text, bold(13.0), DARK);
        let b = Rect::from_min_size(
            Pos2::new(rect.right() - g.size().x - 36.0, rect.top() + 4.0),
            vec2(g.size().x + 36.0, 34.0),
        );
        p.rect_filled(b, 9.0, Color32::WHITE);
        p.rect_stroke(b, 9.0, Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);
        // 파일 아이콘 (겹친 두 장)
        let ic = Pos2::new(b.left() + 17.0, b.center().y);
        let st = Stroke::new(1.4, BLUE_TXT);
        p.rect_stroke(Rect::from_center_size(ic + vec2(1.5, 1.5), vec2(8.0, 10.0)), 1.5, st, StrokeKind::Middle);
        p.rect_stroke(Rect::from_center_size(ic + vec2(-1.5, -1.5), vec2(8.0, 10.0)), 1.5, st, StrokeKind::Middle);
        p.galley(Pos2::new(b.left() + 30.0, b.center().y - g.size().y / 2.0), g, DARK);
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 66.0), Sense::hover());
        card(ui.painter(), rect);
        let idle = !self.running;
        let y = rect.center().y - 20.0;
        let mut x = rect.left() + 14.0;
        let mut btn = |ui: &mut egui::Ui, w: f32, kind, label, icon, en| {
            let r = Rect::from_min_size(Pos2::new(x, y), vec2(w, 40.0));
            x += w + 10.0;
            button(ui, r, kind, label, Some(icon), en)
        };
        if btn(ui, 120.0, Kind::Primary, "Add Files", Icon::Plus, idle) {
            self.pick_files();
        }
        if btn(ui, 128.0, Kind::Outline, "Add Folder", Icon::Folder, idle) {
            self.pick_folder();
        }
        if btn(ui, 118.0, Kind::Subtle, "Clear All", Icon::Cross, idle) {
            self.reset();
        }
        let hint = "Drag and drop webp files anywhere in the window to add them to the conversion queue";
        let g = ui.painter().layout_no_wrap(hint.to_string(), reg(12.5), GRAY);
        if rect.right() - 18.0 - g.size().x > x + 10.0 {
            ui.painter().galley(Pos2::new(rect.right() - 18.0 - g.size().x, rect.center().y - g.size().y / 2.0), g, GRAY);
        }
    }

    fn ui_list(&mut self, ui: &mut egui::Ui, height: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        card(ui.painter(), rect);
        let w = rect.width();

        // 머리글
        let hy = rect.top() + LIST_HEAD_H / 2.0;
        {
            let p = ui.painter();
            p.text(Pos2::new(rect.left() + 58.0, hy), Align2::LEFT_CENTER, "FILE NAME", bold(11.0), GRAY_LIGHT);
            for (f, t) in [(0.44, "SIZE"), (0.565, "FORMAT"), (0.70, "STATUS")] {
                p.text(Pos2::new(rect.left() + w * f, hy), Align2::CENTER_CENTER, t, bold(11.0), GRAY_LIGHT);
            }
            p.text(Pos2::new(rect.right() - 20.0, hy), Align2::RIGHT_CENTER, "ACTIONS", bold(11.0), GRAY_LIGHT);
            let ly = rect.top() + LIST_HEAD_H;
            p.line_segment([Pos2::new(rect.left() + 1.0, ly), Pos2::new(rect.right() - 1.0, ly)], Stroke::new(1.0, LINE));
        }

        // 바닥글
        let foot = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - LIST_FOOT_H), rect.right_bottom());
        let ok = self.rows.iter().filter(|r| matches!(r.st, St::Done(_))).count();
        let fail = self.rows.iter().filter(|r| matches!(r.st, St::Failed(_))).count();
        let n = self.rows.len();
        let foot_text = if self.running {
            let cur = self.rows.iter().filter(|r| !matches!(r.st, St::Queued)).count();
            format!("Converting {cur}/{n}")
        } else if self.done {
            format!("Total: {n}    Success: {ok}    Failed: {fail}")
        } else {
            format!("{n} files in queue")
        };
        ui.painter().line_segment([foot.left_top() + vec2(1.0, 0.0), foot.right_top() - vec2(1.0, 0.0)], Stroke::new(1.0, LINE));
        ui.painter().text(foot.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, foot_text, reg(12.0), GRAY);

        // 본문
        let body = Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, rect.top() + LIST_HEAD_H + 1.0),
            Pos2::new(rect.right() - 1.0, foot.top() - 1.0),
        );
        if n == 0 {
            ui.painter().text(body.center(), Align2::CENTER_CENTER, "Drop WebP files here, or use Add Files / Add Folder", reg(13.5), GRAY_LIGHT);
            return;
        }
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
        child.set_clip_rect(body);
        let mut area = egui::ScrollArea::vertical().id_salt("list").auto_shrink(false).max_height(body.height());
        if let Some(i) = self.scroll_to.take() {
            let (cur, top) = (self.list_off, i as f32 * ROW_H);
            if top < cur {
                area = area.vertical_scroll_offset(top);
            } else if top + ROW_H > cur + body.height() {
                area = area.vertical_scroll_offset(top + ROW_H - body.height());
            }
        }
        let (running, fmt_name) = (self.running, disp(&self.fmt).to_string());
        let time = ui.input(|i| i.time);
        let mut remove: Option<usize> = None;
        let rows = &self.rows;
        let out = area.show_rows(&mut child, ROW_H, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let row = &rows[i];
                let (rr, resp) = ui.allocate_exact_size(vec2(body.width(), ROW_H), Sense::hover());
                let cy = rr.center().y;
                let p = ui.painter().clone();
                if resp.hovered() {
                    p.rect_filled(rr, 0.0, Color32::from_rgb(0xF8, 0xFA, 0xFD));
                }
                p.line_segment([rr.left_bottom(), rr.right_bottom()], Stroke::new(1.0, LINE));
                // 아이콘
                let ib = Rect::from_center_size(Pos2::new(rr.left() + 34.0, cy), vec2(34.0, 34.0));
                p.rect_filled(ib, 8.0, Color32::from_rgb(0xD9, 0xF7, 0xEE));
                draw_icon(&p, Icon::Image, ib.center(), Color32::from_rgb(0x14, 0x9B, 0x80));
                // 이름 / 경로
                let name = row.src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let clip = Rect::from_min_max(Pos2::new(rr.left() + 58.0, rr.top()), Pos2::new(rr.left() + w_frac(body.width(), 0.44) - 60.0, rr.bottom()));
                let pc = p.with_clip_rect(clip);
                pc.text(Pos2::new(rr.left() + 58.0, cy - 9.0), Align2::LEFT_CENTER, name, bold(14.0), DARK);
                pc.text(Pos2::new(rr.left() + 58.0, cy + 9.0), Align2::LEFT_CENTER, row.src.display().to_string(), reg(11.5), GRAY);
                // 크기
                p.text(Pos2::new(rr.left() + w_frac(body.width(), 0.44), cy), Align2::CENTER_CENTER, format_size(row.size), reg(13.0), Color32::from_rgb(0x37, 0x3F, 0x4E));
                // 형식
                let fx = rr.left() + w_frac(body.width(), 0.565);
                p.text(Pos2::new(fx, cy), Align2::CENTER_CENTER, "→", reg(12.0), GRAY_LIGHT);
                pill(&p, Pos2::new(fx - 34.0, cy), "WEBP", Color32::from_rgb(0x55, 0x5B, 0x68), Color32::from_rgb(0xEE, 0xEF, 0xF3), false, 11.0);
                pill(&p, Pos2::new(fx + 34.0, cy), &fmt_name, BLUE_TXT, Color32::from_rgb(0xDC, 0xEE, 0xFB), false, 11.0);
                // 상태
                let sc = Pos2::new(rr.left() + w_frac(body.width(), 0.70), cy);
                let sr = match &row.st {
                    St::Queued => pill(&p, sc, "Queued", GRAY, Color32::from_rgb(0xEE, 0xEF, 0xF3), true, 12.0),
                    St::Running => {
                        spinner(&p, sc, time);
                        Rect::from_center_size(sc, vec2(26.0, 26.0))
                    }
                    St::Done(_) => pill(&p, sc, "Done", GREEN, Color32::from_rgb(0xDD, 0xF5, 0xE5), true, 12.0),
                    St::Failed(_) => pill(&p, sc, "Failed", RED, Color32::from_rgb(0xFD, 0xE4, 0xE4), true, 12.0),
                };
                let tip = match &row.st {
                    St::Done(d) => Some(d.display().to_string()),
                    St::Failed(m) => Some(m.clone()),
                    _ => None,
                };
                if let Some(t) = tip {
                    ui.interact(sr, ui.scope_id().with(("st", i)), Sense::hover()).on_hover_text(t);
                }
                // 동작: 폴더 열기(완료) / 삭제(대기 중에만)
                let mut ax = rr.right() - 20.0;
                if !running {
                    let del = Rect::from_min_size(Pos2::new(ax - 28.0, cy - 14.0), vec2(28.0, 28.0));
                    ax -= 36.0;
                    let r = ui.interact(del, ui.scope_id().with(("del", i)), Sense::click());
                    let hot = r.hovered();
                    p.rect_filled(del, 7.0, if hot { Color32::from_rgb(0xFB, 0xDC, 0xDC) } else { Color32::from_rgb(0xFD, 0xEE, 0xEE) });
                    p.rect_stroke(del, 7.0, Stroke::new(1.0, Color32::from_rgb(0xF6, 0xC9, 0xC9)), StrokeKind::Inside);
                    draw_icon(&p, Icon::Trash, del.center(), RED);
                    if hot {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        remove = Some(i);
                    }
                }
                if let St::Done(d) = &row.st {
                    let ob = Rect::from_min_size(Pos2::new(ax - 28.0, cy - 14.0), vec2(28.0, 28.0));
                    let r = ui.interact(ob, ui.scope_id().with(("open", i)), Sense::click());
                    let hot = r.hovered();
                    p.rect_filled(ob, 7.0, if hot { Color32::from_rgb(0xD6, 0xEC, 0xFB) } else { Color32::from_rgb(0xE6, 0xF4, 0xFD) });
                    p.rect_stroke(ob, 7.0, Stroke::new(1.0, Color32::from_rgb(0xBF, 0xE3, 0xF7)), StrokeKind::Inside);
                    draw_icon(&p, Icon::Folder, ob.center(), Color32::from_rgb(0x1E, 0x88, 0xD0));
                    if hot {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        reveal(d);
                    }
                }
            }
        });
        self.list_off = out.state.clamped_offset().y;
        if let Some(i) = remove {
            self.rows.remove(i);
        }
    }

    fn ui_bottom(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BOTTOM_H), Sense::hover());
        card(ui.painter(), rect);
        let idle = !self.running;
        let y0 = rect.top() + 12.0;
        let x0 = rect.left() + 18.0;

        // OUTPUT FORMAT (분할 버튼)
        small_caps(ui.painter(), Pos2::new(x0, y0 + 2.0), "OUTPUT FORMAT");
        let seg_w = 3.0 * 70.0 + 2.0 * 4.0 + 8.0;
        let seg = Rect::from_min_size(Pos2::new(x0, y0 + 14.0), vec2(seg_w, 40.0));
        ui.painter().rect_filled(seg, 10.0, Color32::from_rgb(0xF2, 0xF5, 0xFB));
        ui.painter().rect_stroke(seg, 10.0, Stroke::new(1.0, CARD_BORDER), StrokeKind::Inside);
        for (k, (name, _)) in FORMATS.iter().enumerate() {
            let r = Rect::from_min_size(seg.min + vec2(4.0 + k as f32 * 74.0, 4.0), vec2(70.0, 32.0));
            let sel = self.fmt == *name;
            let id = ui.scope_id().with(("seg", k));
            let resp = ui.interact(r, id, if idle { Sense::click() } else { Sense::hover() });
            let fade = |c: Color32| if idle { c } else { c.gamma_multiply(0.55) };
            if sel {
                gradient_rounded(ui.painter(), r, 8.0, fade(BLUE1), fade(BLUE2));
            } else {
                let hot = idle && resp.hovered();
                ui.painter().rect_filled(r, 8.0, if hot { Color32::from_rgb(0xEA, 0xF3, 0xFD) } else { fade(Color32::WHITE) });
            }
            if idle && resp.hovered() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            let fg = if sel { Color32::WHITE } else { fade(Color32::from_rgb(0x37, 0x3F, 0x4E)) };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, disp(name), bold(13.5), fg);
            if idle && resp.clicked() && !sel {
                self.fmt = name.to_string();
                if self.out_auto {
                    self.out = default_out(&self.fmt);
                }
            }
        }

        // QUALITY
        let qx = x0 + seg_w + 24.0;
        ui.painter().line_segment([Pos2::new(qx - 12.0, y0 + 4.0), Pos2::new(qx - 12.0, y0 + 52.0)], Stroke::new(1.0, LINE));
        small_caps(ui.painter(), Pos2::new(qx + 12.0, y0 + 2.0), "QUALITY");
        ui.painter().text(Pos2::new(qx + 72.0, y0 + 2.0), Align2::LEFT_CENTER, format!("{}%", self.quality), bold(12.5), BLUE_TXT);
        let mut q_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(Pos2::new(qx + 12.0, y0 + 24.0), vec2(200.0, 24.0))));
        quality_slider(&mut q_ui, &mut self.quality, idle);

        // CONVERT
        let n = self.rows.len();
        let label = if n == 1 { "Convert 1 File".to_string() } else if n == 0 { "Convert".to_string() } else { format!("Convert {n} Files") };
        let cb = Rect::from_min_size(Pos2::new(rect.right() - 18.0 - 200.0, y0 + 2.0), vec2(200.0, 44.0));
        let en = idle && !self.done && n > 0;
        if button(ui, cb, Kind::Primary, &label, None, en) {
            self.start(&ctx);
        }
        ui.painter().text(
            Pos2::new(cb.center().x, cb.bottom() + 11.0),
            Align2::CENTER_CENTER,
            format!("{} · quality {}%", disp(&self.fmt), self.quality),
            reg(11.5),
            GRAY,
        );

        // OUTPUT FOLDER
        let ry = rect.top() + 12.0 + 58.0 + 8.0;
        let row = Rect::from_min_size(Pos2::new(x0, ry), vec2(rect.width() - 36.0, 30.0));
        let mut r = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
        r.spacing_mut().item_spacing.x = 8.0;
        r.add_sized(vec2(104.0, 28.0), egui::Label::new(egui::RichText::new("OUTPUT FOLDER").font(bold(11.0)).color(GRAY)));
        let w = (r.available_width() - (74.0 + 62.0 + 24.0 + 250.0)).max(80.0);
        let resp = r.add_sized(vec2(w, 28.0), egui::TextEdit::singleline(&mut self.out).margin(Margin::symmetric(8, 5)));
        if resp.changed() {
            self.out_auto = false;
        }
        let rc = r.allocate_exact_size(vec2(74.0, 28.0), Sense::hover()).0;
        if button(&mut r, rc, Kind::Subtle, "Change", None, idle) {
            self.pick_out();
        }
        let ro = r.allocate_exact_size(vec2(62.0, 28.0), Sense::hover()).0;
        if button(&mut r, ro, Kind::Subtle, "Open", None, true) {
            self.open_out();
        }
        r.checkbox(&mut self.auto_open, "Open folder after conversion");
    }
}

fn w_frac(w: f32, f: f32) -> f32 {
    w * f
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events();
        self.handle_drop(&ctx);
        if self.running {
            // 회전 링 애니메이션. 매 프레임 다시 그리면 변환 스레드와 CPU 를 다투므로 25fps 로 제한한다.
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }

        if let Some(msg) = self.notice.clone() {
            egui::Window::new("알림").collapsible(false).resizable(false).show(&ctx, |ui| {
                ui.label(msg);
                if ui.button("확인").clicked() {
                    self.notice = None;
                }
            });
        }

        egui::Frame::NONE.inner_margin(Margin { left: 22, right: 22, top: 18, bottom: 16 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 12.0);
            self.ui_header(ui);
            self.ui_toolbar(ui);
            let list_h = (ui.available_height() - BOTTOM_H - 12.0).max(140.0);
            self.ui_list(ui, list_h);
            self.ui_bottom(ui);
        });

        // 파일을 끌고 오는 중이면 창 테두리를 강조
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            ui.painter().rect_stroke(ui.max_rect().shrink(3.0), 10.0, Stroke::new(3.0, BLUE1), StrokeKind::Inside);
        }
    }
}

/// 창 아이콘 (Python 판의 webp_conv.ico). 디코딩에 실패하면 기본 아이콘을 쓴다.
fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../webp_conv.ico")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width, height })
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size([1100.0, 720.0])
        .with_min_inner_size([900.0, 560.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(TITLE, options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
