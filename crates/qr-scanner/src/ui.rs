//! egui screens: scan (full-screen camera + animated corner brackets), history, settings and the
//! text detail page. The look and the "code recognised" motion follow the Kaspersky QR Scanner
//! (light grey header with teal icons, white corner brackets that glide onto the code, a result
//! page that slides in from the right, URLs open immediately). The geometry/timing of the motion
//! lives in `anim` (unit-tested on the host).

use std::time::{Duration, Instant};

use android_activity::AndroidApp;
use eframe::egui::{
    self, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, text::LayoutJob,
    vec2,
};

use crate::{
    actions, anim,
    decode::{Decoder, Detection},
    history::{self, History},
    native::camera::Camera,
    perm,
    result::as_http_url,
    settings::Settings,
};

/// How long a camera error is shown before the camera is started again automatically
/// (e.g. after returning from the background while the system still holds the camera).
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// The same code is ignored while it stays in view (a QR-shaped pattern is still seen, even if it
/// cannot be decoded right now) and for this long after it was last seen, so coming back from the
/// browser or the detail page does not open it again. Move the camera away for this long to scan
/// the same code once more.
const SUPPRESS_FOR: Duration = Duration::from_millis(1000);
/// How long the brackets stay on the code after the action (see `App::settle`).
const SETTLE_FOR: Duration = Duration::from_millis(900);

const TEAL: Color32 = Color32::from_rgb(0, 150, 136);
const HEADER_BG: Color32 = Color32::from_rgb(245, 245, 245);
const PAGE_BG: Color32 = Color32::from_rgb(250, 250, 250);
const NAV_BG: Color32 = Color32::from_rgb(242, 242, 244);
const TEXT: Color32 = Color32::from_rgb(33, 33, 33);
const TEXT_DIM: Color32 = Color32::from_rgb(110, 110, 110);
const BRACKET: Color32 = Color32::from_rgb(214, 214, 214);
const HEADER_H: f32 = 56.0;
/// Maker shown on the settings page (same string as `authors` in Cargo.toml).
const AUTHORS: &str = "Dongne Nomad & Claude code";

/// Short status line (toast) at the bottom.
struct Notice {
    text: String,
    until: Instant,
}

/// Camera + decoder, alive only while the CAMERA permission is granted and the scan screen shows.
struct Scanner {
    camera: Camera,
    decoder: Decoder,
}

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Scan,
    History,
    Settings,
    Detail,
}

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Back,
    Gear,
    Trash,
    Copy,
}

/// A code was just decoded: the brackets animate onto it, then the result is acted on.
struct Lock {
    det: Detection,
    at: Instant,
}

/// Screen geometry in points for one frame.
#[derive(Clone, Copy)]
struct Layout {
    screen: Rect,
    /// Status bar height.
    top: f32,
    /// Navigation bar height.
    bottom: f32,
}

impl Layout {
    fn header_bottom(&self) -> f32 {
        self.screen.min.y + self.top + HEADER_H
    }
    /// Everything below the header and above the navigation bar.
    fn content(&self) -> Rect {
        Rect::from_min_max(pos2(self.screen.min.x, self.header_bottom()), pos2(self.screen.max.x, self.screen.max.y - self.bottom))
    }
    fn shifted(&self, dx: f32) -> Layout {
        Layout { screen: self.screen.translate(vec2(dx, 0.0)), ..*self }
    }
}

pub struct App {
    android: AndroidApp,
    camera_granted: bool,
    requested: bool,
    scanner: Option<Scanner>,
    error: Option<String>,
    error_at: Instant,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    notice: Option<Notice>,
    history: History,
    settings: Settings,
    settings_path: std::path::PathBuf,
    screen: Screen,
    detail_text: String,
    detail_back: Screen,
    /// Set while the detail page slides in over the scan screen.
    slide_at: Option<Instant>,
    lock: Option<Lock>,
    /// The brackets stay on the code after the action until the screen changes (the browser
    /// takes a moment to appear), instead of springing back to the idle square.
    settle: Option<Lock>,
    /// (text, last time it was seen): see `SUPPRESS_FOR`.
    suppress: Option<(String, Instant)>,
    /// When the last camera frame arrived; a long gap means the app was in the background.
    last_tick: Instant,
    /// System bar / cutout insets in physical pixels: left, top, right, bottom.
    insets: [f32; 4],
    insets_at: Option<Instant>,
}

