//! 영어/일본어 SRT -> 한국어 SRT 번역 GUI (Gemini, egui).
//!
//! 스레드 구조: 번역은 별도 스레드에서 돌고 UI 를 직접 건드리지 않는다.
//!              Event 를 채널로 보내면 UI 스레드가 매 프레임 처리한다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, Margin, Stroke, vec2};
use gemini_srt::gemini_api::GeminiApi;
use gemini_srt::models::FALLBACK;
use gemini_srt::srt::default_output;
use gemini_srt::store::{self, KEY_SLOTS};
use gemini_srt::translator::{LogFn, TranslateError, Translator, run};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

enum Event {
    Log(String),
    Models(Result<Vec<String>, String>),
    File { n: usize, total: usize, name: String },
    Progress { n: usize, total: usize, done: usize, lines: usize, key_no: usize },
    Finished { ok: usize, total: usize },
}

struct App {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ctx: egui::Context,

    keys: [String; KEY_SLOTS],
    show_keys: bool,
    model: String,
    models: Vec<String>,
    batch: usize,
    context: usize,
    temperature: f64,
    outdir: String,
    resume: bool,
    description: String,

    files: Vec<PathBuf>,
    selected: BTreeSet<usize>,

    status: String,
    cur: String,
    bar_file: f32,
    bar_all: f32,
    log: Vec<String>,

    busy: bool,
    fetching_models: bool,
    cancel: Option<Arc<AtomicBool>>,
    confirm_exit: bool,
    allow_close: bool,
}

const GRAY_BG: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0); // ttk 기본 바탕
const FRAME_BORDER: Color32 = Color32::from_rgb(0xDC, 0xDC, 0xDC); // LabelFrame 테두리
const WIDGET_BORDER: Color32 = Color32::from_rgb(0xAD, 0xAD, 0xAD);
const HINT: Color32 = Color32::from_rgb(0x80, 0x80, 0x80);
const BAR_TROUGH: Color32 = Color32::from_rgb(0xE6, 0xE6, 0xE6);
const BAR_FILL: Color32 = Color32::from_rgb(0x06, 0xB0, 0x25);

fn setup_fonts(ctx: &egui::Context) {
    // 기본 글꼴은 맑은 고딕 (한글/영문/숫자/일본어 한자 포함). 나머지는 모자란 글자를 채우는 대체 글꼴이다.
    //  - malgun   : 기본. ✔ ✘ 만 없다.
    //  - seguisym : ✔ ✘ (로그의 완료/실패 표시) 등 기호
    //  - YuGothM / msgothic : 일본어 글자 보강
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        ("malgun", r"C:\Windows\Fonts\malgun.ttf"),
        ("seguisym", r"C:\Windows\Fonts\seguisym.ttf"),
        ("yugoth", r"C:\Windows\Fonts\YuGothM.ttc"),
        ("msgothic", r"C:\Windows\Fonts\msgothic.ttc"),
    ];
    for (name, path) in candidates {
        let Ok(bytes) = std::fs::read(path) else { continue };
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
        for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let first = name == "malgun" && fam == egui::FontFamily::Proportional;
            let list = fonts.families.entry(fam).or_default();
            if first {
                list.insert(0, name.into()); // 화면 글꼴: 맑은 고딕을 맨 앞에
            } else {
                list.push(name.into()); // 그 외(로그 고정폭 포함)는 기본 글꼴 뒤에 대체로
            }
        }
    }
    ctx.set_fonts(fonts);
}

