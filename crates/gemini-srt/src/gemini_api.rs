//! Vertex AI(Google Cloud 프로젝트 ID) 기반 Gemini REST 클라이언트 (reqwest 로 직접 호출).
//!
//! 인증: 환경변수 GOOGLE_OAUTH_ACCESS_TOKEN, 없으면 `gcloud auth print-access-token`
//! (사전에 `gcloud auth login` 필요). 리전: GOOGLE_CLOUD_LOCATION (기본 global).

use crate::models::sort_models;
use crate::translator::{ApiError, Backend};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 액세스 토큰 재발급 주기 (토큰 수명은 1시간)
const TOKEN_TTL: Duration = Duration::from_secs(45 * 60);

pub struct GeminiApi {
    client: reqwest::blocking::Client,
    token: Mutex<Option<(String, Instant)>>,
    location: String,
}

fn fetch_token() -> Result<String, ApiError> {
    if let Ok(t) = std::env::var("GOOGLE_OAUTH_ACCESS_TOKEN") {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    use std::os::windows::process::CommandExt;
    // 설치 직후엔 PATH 가 갱신되지 않았을 수 있어 기본 설치 위치도 찾는다
    let mut exe = std::path::PathBuf::from("gcloud.cmd");
    for var in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(base) = std::env::var(var) {
            let c = std::path::Path::new(&base).join(r"Google\Cloud SDK\google-cloud-sdkin\gcloud.cmd");
            if c.is_file() {
                exe = c;
                break;
            }
        }
    }
    let unauth = |m: String| ApiError { code: Some(401), message: format!("unauthenticated: {m}") };
    let out = std::process::Command::new("cmd")
        .arg("/C")
        .arg(&exe)
        .args(["auth", "print-access-token"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .map_err(|e| unauth(format!("gcloud 실행 실패: {e}")))?;
    let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || tok.is_empty() {
        // 9009 = 명령을 찾을 수 없음 (stderr 는 CP949 라 깨지므로 출력하지 않는다)
        return Err(unauth(if out.status.code() == Some(9009) {
            "gcloud 가 설치되어 있지 않습니다. Google Cloud CLI 설치 후 `gcloud auth login` 을 실행하세요.".into()
        } else {
            "gcloud 토큰 발급 실패. 터미널에서 `gcloud auth login` 을 실행하세요.".into()
        }));
    }
    Ok(tok)
}

impl GeminiApi {
    pub fn new() -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| e.to_string())?;
        let location = std::env::var("GOOGLE_CLOUD_LOCATION")
            .ok()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| "global".into());
        Ok(Self { client, token: Mutex::new(None), location })
    }

    fn token(&self) -> Result<String, ApiError> {
        let mut g = self.token.lock().unwrap();
        if let Some((t, at)) = g.as_ref() {
            if at.elapsed() < TOKEN_TTL {
                return Ok(t.clone());
            }
        }
        let t = fetch_token()?;
        *g = Some((t.clone(), Instant::now()));
        Ok(t)
    }

    fn host(&self) -> String {
        match self.location.as_str() {
            "global" => "https://aiplatform.googleapis.com".into(),
            l => format!("https://{l}-aiplatform.googleapis.com"),
        }
    }

    fn get(&self, url: &str, project: &str) -> Result<Value, ApiError> {
        let resp = self
            .client
            .get(url)
            .bearer_auth(self.token()?)
            .header("x-goog-user-project", project)
            .send()
            .map_err(net_err)?;
        parse(resp)
    }

    /// Vertex AI 퍼블리셔(google) 모델 중 Gemini 텍스트 모델 목록 (오름차순). 실패하면 Err.
    pub fn fetch_models(&self, project: &str) -> Result<Vec<String>, String> {
        let mut names: Vec<String> = Vec::new();
        let mut token = String::new();
        loop {
            let mut url = format!("{}/v1beta1/publishers/google/models?pageSize=100", self.host());
            if !token.is_empty() {
                url += &format!("&pageToken={token}");
            }
            let v = self.get(&url, project).map_err(|e| e.to_string())?;
            for m in v["publisherModels"].as_array().into_iter().flatten() {
                if let Some(name) = m["name"].as_str() {
                    names.push(name.rsplit('/').next().unwrap_or(name).to_string());
                }
            }
            match v["nextPageToken"].as_str() {
                Some(t) if !t.is_empty() => token = t.to_string(),
                _ => break,
            }
        }
        let result = sort_models(&names);
        if result.is_empty() {
            return Err("사용 가능한 모델이 없습니다.".into());
        }
        Ok(result)
    }
}

fn net_err(e: reqwest::Error) -> ApiError {
    ApiError { code: None, message: e.to_string() }
}

fn parse(resp: reqwest::blocking::Response) -> Result<Value, ApiError> {
    let status = resp.status();
    let body = resp.text().map_err(net_err)?;
    if !status.is_success() {
        return Err(ApiError { code: Some(status.as_u16()), message: body });
    }
    serde_json::from_str(&body).map_err(|e| ApiError { code: None, message: format!("응답 JSON 오류: {e}") })
}

impl Backend for GeminiApi {
    fn generate(
        &self,
        project: &str,
        model: &str,
        system: &str,
        prompt: &str,
        temperature: f64,
    ) -> Result<String, ApiError> {
        let body = json!({
            "systemInstruction": {"parts": [{"text": system}]},
            "contents": [{"role": "user", "parts": [{"text": prompt}]}],
            "generationConfig": {
                "temperature": temperature,
                "responseMimeType": "application/json",
                "responseSchema": {
                    "type": "ARRAY",
                    "items": {
                        "type": "OBJECT",
                        "properties": {"index": {"type": "INTEGER"}, "text": {"type": "STRING"}},
                        "required": ["index", "text"],
                    },
                },
            },
        });
        let resp = self
            .client
            .post(format!(
                "{}/v1/projects/{project}/locations/{}/publishers/google/models/{model}:generateContent",
                self.host(),
                self.location
            ))
            .bearer_auth(self.token()?)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .map_err(net_err)?;
        let v = parse(resp)?;
        // 첫 후보의 텍스트 파트만 이어 붙인다 (thought 파트 제외)
        let text: String = v["candidates"][0]["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["thought"] != true)
            .filter_map(|p| p["text"].as_str())
            .collect();
        Ok(text)
    }
}