/// Korean-capable fonts that ship with Android, tried in order: (path, face index inside a
/// .ttc). egui's bundled fonts have no Hangul glyphs (they render as tofu boxes).
const SYSTEM_KOREAN_FONTS: &[(&str, u32)] = &[
    ("/system/fonts/NotoSansCJK-Regular.ttc", 1), // index 1 = Korean face (0 JP, 1 KR, 2 SC, ...)
    ("/system/fonts/NotoSansKR-Regular.otf", 0),
    ("/system/fonts/NanumGothic.ttf", 0),
];

/// Appends a system CJK font as a fallback to the Proportional and Monospace families.
pub fn install_fonts(ctx: &egui::Context) {
    for &(path, index) in SYSTEM_KOREAN_FONTS {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut fonts = egui::FontDefinitions::default();
                fonts.font_data.insert(
                    "system-korean".to_owned(),
                    std::sync::Arc::new(egui::FontData::from_blob(std::sync::Arc::new(bytes), index)),
                );
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts.families.entry(family).or_default().push("system-korean".to_owned());
                }
                ctx.set_fonts(fonts);
                log::info!("Korean font loaded from {path} (face {index})");
                return;
            }
            Err(e) => log::warn!("Korean font {path} unavailable: {e}"),
        }
    }
    log::error!("no Korean system font found; Hangul text will render as boxes");
}

fn to_rect(r: anim::R) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

fn from_rect(r: Rect) -> anim::R {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}

fn with_alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

impl App {
    pub fn new(android: AndroidApp) -> Self {
        let camera_granted = perm::has_permission(&android, perm::CAMERA);
        // App-private internal storage (`/data/data/<package>/files`).
        let dir = android.internal_data_path().unwrap_or_else(std::env::temp_dir);
        let settings_path = dir.join("settings.json");
        Self {
            history: History::load(dir.join("history.json")),
            settings: Settings::load(&settings_path),
            settings_path,
            android,
            camera_granted,
            requested: false,
            scanner: None,
            error: None,
            error_at: Instant::now(),
            texture: None,
            shown_seq: 0,
            notice: None,
            screen: Screen::Scan,
            detail_text: String::new(),
            detail_back: Screen::Scan,
            slide_at: None,
            lock: None,
            settle: None,
            suppress: None,
            last_tick: Instant::now(),
            insets: [0.0; 4],
            insets_at: None,
        }
    }

    /// Re-reads the system bar insets about once per second (they change with rotation,
    /// gesture/3-button navigation, cutouts...).
    fn refresh_insets(&mut self) {
        if self.insets_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.insets_at = Some(Instant::now());
        if let Some(v) = actions::system_insets(&self.android) {
            self.insets = v;
        }
    }

    fn notify(&mut self, ctx: &egui::Context, text: &str, secs: f32) {
        self.notice = Some(Notice { text: text.to_owned(), until: Instant::now() + Duration::from_secs_f32(secs) });
        ctx.request_repaint_after(Duration::from_secs_f32(secs + 0.1));
    }

    fn request_camera(&mut self) {
        perm::request_permission(&self.android, perm::CAMERA);
        self.requested = true;
    }

    fn slide_active(&self) -> bool {
        self.slide_at.is_some_and(|t| t.elapsed().as_secs_f32() < anim::SLIDE)
    }

    fn start_scanner(&mut self, ctx: &egui::Context) {
        let wake_ctx = ctx.clone();
        let decoder = Decoder::start(move || wake_ctx.request_repaint());
        let submitter = decoder.submitter();
        let frame_ctx = ctx.clone();
        // Runs on the camera thread: hand the frame to the decoder, wake the UI.
        let camera = Camera::start(move |frame| {
            submitter.submit(frame);
            frame_ctx.request_repaint();
        });
        match camera {
            Ok(camera) => {
                self.error = None;
                self.scanner = Some(Scanner { camera, decoder });
                self.last_tick = Instant::now();
                // A code that was already in view when we came back stays ignored.
                if let Some((_, seen)) = &mut self.suppress {
                    *seen = Instant::now();
                }
            }
            Err(e) => {
                log::error!("camera start failed: {e}");
                self.error = Some(e);
                self.error_at = Instant::now();
            }
        }
    }

    /// Releases the camera and the preview (used when the system takes the camera away, and
    /// whenever the scan screen is left).
    fn stop_scanner(&mut self) {
        self.scanner = None;
        self.texture = None;
        self.shown_seq = 0;
        self.lock = None;
    }

