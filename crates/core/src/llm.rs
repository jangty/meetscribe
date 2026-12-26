//! OpenAI 호환 Chat Completions 클라이언트 (스트리밍).
//! vLLM, Ollama, llama.cpp server, LM Studio, LiteLLM, TGI 등 온프렘 서버와 호환.

use crate::config::{join_url, parse_extra, LlmConfig};
use crate::stt::{friendly_http_error, http_client, snippet};
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct Msg {
    pub role: &'static str,
    pub content: String,
}

impl Msg {
    pub fn system(c: impl Into<String>) -> Self {
        Self { role: "system", content: c.into() }
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self { role: "user", content: c.into() }
    }
}

pub struct LlmClient {
    http: reqwest::Client,
    cfg: LlmConfig,
    extra: serde_json::Map<String, Value>,
}

/// GET {base}/models -> 모델 ID 목록
pub async fn list_models(base_url: &str, api_key: &str, insecure: bool) -> Result<Vec<String>> {
    let url = join_url(base_url, "models");
    let mut req = http_client(15, insecure)?.get(&url);
    if !api_key.trim().is_empty() {
        req = req.bearer_auth(api_key.trim());
    }
    let resp = req.send().await.map_err(|e| anyhow!(friendly_http_error(&e, &url)))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!("모델 목록 조회 실패 {}: {}", status.as_u16(), snippet(&body)));
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| anyhow!("모델 목록 응답이 JSON 이 아닙니다: {}", snippet(&body)))?;
    let arr = v.get("data").and_then(|d| d.as_array()).or_else(|| v.get("models").and_then(|d| d.as_array())).or_else(|| v.as_array());
    let mut ids: Vec<String> = arr
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    m.get("id").or_else(|| m.get("name")).and_then(|i| i.as_str()).map(String::from).or_else(|| m.as_str().map(String::from))
                })
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    Ok(ids)
}

impl LlmClient {
    pub fn new(cfg: &LlmConfig) -> Result<Self> {
        if cfg.base_url.trim().is_empty() {
            return Err(anyhow!("LLM 서버 주소가 설정되지 않았습니다 (설정 > AI 모델)"));
        }
        if cfg.model.trim().is_empty() {
            return Err(anyhow!("LLM 모델이 선택되지 않았습니다 (설정 > AI 모델)"));
        }
        Ok(Self { http: http_client(cfg.timeout_sec, cfg.insecure_tls)?, extra: parse_extra(&cfg.extra_params)?, cfg: cfg.clone() })
    }

    pub fn cfg(&self) -> &LlmConfig {
        &self.cfg
    }

    /// 입력에 쓸 수 있는 대략적인 글자 수 예산. (한국어 기준 보수적으로 1글자 ≈ 1.2토큰)
    pub fn input_char_budget(&self) -> usize {
        let ctx = self.cfg.context_tokens.max(2048) as i64;
        let out = (self.cfg.max_output_tokens as i64).min(ctx / 2);
        (((ctx - out - 600) as f64 / 1.2) as usize).max(1500)
    }

    /// 스트리밍 chat. on_delta 에는 (<think> 블록이 제거된) 텍스트 조각이 전달된다.
    pub async fn chat(
        &self,
        messages: &[Msg],
        on_delta: &mut (dyn FnMut(&str) + Send),
        cancel: &AtomicBool,
    ) -> Result<String> {
        let url = join_url(&self.cfg.base_url, "chat/completions");
        let mut body = json!({
            "model": self.cfg.model,
            "messages": messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
            "temperature": self.cfg.temperature,
            "stream": true,
        });
        if self.cfg.max_output_tokens > 0 {
            body["max_tokens"] = json!(self.cfg.max_output_tokens);
        }
        for (k, v) in &self.extra {
            body[k.as_str()] = v.clone();
        }
        let mut req = self.http.post(&url).json(&body);
        if !self.cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(self.cfg.api_key.trim());
        }
        let resp = req.send().await.map_err(|e| anyhow!(friendly_http_error(&e, &url)))?;
        let status = resp.status();
        if !status.is_success() {
            let b = resp.text().await.unwrap_or_default();
            let hint = match status.as_u16() {
                401 | 403 => " (힌트: API 키 확인)",
                404 => " (힌트: base URL 의 /v1 경로와 모델 이름 확인)",
                400 if b.contains("context") || b.contains("maximum") => " (힌트: 설정의 컨텍스트 길이를 모델에 맞게 줄이세요)",
                _ => "",
            };
            return Err(anyhow!("LLM 서버 오류 {}: {}{}", status.as_u16(), snippet(&b), hint));
        }
        let is_sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|c| c.contains("event-stream"))
            .unwrap_or(false);

        let mut filter = ThinkFilter::default();
        let mut full = String::new();
        if !is_sse {
            // stream 을 무시하고 일반 JSON 으로 응답하는 서버
            let b = resp.text().await?;
            if b.trim_start().starts_with("data:") {
                for line in b.lines() {
                    if let Some(d) = sse_delta(line) {
                        let vis = filter.feed(&d);
                        on_delta(&vis);
                        full.push_str(&vis);
                    }
                }
            } else {
                let v: Value = serde_json::from_str(&b).map_err(|_| anyhow!("LLM 응답 파싱 실패: {}", snippet(&b)))?;
                let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
                let vis = filter.feed(&content);
                on_delta(&vis);
                full.push_str(&vis);
            }
        } else {
            let mut stream = resp.bytes_stream();
            let mut buf: Vec<u8> = Vec::new();
            'outer: while let Some(chunk) = stream.next().await {
                if cancel.load(Ordering::Relaxed) {
                    return Err(anyhow!("취소됨"));
                }
                let chunk = chunk.map_err(|e| anyhow!("LLM 스트림 오류: {e}"))?;
                buf.extend_from_slice(&chunk);
                while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=nl).collect();
                    let line = String::from_utf8_lossy(&line);
                    let line = line.trim();
                    if line == "data: [DONE]" || line == "data:[DONE]" {
                        break 'outer;
                    }
                    if let Some(d) = sse_delta(line) {
                        let vis = filter.feed(&d);
                        if !vis.is_empty() {
                            on_delta(&vis);
                            full.push_str(&vis);
                        }
                    }
                }
            }
        }
        let tail = filter.finish();
        if !tail.is_empty() {
            on_delta(&tail);
            full.push_str(&tail);
        }
        let cleaned = clean_output(&full);
        if cleaned.trim().is_empty() {
            return Err(anyhow!("LLM 이 빈 응답을 반환했습니다 (max_tokens 가 추론(thinking)에 모두 소진되었을 수 있습니다)"));
        }
        Ok(cleaned)
    }

    pub async fn chat_simple(&self, messages: &[Msg], cancel: &AtomicBool) -> Result<String> {
        self.chat(messages, &mut |_| {}, cancel).await
    }
}