/// Python(tkinter/ttk) 판과 같은 Windows 기본 밝은 테마: 회색(#F0F0F0) 바탕 + 검정 글자.
/// 시스템이 다크 모드여도 따라가지 않도록 라이트로 고정한다.
fn setup_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.style_mut_of(egui::Theme::Light, |s| {
        let mut v = egui::Visuals::light();
        v.panel_fill = GRAY_BG;
        v.window_fill = GRAY_BG;
        v.faint_bg_color = Color32::from_rgb(0xE8, 0xE8, 0xE8);
        v.extreme_bg_color = Color32::WHITE; // 입력창/로그 바탕 (tk Entry/Text 와 동일)
        v.override_text_color = Some(Color32::BLACK);
        v.selection.bg_fill = Color32::from_rgb(0x00, 0x78, 0xD7);

        // 버튼/입력칸: 흰 바탕 + 얇은 회색 테두리, 마우스를 올리면 파란 테두리 (Windows ttk 느낌)
        let r = egui::CornerRadius::same(3);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, FRAME_BORDER);
        for (st, fill, border) in [
            (&mut w.inactive, Color32::WHITE, WIDGET_BORDER),
            (&mut w.hovered, Color32::from_rgb(0xE5, 0xF1, 0xFB), Color32::from_rgb(0x00, 0x78, 0xD7)),
            (&mut w.active, Color32::from_rgb(0xCC, 0xE4, 0xF7), Color32::from_rgb(0x00, 0x54, 0x99)),
        ] {
            st.weak_bg_fill = fill;
            st.bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, border);
            st.corner_radius = r;
        }
        s.visuals = v;

        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 3.0);
        s.spacing.interact_size.y = 24.0;
        for (ts, size) in [
            (egui::TextStyle::Body, 13.0),
            (egui::TextStyle::Button, 13.0),
            (egui::TextStyle::Small, 11.0),
            (egui::TextStyle::Monospace, 12.0),
        ] {
            if let Some(f) = s.text_styles.get_mut(&ts) {
                f.size = size;
            }
        }
    });
}

/// tkinter LabelFrame 처럼 제목이 테두리 위에 걸쳐 보이는 상자.
fn labeled_frame(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(title.to_string(), font, Color32::BLACK);
    let half = galley.size().y / 2.0;
    ui.add_space(half);
    let resp = egui::Frame::NONE
        .stroke(Stroke::new(1.0, FRAME_BORDER))
        .corner_radius(egui::CornerRadius::same(2))
        .inner_margin(Margin { left: 8, right: 8, top: half as i8 + 4, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    let pos = resp.response.rect.left_top() + vec2(8.0, -half);
    let cover = egui::Rect::from_min_size(pos, galley.size()).expand2(vec2(3.0, 0.0));
    ui.painter().rect_filled(cover, egui::CornerRadius::ZERO, GRAY_BG); // 제목 뒤 테두리 가리기
    ui.painter().galley(pos, galley, Color32::BLACK);
}

/// 폭을 고정한 왼쪽 정렬 라벨 (열 맞춤용).
fn cell_label(ui: &mut egui::Ui, w: f32, h: f32, text: &str) {
    ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_size(vec2(w, h)); // 글자가 짧아도 칸 폭을 유지해 입력칸 시작 위치를 맞춘다
        ui.label(text);
    });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).color(HINT));
}