    /// Permission, camera lifecycle and error retry (no drawing).
    fn manage_camera(&mut self, ctx: &egui::Context) {
        if !self.camera_granted && !self.requested {
            self.request_camera();
        }
        if !self.camera_granted {
            // No callback for the system dialog's result, so poll.
            self.camera_granted = perm::has_permission(&self.android, perm::CAMERA);
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        let want = self.camera_granted && (self.screen == Screen::Scan || self.slide_active());
        if !want {
            if self.scanner.is_some() {
                self.stop_scanner();
            }
            return;
        }
        // The system takes the camera away when the app goes to the background; drop our
        // handles and start again once we are back (no crash, no frozen black preview).
        if self.scanner.as_ref().is_some_and(|s| !s.camera.is_alive()) {
            log::warn!("camera lost, restarting");
            // We were in the background (e.g. the browser opened by a scanned URL). Keep
            // `suppress`, so the code that is still in front of the camera is not opened again;
            // `start_scanner` restarts its timer.
            self.stop_scanner();
        }
        // After a failed start, retry automatically every RETRY_AFTER.
        if self.error.is_some() {
            let left = RETRY_AFTER.saturating_sub(self.error_at.elapsed());
            if left.is_zero() {
                self.error = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
        if self.scanner.is_none() && self.error.is_none() {
            self.start_scanner(ctx);
        }
    }

    /// Preview texture update, new detections and the recognition timeline.
    fn pump(&mut self, ctx: &egui::Context) {
        let (det, grid_in_view) = {
            let Some(sc) = &self.scanner else { return };
            if let Some(frame) = sc.camera.latest() {
                if frame.seq != self.shown_seq {
                    self.shown_seq = frame.seq;
                    // No frames for a while on a running camera = the app was in the background
                    // (e.g. in the browser opened by a scanned URL): a code still in view stays
                    // suppressed, its timer starts again now.
                    if self.last_tick.elapsed() > Duration::from_millis(400) {
                        if let Some((_, seen)) = &mut self.suppress {
                            *seen = Instant::now();
                        }
                    }
                    self.last_tick = Instant::now();
                    let img = egui::ColorImage::from_gray([frame.width, frame.height], &frame.gray);
                    match &mut self.texture {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            self.texture = Some(ctx.load_texture("camera", img, egui::TextureOptions::LINEAR));
                        }
                    }
                }
            }
            let grid_in_view = sc.decoder.grid_age().is_some_and(|a| a < Duration::from_millis(300));
            (sc.decoder.poll(), grid_in_view)
        };
        // A QR-shaped pattern is still in front of the camera (even if it is too blurred to
        // decode right now, e.g. while refocusing after the browser): the code has not left the
        // view, so the suppressed one must not be treated as new when it decodes again.
        if grid_in_view {
            if let Some((_, seen)) = &mut self.suppress {
                *seen = Instant::now();
            }
        }

        if let Some(det) = det {
            if let Some(lock) = &mut self.lock {
                // The phone moves while the brackets glide: aim them at where the same code is
                // now, so they land exactly on it.
                if lock.det.text == det.text {
                    lock.det = det;
                }
            } else if self.screen == Screen::Scan && !self.is_suppressed(&det.text) {
                if self.settings.vibration {
                    actions::vibrate(&self.android, 40);
                }
                self.lock = Some(Lock { det, at: Instant::now() });
            }
        }

        if let Some(lock) = &self.lock {
            if lock.at.elapsed().as_secs_f32() >= anim::ACT_AT {
                let text = lock.det.text.clone();
                let det = lock.det.clone();
                self.lock = None;
                self.on_recognized(text);
                // Keep the brackets on the code (already matched, so `at` is back-dated).
                let at = Instant::now().checked_sub(Duration::from_secs_f32(anim::ACT_AT)).unwrap_or_else(Instant::now);
                self.settle = Some(Lock { det, at });
            }
            ctx.request_repaint();
        }
    }

    /// True while `text` is the code we just handled and it has not left the view.
    fn is_suppressed(&mut self, text: &str) -> bool {
        match &mut self.suppress {
            Some((s, seen)) if s == text => {
                if seen.elapsed() < SUPPRESS_FOR {
                    *seen = Instant::now();
                    true
                } else {
                    self.suppress = None;
                    false
                }
            }
            _ => false,
        }
    }

    /// The brackets finished: save to history, open URLs at once, show anything else.
    fn on_recognized(&mut self, text: String) {
        self.suppress = Some((text.clone(), Instant::now()));
        if self.settings.save_history {
            if let Err(e) = self.history.add(&text, history::unix_now()) {
                log::error!("history save failed: {e}");
            }
        }
        if let Some(url) = as_http_url(&text) {
            if actions::open_url(&self.android, url) {
                return;
            }
        }
        self.show_detail(text, Screen::Scan, true);
    }

    fn show_detail(&mut self, text: String, back: Screen, slide: bool) {
        self.detail_text = text;
        self.detail_back = back;
        self.screen = Screen::Detail;
        self.slide_at = slide.then(Instant::now);
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.settings_path) {
            log::error!("settings save failed: {e}");
        }
    }

    // ---------------------------------------------------------------- drawing helpers

    /// Status-bar strip, header bar with title / back arrow / right-hand icons. Returns the
    /// icon that was tapped.
    fn header(
        &self,
        ui: &mut egui::Ui,
        lay: &Layout,
        salt: &'static str,
        title: &str,
        back: bool,
        icons: &[Icon],
        interactive: bool,
    ) -> Option<Icon> {
        let painter = ui.painter().clone();
        let s = lay.screen;
        painter.rect_filled(Rect::from_min_size(s.min, vec2(s.width(), lay.top)), 0.0, Color32::BLACK);
        let bar = Rect::from_min_max(pos2(s.min.x, s.min.y + lay.top), pos2(s.max.x, lay.header_bottom()));
        painter.rect_filled(bar, 0.0, HEADER_BG);
        for (i, a) in [26u8, 14, 6].into_iter().enumerate() {
            let y = bar.max.y + i as f32 * 1.5;
            painter.rect_filled(
                Rect::from_min_max(pos2(s.min.x, y), pos2(s.max.x, y + 1.5)),
                0.0,
                Color32::from_black_alpha(a),
            );
        }
        painter.text(
            pos2(s.min.x + if back { 72.0 } else { 16.0 }, bar.center().y),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(20.0),
            TEXT,
        );

        let mut clicked = None;
        let mut slots: Vec<(Icon, Pos2)> = Vec::new();
        if back {
            slots.push((Icon::Back, pos2(s.min.x + 36.0, bar.center().y)));
        }
        for (k, icon) in icons.iter().enumerate() {
            slots.push((*icon, pos2(s.max.x - 32.0 - 56.0 * k as f32, bar.center().y)));
        }
        for (icon, c) in slots {
            draw_icon(&painter, icon, c, TEAL);
            let hit = Rect::from_center_size(c, vec2(52.0, HEADER_H));
            let id = ui.scope_id().with((salt, icon as u8));
            if ui.interact(hit, id, Sense::click()).clicked() && interactive {
                clicked = Some(icon);
            }
        }
        clicked
    }

    // ---------------------------------------------------------------- screens

    fn draw_scan(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, lay: &Layout, interactive: bool) {
        let painter = ui.painter().clone();
        let area = lay.content();
        painter.rect_filled(lay.screen, 0.0, Color32::BLACK);
        painter.rect_filled(
            Rect::from_min_max(pos2(lay.screen.min.x, area.max.y), lay.screen.max),
            0.0,
            NAV_BG,
        );

        if !self.camera_granted {
            painter.rect_filled(area, 0.0, PAGE_BG);
            self.permission_panel(ui, ctx, area);
        } else if let Some(e) = self.error.clone() {
            painter.rect_filled(area, 0.0, PAGE_BG);
            ui.scope_builder(UiBuilder::new().max_rect(area.shrink(16.0)), |ui| {
                ui.colored_label(Color32::from_rgb(200, 40, 40), format!("카메라를 시작하지 못했습니다: {e}"));
                ui.label("잠시 후 자동으로 다시 시도합니다.");
                if ui.button("지금 다시 시도").clicked() {
                    self.error = None;
                }
            });
        } else {
            self.draw_camera(ui, &painter, area, interactive);
        }

        // Header last so it stays above the preview.
        let clicked = self.header(ui, lay, "scan", "QR 스캐너", false, &[Icon::Gear], interactive);
        if clicked == Some(Icon::Gear) {
            self.screen = Screen::Settings;
        }
    }

    fn draw_camera(&mut self, ui: &mut egui::Ui, painter: &Painter, area: Rect, interactive: bool) {
        let clip = painter.with_clip_rect(area);
        let tex = self.texture.as_ref().map(|t| (t.id(), t.resolution_vec2()));
        let mut image = None;
        match tex {
            Some((id, size)) => {
                let r = anim::cover(size.x, size.y, from_rect(area));
                image = Some(r);
                clip.image(id, to_rect(r), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                clip.text(area.center(), Align2::CENTER_CENTER, "카메라 준비 중…", FontId::proportional(16.0), Color32::GRAY);
            }
        }

        // Corner brackets: idle square, or gliding onto the code that was just decoded.
        let idle = anim::idle_square(from_rect(area), 0.62);
        let settle = self.settle.as_ref().filter(|l| l.at.elapsed() < SETTLE_FOR);
        let (rect, alpha, hint) = match (self.lock.as_ref().or(settle), image) {
            (Some(l), Some(img)) => {
                let code = anim::code_rect(l.det.corners, img, anim::CODE_PAD, 36.0);
                let (r, a) = anim::brackets(idle, code, l.at.elapsed().as_secs_f32());
                (r, a, 0.0)
            }
            (Some(l), None) => {
                let (r, a) = anim::brackets(idle, idle, l.at.elapsed().as_secs_f32());
                (r, a, 0.0)
            }
            (None, _) => (idle, 1.0, 1.0),
        };
        draw_brackets(&clip, to_rect(rect), alpha);

        if hint > 0.0 {
            let pos = pos2(area.center().x, to_rect(idle).max.y + 26.0);
            let font = FontId::proportional(18.0);
            clip.text(pos + vec2(0.0, 1.0), Align2::CENTER_TOP, "QR 코드를 카메라에 비춰 주세요", font.clone(), Color32::from_black_alpha(160));
            clip.text(pos, Align2::CENTER_TOP, "QR 코드를 카메라에 비춰 주세요", font, Color32::WHITE);
        }

        // Bottom controls: help + history.
        let history_btn = Rect::from_center_size(pos2(area.center().x, area.max.y - 42.0), vec2(170.0, 38.0));
        clip.rect_filled(history_btn, 2.0, Color32::from_black_alpha(110));
        clip.rect_stroke(history_btn, 2.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
        clip.text(history_btn.center(), Align2::CENTER_CENTER, "기록", FontId::proportional(17.0), Color32::WHITE);
        let help_c = pos2(area.min.x + 34.0, history_btn.center().y);
        clip.circle_filled(help_c, 15.0, Color32::from_black_alpha(110));
        clip.circle_stroke(help_c, 15.0, Stroke::new(2.0, Color32::WHITE));
        clip.text(help_c, Align2::CENTER_CENTER, "?", FontId::proportional(18.0), Color32::WHITE);

        let hist = ui.interact(history_btn, ui.scope_id().with("scan-history"), Sense::click());
        let help = ui.interact(Rect::from_center_size(help_c, vec2(52.0, 52.0)), ui.scope_id().with("scan-help"), Sense::click());
        if interactive {
            if hist.clicked() {
                self.screen = Screen::History;
            }
            if help.clicked() {
                let ctx = ui.ctx().clone();
                self.notify(&ctx, "QR 코드를 사각형 안에 맞추면 자동으로 인식합니다", 3.0);
            }
        }
    }

    fn permission_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, area: Rect) {
        ui.scope_builder(UiBuilder::new().max_rect(area.shrink(16.0)), |ui| {
            // Denied (or the dialog has not been answered yet): explain, never crash.
            ui.colored_label(Color32::from_rgb(200, 60, 40), "카메라 권한이 허용되지 않았습니다.");
            ui.add(egui::Label::new("QR 코드를 인식하려면 카메라 권한이 필요합니다. 아래 버튼으로 다시 요청하거나, 설정에서 직접 허용해 주세요.").wrap());
            ui.horizontal(|ui| {
                if ui.button("권한 다시 요청").clicked() {
                    self.request_camera();
                }
                if ui.button("앱 설정 열기").clicked() && !actions::open_app_settings(&self.android) {
                    self.notify(ctx, "설정을 열 수 없습니다. 설정 > 앱 > QR Scanner > 권한에서 허용해 주세요", 3.0);
                }
            });
            ui.label("(\"다시 묻지 않음\"을 선택했다면 '앱 설정 열기'를 눌러 설정 > 권한 > 카메라를 허용해 주세요)");
            ui.add_space(12.0);
            if ui.button("기록 보기").clicked() {
                self.screen = Screen::History;
            }
        });
    }

    fn draw_history(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, lay: &Layout) {
        let painter = ui.painter().clone();
        let area = lay.content();
        painter.rect_filled(lay.screen, 0.0, PAGE_BG);

        let entries: Vec<(String, u64)> = self.history.entries().iter().map(|e| (e.text.clone(), e.at)).collect();
        let now = history::unix_now();
        let (mut open, mut remove) = (None, None);
        if entries.is_empty() {
            painter.text(area.center(), Align2::CENTER_CENTER, "아직 기록이 없습니다.", FontId::proportional(16.0), TEXT_DIM);
        }
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, (text, at)) in entries.iter().enumerate() {
                    let w = ui.available_width();
                    let mut job = LayoutJob::simple(text.clone(), FontId::proportional(16.0), TEXT, w - 32.0 - 72.0);
                    job.wrap.max_rows = 3;
                    job.wrap.break_anywhere = true;
                    let galley = ui.painter().layout_job(job);
                    let h = (galley.size().y + 20.0 + 26.0).max(72.0);
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
                    let p = ui.painter();
                    p.rect_filled(rect, 0.0, if i % 2 == 0 { Color32::from_rgb(236, 236, 236) } else { Color32::from_rgb(232, 232, 232) });
                    p.rect_filled(Rect::from_min_size(pos2(rect.min.x, rect.max.y - 1.0), vec2(w, 1.0)), 0.0, Color32::from_rgb(205, 205, 205));
                    p.galley(pos2(rect.min.x + 16.0, rect.min.y + 12.0), galley, TEXT);
                    p.text(pos2(rect.max.x - 16.0, rect.min.y + 12.0), Align2::RIGHT_TOP, history::ago(now, *at), FontId::proportional(13.0), TEXT_DIM);
                    let del = Rect::from_min_max(pos2(rect.max.x - 76.0, rect.max.y - 38.0), pos2(rect.max.x, rect.max.y));
                    p.text(pos2(rect.max.x - 16.0, rect.max.y - 10.0), Align2::RIGHT_BOTTOM, "삭제", FontId::proportional(14.0), TEAL);
                    let del_resp = ui.interact(del, ui.scope_id().with(("history-del", i)), Sense::click());
                    if del_resp.clicked() {
                        remove = Some(i);
                    } else if resp.clicked() {
                        open = Some(i);
                    }
                }
            });
        });

        if let Some(i) = remove {
            if let Err(e) = self.history.remove(i) {
                log::error!("history remove failed: {e}");
            }
        } else if let Some(i) = open {
            let text = entries[i].0.clone();
            match as_http_url(&text) {
                Some(url) if actions::open_url(&self.android, url) => {}
                _ => self.show_detail(text, Screen::History, false),
            }
        }

        let icons: &[Icon] = if entries.is_empty() { &[] } else { &[Icon::Trash] };
        match self.header(ui, lay, "history", "기록", true, icons, true) {
            Some(Icon::Back) => self.screen = Screen::Scan,
            Some(Icon::Trash) => {
                if let Err(e) = self.history.clear() {
                    log::error!("history clear failed: {e}");
                }
                self.notify(ctx, "기록을 모두 삭제했습니다", 2.0);
            }
            _ => {}
        }
    }

    fn draw_settings(&mut self, ui: &mut egui::Ui, lay: &Layout) {
        let painter = ui.painter().clone();
        painter.rect_filled(lay.screen, 0.0, PAGE_BG);
        let area = lay.content();
        let rows = [("진동", self.settings.vibration), ("기록 저장", self.settings.save_history)];
        for (i, (label, on)) in rows.into_iter().enumerate() {
            let row = Rect::from_min_size(pos2(area.min.x, area.min.y + 56.0 * i as f32), vec2(area.width(), 56.0));
            painter.text(pos2(row.min.x + 16.0, row.center().y), Align2::LEFT_CENTER, label, FontId::proportional(18.0), TEXT);
            painter.rect_filled(Rect::from_min_size(pos2(row.min.x, row.max.y - 1.0), vec2(row.width(), 1.0)), 0.0, Color32::from_rgb(220, 220, 220));
            draw_checkbox(&painter, Rect::from_center_size(pos2(row.max.x - 36.0, row.center().y), vec2(24.0, 24.0)), on);
            if ui.interact(row, ui.scope_id().with(("setting", i)), Sense::click()).clicked() {
                match i {
                    0 => self.settings.vibration = !self.settings.vibration,
                    _ => self.settings.save_history = !self.settings.save_history,
                }
                self.save_settings();
            }
        }
        // About: maker + version (static row below the toggles).
        let about = Rect::from_min_size(pos2(area.min.x, area.min.y + 56.0 * rows.len() as f32), vec2(area.width(), 72.0));
        painter.text(pos2(about.min.x + 16.0, about.min.y + 14.0), Align2::LEFT_TOP, "제작", FontId::proportional(18.0), TEXT);
        painter.text(
            pos2(about.min.x + 16.0, about.min.y + 42.0),
            Align2::LEFT_TOP,
            format!("{}  ·  v{}", AUTHORS, env!("CARGO_PKG_VERSION")),
            FontId::proportional(15.0),
            TEXT_DIM,
        );
        painter.rect_filled(Rect::from_min_size(pos2(about.min.x, about.max.y - 1.0), vec2(about.width(), 1.0)), 0.0, Color32::from_rgb(220, 220, 220));
        if self.header(ui, lay, "settings", "설정", true, &[], true) == Some(Icon::Back) {
            self.screen = Screen::Scan;
        }
    }

    fn draw_detail(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, lay: &Layout, interactive: bool) {
        let painter = ui.painter().clone();
        painter.rect_filled(lay.screen, 0.0, PAGE_BG);
        let area = lay.content();
        let text = self.detail_text.clone();
        let url = as_http_url(&text).map(str::to_owned);
        ui.scope_builder(UiBuilder::new().max_rect(area.shrink2(vec2(16.0, 12.0))), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text.as_str()).size(17.0).color(TEXT_DIM)).wrap().selectable(true));
                if let Some(url) = &url {
                    ui.add_space(16.0);
                    if ui.add(egui::Button::new(egui::RichText::new("열기").size(17.0).color(Color32::WHITE)).fill(TEAL).min_size(vec2(120.0, 40.0))).clicked()
                        && interactive
                        && !actions::open_url(&self.android, url)
                    {
                        self.notify(ctx, "열 수 없습니다", 2.0);
                    }
                }
            });
        });
        let title = if url.is_some() { "링크" } else { "텍스트" };
        match self.header(ui, lay, "detail", title, true, &[Icon::Copy], interactive) {
            Some(Icon::Back) => self.screen = self.detail_back,
            Some(Icon::Copy) => {
                let msg = if actions::copy_to_clipboard(&self.android, &text) { "복사했습니다" } else { "복사하지 못했습니다" };
                self.notify(ctx, msg, 2.0);
            }
            _ => {}
        }
    }

    fn draw_toast(&mut self, ui: &mut egui::Ui, lay: &Layout) {
        if self.notice.as_ref().is_some_and(|n| n.until <= Instant::now()) {
            self.notice = None;
        }
        let Some(n) = &self.notice else { return };
        let painter = ui.painter().clone();
        let galley = painter.layout(n.text.clone(), FontId::proportional(15.0), Color32::WHITE, lay.screen.width() - 80.0);
        let size = galley.size() + vec2(32.0, 20.0);
        let center = pos2(lay.screen.center().x, lay.screen.max.y - lay.bottom - 96.0);
        let rect = Rect::from_center_size(center, size);
        painter.rect_filled(rect, 18.0, Color32::from_rgba_unmultiplied(40, 40, 40, 230));
        painter.galley(rect.min + vec2(16.0, 10.0), galley, Color32::WHITE);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // The window is drawn edge to edge: the layout keeps content out of the system bars.
        self.refresh_insets();
        let ppp = ctx.pixels_per_point();
        let lay = Layout { screen: ctx.content_rect(), top: self.insets[1] / ppp, bottom: self.insets[3] / ppp };

        // System Back button (winit reports it as BrowserBack): sub-screens go back, the scan
        // screen exits the app.
        let back = ctx.input(|i| i.events.iter().any(|e| {
            matches!(e, egui::Event::Key { key: egui::Key::BrowserBack, pressed: true, .. })
        }));
        if back {
            match self.screen {
                Screen::Scan => {
                    if actions::finish_activity(&self.android) {
                        // The native thread keeps the process alive after finish(), and the
                        // eframe/winit loop cannot be recreated in it: a relaunch would show a
                        // blank screen. End the process once the activity has closed.
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            std::process::exit(0);
                        });
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Screen::Detail => self.screen = self.detail_back,
                Screen::History | Screen::Settings => self.screen = Screen::Scan,
            }
        }

        self.manage_camera(&ctx);
        self.pump(&ctx);

        match self.screen {
            Screen::Scan => self.draw_scan(ui, &ctx, &lay, true),
            Screen::History => self.draw_history(ui, &ctx, &lay),
            Screen::Settings => self.draw_settings(ui, &lay),
            Screen::Detail => match self.slide_at.map(|t| t.elapsed().as_secs_f32()) {
                // The result page slides in from the right over the (frozen) scan screen.
                Some(t) if t < anim::SLIDE => {
                    self.draw_scan(ui, &ctx, &lay, false);
                    let dx = (1.0 - anim::ease_out_cubic(t / anim::SLIDE)) * lay.screen.width();
                    self.draw_detail(ui, &ctx, &lay.shifted(dx), false);
                    ctx.request_repaint();
                }
                _ => {
                    self.slide_at = None;
                    self.draw_detail(ui, &ctx, &lay, true);
                }
            },
        }
        self.draw_toast(ui, &lay);
    }
}

