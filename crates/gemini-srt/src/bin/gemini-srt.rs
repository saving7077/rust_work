//! 헤드리스 CLI:  gemini-srt movie.en.srt [-o movie.ko.srt] [-p PROJECT1 -p PROJECT2 -p PROJECT3]
//!
//! Google Cloud 프로젝트 ID 우선순위: -p/--project(여러 번 지정 가능) > 환경변수 GOOGLE_CLOUD_PROJECT,
//! GOOGLE_CLOUD_PROJECT2, GOOGLE_CLOUD_PROJECT3 > 저장된 설정(~/.gemini_srt/config.json).
//! 인증은 `gcloud auth login` 또는 GOOGLE_OAUTH_ACCESS_TOKEN (Vertex AI).

use clap::Parser;
use gemini_srt::gemini_api::GeminiApi;
use gemini_srt::srt::default_output;
use gemini_srt::store::{self, KEY_SLOTS};
use gemini_srt::translator::{TranslateError, Translator, run, stdout_log};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::Ordering;

#[derive(Parser)]
#[command(name = "gemini-srt", about = "영어/일본어 SRT -> 한국어 SRT (Gemini)")]
struct Args {
    /// 원본 .srt
    input: PathBuf,
    /// 출력 경로 (기본: <이름>.ko.srt)
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Google Cloud 프로젝트 ID (최대 3개, 반복 지정)
    #[arg(short = 'p', long = "project")]
    api_key: Vec<String>,
    /// 지정한 프로젝트 ID를 설정 파일에 저장
    #[arg(long)]
    save_keys: bool,
    #[arg(short, long)]
    model: Option<String>,
    #[arg(short, long)]
    batch_size: Option<usize>,
    /// 0 이면 컨텍스트 미사용
    #[arg(short, long)]
    context_size: Option<usize>,
    /// 작품 설명/용어/말투 지시
    #[arg(short, long)]
    description: Option<String>,
    #[arg(short, long)]
    temperature: Option<f64>,
    /// 이전 진행분 무시하고 처음부터
    #[arg(long)]
    no_resume: bool,
}

fn main() -> ExitCode {
    let mut cfg = store::load();
    let a = Args::parse();

    let env: Vec<String> = ["GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_PROJECT2", "GOOGLE_CLOUD_PROJECT3"]
        .iter()
        .filter_map(|n| std::env::var(n).ok())
        .collect();
    let mut keys = store::clean_keys(a.api_key.iter().map(String::as_str));
    if keys.is_empty() {
        keys = store::clean_keys(env.iter().map(String::as_str));
    }
    if keys.is_empty() {
        keys = store::clean_keys(cfg.api_keys.iter().map(String::as_str));
    }
    keys.truncate(KEY_SLOTS);
    if keys.is_empty() {
        eprintln!("프로젝트 ID가 없습니다. -p 로 지정하거나 GUI 에서 저장하세요.");
        return ExitCode::from(2);
    }
    if !a.input.is_file() {
        eprintln!("파일 없음: {}", a.input.display());
        return ExitCode::from(2);
    }
    if a.save_keys && !a.api_key.is_empty() {
        cfg.api_keys = store::pad_keys(keys.clone());
        if let Err(e) = store::save(&cfg) {
            eprintln!("설정 저장 실패: {e}");
        }
    }

    let dst = a.output.clone().unwrap_or_else(|| default_output(&a.input));
    let model = a.model.unwrap_or_else(|| {
        if cfg.model.is_empty() { store::DEFAULT_MODEL.into() } else { cfg.model.clone() }
    });
    let api = match GeminiApi::new() {
        Ok(api) => api,
        Err(e) => {
            eprintln!("오류: {e}");
            return ExitCode::from(1);
        }
    };
    let mut tr = match Translator::new(
        Box::new(api),
        &keys,
        &model,
        a.batch_size.unwrap_or(cfg.batch),
        a.context_size.unwrap_or(cfg.context),
        &a.description.unwrap_or(cfg.description.clone()),
        a.temperature.unwrap_or(cfg.temperature),
        stdout_log(),
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("오류: {e}");
            return ExitCode::from(1);
        }
    };

    // Ctrl+C: 진행 중인 요청이 끝나면 멈춘다 (진행분은 저장되어 있다)
    let cancel = tr.cancel_handle();
    let _ = ctrlc::set_handler(move || cancel.store(true, Ordering::SeqCst));

    match run(&a.input, &dst, &mut tr, !a.no_resume, &mut |_, _, _| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(TranslateError::Cancelled) => {
            println!("\n중단됨. 같은 명령을 다시 실행하면 이어서 번역합니다.");
            ExitCode::from(130)
        }
        Err(e) => {
            eprintln!("오류: {e}");
            ExitCode::from(1)
        }
    }
}