/// 가는 진행 막대: 회색 바탕 + 초록 채움 (ttk Progressbar).
fn progress_bar(ui: &mut egui::Ui, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), egui::Sense::hover());
    let r = egui::CornerRadius::same(2);
    ui.painter().rect_filled(rect, r, BAR_TROUGH);
    ui.painter().rect_stroke(rect, r, Stroke::new(1.0, Color32::from_rgb(0xBC, 0xBC, 0xBC)), egui::StrokeKind::Inside);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let fill = egui::Rect::from_min_size(rect.min, vec2(rect.width() * f, rect.height()));
        ui.painter().rect_filled(fill, r, BAR_FILL);
    }
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_theme(&cc.egui_ctx);
        let (tx, rx) = channel();
        let cfg = store::load();
        let mut keys: [String; KEY_SLOTS] = Default::default();
        for (slot, k) in keys.iter_mut().zip(&cfg.api_keys) {
            *slot = k.clone();
        }
        let mut app = App {
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            keys,
            show_keys: false,
            model: cfg.model,
            models: FALLBACK.iter().map(|s| s.to_string()).collect(),
            batch: cfg.batch,
            context: cfg.context,
            temperature: cfg.temperature,
            outdir: cfg.outdir,
            resume: true,
            description: cfg.description,
            files: vec![],
            selected: BTreeSet::new(),
            status: "대기 중".into(),
            cur: String::new(),
            bar_file: 0.0,
            bar_all: 0.0,
            log: vec![],
            busy: false,
            fetching_models: false,
            cancel: None,
            confirm_exit: false,
            allow_close: false,
        };
        if !app.api_keys().is_empty() {
            app.refresh_models(true); // 저장된 키가 있으면 자동 조회
        }
        app
    }

    fn api_keys(&self) -> Vec<String> {
        store::clean_keys(self.keys.iter().map(String::as_str))
    }

    fn config(&self) -> store::Config {
        let mut cfg = store::load();
        cfg.batch = self.batch;
        cfg.context = self.context;
        cfg.temperature = self.temperature;
        cfg.api_keys = store::pad_keys(self.api_keys());
        cfg.model = self.model.clone();
        cfg.outdir = self.outdir.clone();
        cfg.description = self.description.trim().to_string();
        cfg
    }

    fn warn(title: &str, text: &str) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(title)
            .set_description(text)
            .show();
    }

    fn log_fn(&self) -> LogFn {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        Arc::new(move |m| {
            let _ = tx.send(Event::Log(m.to_string()));
            ctx.request_repaint();
        })
    }

    /// 첫 번째 키로 사용 가능한 모델 목록을 조회한다 (백그라운드).
    fn refresh_models(&mut self, quiet: bool) {
        let keys = self.api_keys();
        if keys.is_empty() {
            if !quiet {
                Self::warn("프로젝트 ID", "모델 목록을 조회하려면 프로젝트 ID를 입력하세요.");
            }
            return;
        }
        self.fetching_models = true;
        self.status = "모델 목록 조회 중...".into();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = GeminiApi::new().and_then(|api| {
                let mut err = String::new();
                for k in &keys {
                    // 앞 키가 안 되면 다음 키로 시도
                    match api.fetch_models(k) {
                        Ok(m) => return Ok(m),
                        Err(e) => err = e,
                    }
                }
                Err(err)
            });
            let _ = tx.send(Event::Models(result));
            ctx.request_repaint();
        });
    }

    fn add_files(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("SRT 선택")
            .add_filter("SRT 자막", &["srt"])
            .add_filter("모든 파일", &["*"])
            .pick_files();
        for p in picked.unwrap_or_default() {
            if !self.files.contains(&p) {
                self.files.push(p);
            }
        }
    }

    fn dst_for(&self, src: &Path) -> PathBuf {
        let out = default_output(src);
        let d = self.outdir.trim();
        if d.is_empty() {
            out
        } else {
            Path::new(d).join(out.file_name().unwrap_or_default())
        }
    }

    fn open_out(&self) {
        let d = self.outdir.trim();
        let dir = if !d.is_empty() {
            PathBuf::from(d)
        } else if let Some(f) = self.files.first() {
            f.parent().map(Path::to_path_buf).unwrap_or_default()
        } else {
            return;
        };
        if dir.is_dir() {
            #[cfg(windows)]
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
            #[cfg(not(windows))]
            let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
        }
    }

    fn start(&mut self) {
        if self.busy {
            return;
        }
        let keys = self.api_keys();
        if keys.is_empty() {
            return Self::warn("프로젝트 ID", "Google Cloud 프로젝트 ID를 하나 이상 입력하세요.");
        }
        if self.files.is_empty() {
            return Self::warn("파일", "번역할 SRT 파일을 추가하세요.");
        }
        let outdir = self.outdir.trim();
        if !outdir.is_empty() {
            let _ = std::fs::create_dir_all(outdir);
        }
        let _ = store::save(&self.config());
        let api = match GeminiApi::new() {
            Ok(a) => a,
            Err(e) => return Self::warn("초기화 실패", &e),
        };
        let translator = match Translator::new(
            Box::new(api),
            &keys,
            self.model.trim(),
            self.batch.max(1),
            self.context,
            self.description.trim(),
            self.temperature,
            self.log_fn(),
        ) {
            Ok(t) => t,
            Err(e) => return Self::warn("초기화 실패", &e.to_string()),
        };

        self.busy = true;
        self.bar_all = 0.0;
        self.cancel = Some(translator.cancel_handle());
        let jobs: Vec<(PathBuf, PathBuf)> =
            self.files.iter().map(|f| (f.clone(), self.dst_for(f))).collect();
        let (tx, ctx, resume) = (self.tx.clone(), self.ctx.clone(), self.resume);
        std::thread::spawn(move || work(jobs, resume, translator, tx, ctx));
    }

    fn cancel(&mut self) {
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::SeqCst);
            self.status = "취소하는 중... (진행 중인 요청이 끝나면 멈춥니다)".into();
        }
    }

    fn handle_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Log(m) => self.log.push(m),
                Event::Models(res) => {
                    self.fetching_models = false;
                    match res {
                        Ok(names) => {
                            self.status = format!("모델 {}개 조회됨 (낮은 버전 → 최신)", names.len());
                            self.models = names;
                        }
                        Err(e) => {
                            self.status = "모델 목록 조회 실패 — 기본 목록 사용".into();
                            self.log.push(format!("모델 목록 조회 실패: {e}"));
                        }
                    }
                }
                Event::File { n, total, name } => {
                    self.cur = format!("[{}/{}] {}", n + 1, total, name);
                    self.status = format!("{} 번역 중", self.cur);
                    self.bar_file = 0.0;
                }
                Event::Progress { n, total, done, lines, key_no } => {
                    let frac = if lines > 0 { done as f32 / lines as f32 } else { 0.0 };
                    self.bar_file = frac;
                    self.bar_all = (n as f32 + frac) / total as f32;
                    self.status =
                        format!("{} 번역 중 — {done}/{lines}줄 (프로젝트 #{key_no})", self.cur);
                }
                Event::Finished { ok, total } => {
                    self.busy = false;
                    self.cancel = None;
                    self.status = format!("끝 — {ok}/{total} 파일 완료");
                    if ok == total {
                        self.bar_all = 1.0;
                    }
                }
            }
        }
    }

    fn ui_keys(&mut self, ui: &mut egui::Ui) {
        labeled_frame(ui, "Google Cloud 프로젝트 ID (한도 초과 시 #1 → #2 → #3 순서로 자동 전환)", |ui| {
            let (label_w, right_w, h) = (44.0, 132.0, 24.0);
            let gap = ui.spacing().item_spacing.x;
            let field_w = (ui.available_width() - label_w - right_w - 2.0 * gap).max(120.0);
            let show = self.show_keys;
            for i in 0..KEY_SLOTS {
                ui.horizontal(|ui| {
                    cell_label(ui, label_w, h, &format!("ID #{}", i + 1));
                    ui.add_sized(
                        [field_w, h],
                        egui::TextEdit::singleline(&mut self.keys[i])
                            .password(!show)
                            .margin(vec2(6.0, 4.0)),
                    );
                    match i {
                        0 => {
                            ui.checkbox(&mut self.show_keys, "ID 보이기");
                        }
                        1 => {
                            if ui.add_sized([right_w, h], egui::Button::new("ID 저장")).clicked() {
                                match store::save(&self.config()) {
                                    Ok(()) => {
                                        self.status =
                                            format!("프로젝트 ID {}개 저장됨", self.api_keys().len())
                                    }
                                    Err(e) => Self::warn("저장 실패", &e.to_string()),
                                }
                            }
                        }
                        _ => {}
                    }
                });
            }
            // 모델: 직접 입력도 되고 오른쪽 ▼ 로 목록에서 고르는 콤보박스
            ui.horizontal(|ui| {
                cell_label(ui, label_w, h, "모델");
                // ComboBox 는 최소 폭(interact_size.x)보다 좁게 그려지지 않으므로 그 폭만큼 입력칸에서 뺀다
                let arrow_w = ui.spacing().interact_size.x;
                ui.allocate_ui_with_layout(
                    vec2(field_w, h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_sized(
                            [field_w - arrow_w, h],
                            egui::TextEdit::singleline(&mut self.model).margin(vec2(6.0, 4.0)),
                        );
                        egui::ComboBox::from_id_salt("models")
                            .selected_text("")
                            .width(arrow_w)
                            .show_ui(ui, |ui| {
                                for m in &self.models {
                                    ui.selectable_value(&mut self.model, m.clone(), m);
                                }
                            });
                    },
                );
                if ui
                    .add_enabled(
                        !self.fetching_models,
                        egui::Button::new("모델 목록 새로고침").min_size(vec2(right_w, h)),
                    )
                    .clicked()
                {
                    self.refresh_models(false);
                }
            });
            hint(ui, "※ 키는 ~/.gemini_srt/config.json 에 평문으로 저장됩니다.");
        });
    }

    fn ui_files(&mut self, ui: &mut egui::Ui) {
        labeled_frame(ui, "번역할 SRT 파일 (영어/일본어)", |ui| {
            let (btn_w, h, list_h) = (92.0, 26.0, 88.0);
            ui.horizontal(|ui| {
                let list_w = ui.available_width() - btn_w - ui.spacing().item_spacing.x;
                egui::Frame::NONE
                    .fill(Color32::WHITE)
                    .stroke(Stroke::new(1.0, WIDGET_BORDER))
                    .inner_margin(Margin::same(2))
                    .show(ui, |ui| {
                        // set_width: 최소+최대 폭을 함께 고정 (안 그러면 남은 줄 전체로 늘어난다)
                        ui.set_width(list_w - 6.0);
                        ui.set_min_height(list_h);
                        egui::ScrollArea::vertical()
                            .id_salt("files")
                            .max_height(list_h)
                            .auto_shrink(false)
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                for (i, f) in self.files.iter().enumerate() {
                                    let on = self.selected.contains(&i);
                                    if ui.selectable_label(on, f.display().to_string()).clicked() {
                                        if on {
                                            self.selected.remove(&i);
                                        } else {
                                            self.selected.insert(i);
                                        }
                                    }
                                }
                            });
                    });
                ui.vertical(|ui| {
                    if ui.add_sized([btn_w, h], egui::Button::new("추가...")).clicked() {
                        self.add_files();
                    }
                    if ui.add_enabled(!self.busy, egui::Button::new("선택 삭제").min_size(vec2(btn_w, h))).clicked() {
                        let sel = std::mem::take(&mut self.selected);
                        let mut i = 0;
                        self.files.retain(|_| {
                            let keep = !sel.contains(&i);
                            i += 1;
                            keep
                        });
                    }
                    if ui.add_enabled(!self.busy, egui::Button::new("모두 삭제").min_size(vec2(btn_w, h))).clicked() {
                        self.files.clear();
                        self.selected.clear();
                    }
                });
            });
        });
        ui.horizontal(|ui| {
            let (label_w, btn_w, h) = (56.0, 92.0, 24.0);
            cell_label(ui, label_w, h, "저장 폴더");
            let w = ui.available_width() - btn_w - ui.spacing().item_spacing.x;
            ui.add_sized(
                [w, h],
                egui::TextEdit::singleline(&mut self.outdir).margin(vec2(6.0, 4.0)),
            );
            if ui.add_sized([btn_w, h], egui::Button::new("찾아보기...")).clicked() {
                if let Some(d) = rfd::FileDialog::new().set_title("저장 폴더").pick_folder() {
                    self.outdir = d.to_string_lossy().into_owned();
                }
            }
        });
        hint(ui, "비워두면 원본과 같은 폴더에 <이름>.ko.srt 로 저장합니다.");
    }

    fn ui_options(&mut self, ui: &mut egui::Ui) {
        labeled_frame(ui, "옵션", |ui| {
            ui.columns(6, |c| {
                let (w, h) = (64.0, 24.0);
                let lw = c[0].available_width();
                cell_label(&mut c[0], lw, h, "Batch 크기");
                // 세로 배치에서 add_sized 는 폭을 꽉 채우므로 horizontal 로 감싼다
                c[1].horizontal(|ui| {
                    ui.add_sized([w, h], egui::DragValue::new(&mut self.batch).range(10..=1000).speed(1));
                });
                cell_label(&mut c[2], lw, h, "컨텍스트 줄 수");
                c[3].horizontal(|ui| {
                    ui.add_sized([w, h], egui::DragValue::new(&mut self.context).range(0..=100));
                });
                cell_label(&mut c[4], lw, h, "Temperature");
                c[5].horizontal(|ui| {
                    ui.add_sized(
                        [w, h],
                        egui::DragValue::new(&mut self.temperature).range(0.0..=2.0).speed(0.05).max_decimals(2),
                    );
                });
            });
            ui.checkbox(&mut self.resume, "이전 진행분 이어서 번역");
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(66.0, 50.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label("작품 설명\n(용어·말투)");
                    },
                );
                ui.add(
                    egui::TextEdit::multiline(&mut self.description)
                        .desired_rows(3)
                        .margin(vec2(6.0, 4.0))
                        .desired_width(ui.available_width()),
                );
            });
        });
    }
}