// ---------------------------------------------------------------------- shapes

/// Four white corner brackets around `rect` (arm length scales with the size).
fn draw_brackets(p: &Painter, rect: Rect, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let color = with_alpha(BRACKET, alpha);
    let side = rect.width().min(rect.height());
    let arm = (side * 0.22).clamp(10.0, 46.0);
    let th = (side * 0.035).clamp(2.5, 6.0);
    for (corner, sx, sy) in [(rect.left_top(), 1.0, 1.0), (rect.right_top(), -1.0, 1.0), (rect.left_bottom(), 1.0, -1.0), (rect.right_bottom(), -1.0, -1.0)] {
        // Horizontal and vertical arm; both start at the corner so the corner stays square.
        let h = Rect::from_two_pos(corner, corner + vec2(sx * arm, sy * th));
        let v = Rect::from_two_pos(corner, corner + vec2(sx * th, sy * arm));
        p.rect_filled(h, 0.0, color);
        p.rect_filled(v, 0.0, color);
    }
}

fn draw_checkbox(p: &Painter, r: Rect, on: bool) {
    if on {
        p.rect_filled(r, 3.0, TEAL);
        let c = r.center();
        let st = Stroke::new(2.5, Color32::WHITE);
        p.line_segment([c + vec2(-6.0, 0.5), c + vec2(-1.5, 5.0)], st);
        p.line_segment([c + vec2(-1.5, 5.0), c + vec2(6.5, -4.5)], st);
    } else {
        p.rect_stroke(r.shrink(1.0), 3.0, Stroke::new(2.0, Color32::from_rgb(110, 110, 110)), StrokeKind::Inside);
    }
}

