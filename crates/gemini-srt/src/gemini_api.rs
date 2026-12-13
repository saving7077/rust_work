//! Gemini REST API 클라이언트 (공식 Rust SDK 가 없어 reqwest 로 직접 호출).

use crate::models::sort_models;
use crate::translator::{ApiError, Backend};
use serde_json::{Value, json};
use std::time::Duration;

const BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

pub struct GeminiApi {
    client: reqwest::blocking::Client,
}

impl GeminiApi {
    pub fn new() -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { client })
    }

    fn get(&self, url: &str, key: &str) -> Result<Value, ApiError> {
        let resp = self.client.get(url).header("x-goog-api-key", key).send().map_err(net_err)?;
        parse(resp)
    }

    /// generateContent 를 지원하는 Gemini 텍스트 모델 목록 (오름차순). 실패하면 Err.
    pub fn fetch_models(&self, api_key: &str) -> Result<Vec<String>, String> {
        let mut names: Vec<String> = Vec::new();
        let mut token = String::new();
        loop {
            let mut url = format!("{BASE}/models?pageSize=1000");
            if !token.is_empty() {
                url += &format!("&pageToken={token}");
            }
            let v = self.get(&url, api_key).map_err(|e| e.to_string())?;
            for m in v["models"].as_array().into_iter().flatten() {
                let supports = m["supportedGenerationMethods"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x == "generateContent"));
                if let (true, Some(name)) = (supports, m["name"].as_str()) {
                    names.push(name.to_string());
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
        key: &str,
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
            .post(format!("{BASE}/models/{model}:generateContent"))
            .header("x-goog-api-key", key)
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