fn sse_delta(line: &str) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let v: Value = serde_json::from_str(data).ok()?;
    let c = &v["choices"][0];
    c["delta"]["content"]
        .as_str()
        .or_else(|| c["message"]["content"].as_str())
        .or_else(|| c["text"].as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// 스트리밍 중 `<think>...</think>` (추론 모델의 사고 과정) 를 걸러낸다.
#[derive(Default)]
pub struct ThinkFilter {
    buf: String,
    in_think: bool,
    started: bool,
}

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

fn partial_suffix(s: &str, tag: &str) -> usize {
    // s 의 접미사 중 tag 의 접두사와 일치하는 가장 긴 길이(byte)
    for n in (1..tag.len()).rev() {
        if s.len() >= n && s.is_char_boundary(s.len() - n) && s[s.len() - n..] == tag[..n] {
            return n;
        }
    }
    0
}

impl ThinkFilter {
    pub fn feed(&mut self, chunk: &str) -> String {
        self.buf.push_str(chunk);
        let mut out = String::new();
        loop {
            if self.in_think {
                if let Some(i) = self.buf.find(CLOSE) {
                    self.buf = self.buf[i + CLOSE.len()..].trim_start().to_string();
                    self.in_think = false;
                } else {
                    let keep = partial_suffix(&self.buf, CLOSE);
                    self.buf = self.buf[self.buf.len() - keep..].to_string();
                    break;
                }
            } else if let Some(i) = self.buf.find(OPEN) {
                out.push_str(&self.buf[..i]);
                self.buf = self.buf[i + OPEN.len()..].to_string();
                self.in_think = true;
            } else {
                let keep = partial_suffix(&self.buf, OPEN);
                let cut = self.buf.len() - keep;
                out.push_str(&self.buf[..cut]);
                self.buf = self.buf[cut..].to_string();
                break;
            }
        }
        if !self.started {
            // 선행 공백 제거
            let t = out.trim_start();
            if t.is_empty() {
                return String::new();
            }
            self.started = true;
            return t.to_string();
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.in_think {
            self.buf.clear();
            String::new()
        } else {
            std::mem::take(&mut self.buf)
        }
    }
}

/// 최종 출력 정리: 여는 태그 없는 `</think>`, 전체를 감싼 코드펜스 제거.
pub fn clean_output(s: &str) -> String {
    let mut t = s.trim();
    if let Some(i) = t.rfind(CLOSE) {
        t = t[i + CLOSE.len()..].trim();
    }
    for fence in ["```markdown", "```md", "```json", "```"] {
        if let Some(rest) = t.strip_prefix(fence) {
            if let Some(inner) = rest.trim_end().strip_suffix("```") {
                // 내부에 다른 코드펜스가 없을 때(=전체를 감싼 경우)만 벗긴다
                if !inner.contains("```") {
                    return inner.trim().to_string();
                }
            }
            break;
        }
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn think_filter_streaming() {
        let mut f = ThinkFilter::default();
        let mut out = String::new();
        for c in ["\n<thi", "nk>고민 중", "...</th", "ink>\n\n# 회의록", "\n- 항목 <b", ">"] {
            out.push_str(&f.feed(c));
        }
        out.push_str(&f.finish());
        assert_eq!(out, "# 회의록\n- 항목 <b>");
    }

    #[test]
    fn clean_output_cases() {
        assert_eq!(clean_output("생각...</think>\n# 제목"), "# 제목");
        assert_eq!(clean_output("```markdown\n# 제목\n- a\n```"), "# 제목\n- a");
        let with_code = "```\ncode\n```\ntext\n```\nmore\n```";
        assert_eq!(clean_output(with_code), with_code);
        assert_eq!(clean_output("  # 그대로  "), "# 그대로");
    }

    #[test]
    fn sse_parsing() {
        assert_eq!(sse_delta(r#"data: {"choices":[{"delta":{"content":"안녕"}}]}"#).unwrap(), "안녕");
        assert!(sse_delta(r#"data: {"choices":[{"delta":{"reasoning_content":"x"}}]}"#).is_none());
        assert!(sse_delta(": keep-alive").is_none());
    }
}