fn work(
    jobs: Vec<(PathBuf, PathBuf)>,
    resume: bool,
    mut tr: Translator,
    tx: Sender<Event>,
    ctx: egui::Context,
) {
    let send = |ev: Event| {
        let _ = tx.send(ev);
        ctx.request_repaint();
    };
    let log = tr.log_fn();
    let total = jobs.len();
    let mut ok = 0;
    for (n, (src, dst)) in jobs.iter().enumerate() {
        let name = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        send(Event::File { n, total, name: name.clone() });
        let result = run(src, dst, &mut tr, resume, &mut |done, lines, key_no| {
            send(Event::Progress { n, total, done, lines, key_no });
        });
        match result {
            Ok(()) => {
                ok += 1;
                log(&format!("✔ 완료: {}", dst.display()));
            }
            Err(TranslateError::Cancelled) => {
                log("■ 취소됨 (같은 파일을 다시 시작하면 이어서 번역합니다)");
                break;
            }
            Err(e) => log(&format!("✘ 실패 [{name}]: {e}")),
        }
    }
    send(Event::Finished { ok, total });
}

impl eframe::App for App {
    /// 중앙 패널이 없어 창 바탕은 clear_color 로 칠해진다 (기본값은 반투명 검정).
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Color32::from_rgb(0xF0, 0xF0, 0xF0).to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events();