/// Header icons drawn from primitives (no icon font needed).
fn draw_icon(p: &Painter, icon: Icon, c: Pos2, color: Color32) {
    let st = Stroke::new(2.5, color);
    match icon {
        Icon::Back => {
            p.line_segment([c + vec2(9.0, 0.0), c + vec2(-9.0, 0.0)], st);
            p.line_segment([c + vec2(-9.0, 0.0), c + vec2(-2.0, -7.5)], st);
            p.line_segment([c + vec2(-9.0, 0.0), c + vec2(-2.0, 7.5)], st);
        }
        Icon::Gear => {
            p.circle_stroke(c, 7.0, Stroke::new(3.0, color));
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 8.5, c + d * 12.0], Stroke::new(4.0, color));
            }
        }
        Icon::Trash => {
            p.line_segment([c + vec2(-9.0, -7.0), c + vec2(9.0, -7.0)], st);
            p.line_segment([c + vec2(-3.5, -10.0), c + vec2(3.5, -10.0)], st);
            p.rect_filled(Rect::from_min_max(c + vec2(-6.5, -4.0), c + vec2(6.5, 11.0)), 1.5, color);
        }
        Icon::Copy => {
            let st = Stroke::new(2.2, color);
            p.rect_stroke(Rect::from_min_max(c + vec2(-9.0, -10.0), c + vec2(3.0, 5.0)), 1.5, st, StrokeKind::Inside);
            p.rect_stroke(Rect::from_min_max(c + vec2(-3.0, -5.0), c + vec2(9.0, 10.0)), 1.5, st, StrokeKind::Inside);
        }
    }
}