        // 종료 확인: 번역 중이면 한 번 물어본다.
        if ctx.input(|i| i.viewport().close_requested()) && self.busy && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_exit = true;
        }
        if self.confirm_exit {
            egui::Window::new("종료").collapsible(false).resizable(false).show(&ctx, |ui| {
                ui.label("번역 중입니다. 종료할까요?\n(진행분은 저장되어 이어서 번역할 수 있습니다)");
                ui.horizontal(|ui| {
                    if ui.button("종료").clicked() {
                        if let Some(c) = &self.cancel {
                            c.store(true, Ordering::SeqCst);
                        }
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("계속 번역").clicked() {
                        self.confirm_exit = false;
                    }
                });
            });
        }

        egui::Frame::NONE.inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
            self.ui_keys(ui);
            self.ui_files(ui);
            self.ui_options(ui);

            ui.horizontal(|ui| {
                let h = 26.0;
                if ui
                    .add_enabled(!self.busy, egui::Button::new("번역 시작").min_size(vec2(72.0, h)))
                    .clicked()
                {
                    self.start();
                }
                if ui
                    .add_enabled(self.busy, egui::Button::new("취소").min_size(vec2(72.0, h)))
                    .clicked()
                {
                    self.cancel();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("저장 폴더 열기").min_size(vec2(0.0, h))).clicked() {
                        self.open_out();
                    }
                });
            });
            ui.spacing_mut().item_spacing.y = 4.0;
            progress_bar(ui, self.bar_file);
            progress_bar(ui, self.bar_all);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(&self.status);

            // 로그: 남은 높이를 모두 차지하는 흰 상자
            let h = (ui.available_height() - 6.0).max(80.0);
            egui::Frame::NONE
                .fill(Color32::WHITE)
                .stroke(Stroke::new(1.0, WIDGET_BORDER))
                .inner_margin(Margin::same(3))
                .show(ui, |ui| {
                    ui.set_min_size(vec2(ui.available_width(), h - 8.0));
                    egui::ScrollArea::vertical()
                        .id_salt("log")
                        .stick_to_bottom(true)
                        .auto_shrink(false)
                        .max_height(h - 8.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            for line in &self.log {
                                ui.add(egui::Label::new(egui::RichText::new(line).monospace()).wrap());
                            }
                        });
                });
        });
    }
}

/// 창 아이콘 (Python 판의 gemini.ico). 디코딩에 실패하면 기본 아이콘을 쓴다.
fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../../gemini.ico")).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData { rgba: img.into_raw(), width, height })
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Gemini SRT 한국어 번역기")
        .with_inner_size([780.0, 740.0])
        .with_min_inner_size([660.0, 660.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Gemini SRT 한국어 번역기",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
