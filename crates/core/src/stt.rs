//! OpenAI 호환 STT 클라이언트 (POST {base}/audio/transcriptions).
//! faster-whisper-server(speaches), whisper.cpp server, vLLM, LocalAI 등 온프렘 서버와 호환.

use crate::audio::{rms_i16, SILENCE_RMS};
use crate::config::{join_url, parse_extra, SttConfig};
use crate::wav::{encode_wav, SAMPLE_RATE};
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct SttSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: String,
}

pub struct SttClient {
    http: reqwest::Client,
    cfg: SttConfig,
    extra: serde_json::Map<String, Value>,
    /// verbose_json 을 지원하지 않는 서버면 json 으로 전환
    plain_json: AtomicBool,
}

pub fn http_client(timeout_sec: u64, insecure: bool) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_sec.max(10)))
        .connect_timeout(Duration::from_secs(10))
        .danger_accept_invalid_certs(insecure)
        .build()?)
}

pub fn friendly_http_error(e: &reqwest::Error, url: &str) -> String {
    if e.is_connect() {
        format!("서버에 연결할 수 없습니다 ({url}). 주소와 서버 상태를 확인하세요.")
    } else if e.is_timeout() {
        format!("응답 시간 초과 ({url})")
    } else {
        format!("요청 실패 ({url}): {e}")
    }
}

impl SttClient {
    pub fn new(cfg: &SttConfig) -> Result<Self> {
        if cfg.base_url.trim().is_empty() {
            return Err(anyhow!("STT 서버 주소가 설정되지 않았습니다 (설정 > 음성 인식)"));
        }
        if cfg.model.trim().is_empty() {
            return Err(anyhow!("STT 모델이 설정되지 않았습니다 (설정 > 음성 인식)"));
        }
        Ok(Self {
            http: http_client(cfg.timeout_sec, cfg.insecure_tls)?,
            extra: parse_extra(&cfg.extra_params)?,
            cfg: cfg.clone(),
            plain_json: AtomicBool::new(false),
        })
    }

    async fn request(&self, wav: &[u8], prompt: &str, format: &str) -> Result<(u16, String)> {
        let url = join_url(&self.cfg.base_url, "audio/transcriptions");
        let part = reqwest::multipart::Part::bytes(wav.to_vec()).file_name("audio.wav").mime_str("audio/wav")?;
        let mut form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("model", self.cfg.model.clone())
            .text("response_format", format.to_string())
            .text("temperature", "0");
        if format == "verbose_json" {
            form = form.text("timestamp_granularities[]", "segment");
        }
        if !self.cfg.language.trim().is_empty() {
            form = form.text("language", self.cfg.language.trim().to_string());
        }
        if !prompt.trim().is_empty() {
            form = form.text("prompt", prompt.to_string());
        }
        for (k, v) in &self.extra {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            form = form.text(k.clone(), s);
        }
        let mut req = self.http.post(&url).multipart(form);
        if !self.cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(self.cfg.api_key.trim());
        }
        let resp = req.send().await.map_err(|e| anyhow!(friendly_http_error(&e, &url)))?;
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        Ok((status, body))
    }

    /// 16kHz mono 샘플을 받아쓴다. 타임스탬프는 청크 기준(0부터).
    pub async fn transcribe(&self, samples: &[i16], prompt: &str) -> Result<Vec<SttSegment>> {
        let duration = samples.len() as f64 / SAMPLE_RATE as f64;
        let wav = encode_wav(samples);
        let full_prompt = match (self.cfg.prompt.trim(), prompt.trim()) {
            ("", p) => p.to_string(),
            (g, "") => g.to_string(),
            (g, p) => format!("{g} {p}"),
        };
        let mut last_err = anyhow!("STT 요청 실패");
        let backoff = [2u64, 5, 12];
        for attempt in 0..=backoff.len() {
            let format = if self.plain_json.load(Ordering::Relaxed) { "json" } else { "verbose_json" };
            match self.request(&wav, &full_prompt, format).await {
                Ok((200..=299, body)) => {
                    let segs = parse_response(&body, duration);
                    return Ok(clean_segments(segs, samples, duration));
                }
                Ok((code @ (400 | 415 | 422), body)) if format == "verbose_json" => {
                    // verbose_json 미지원 서버 -> json 으로 한 번 더
                    self.plain_json.store(true, Ordering::Relaxed);
                    last_err = anyhow!("STT 서버 오류 {code}: {}", snippet(&body));
                    continue;
                }
                Ok((code, body)) => {
                    last_err = anyhow!("STT 서버 오류 {code}: {}{}", snippet(&body), hint(code, &self.cfg.base_url));
                    if !(code == 429 || code >= 500) {
                        return Err(last_err);
                    }
                }
                Err(e) => last_err = e,
            }
            if let Some(s) = backoff.get(attempt) {
                tokio::time::sleep(Duration::from_secs(*s)).await;
            }
        }
        Err(last_err)
    }
}

fn hint(code: u16, base: &str) -> String {
    match code {
        404 if !base.trim_end_matches('/').ends_with("/v1") => {
            " (힌트: base URL 끝에 /v1 이 필요한지, 모델 이름이 맞는지 확인하세요)".into()
        }
        404 => " (힌트: 모델 이름 또는 엔드포인트 경로를 확인하세요)".into(),
        401 | 403 => " (힌트: API 키를 확인하세요)".into(),
        413 => " (힌트: 설정에서 청크 길이를 줄이세요)".into(),
        _ => String::new(),
    }
}

pub fn snippet(body: &str) -> String {
    let t: String = body.trim().chars().take(300).collect();
    t
}

/// verbose_json / json / diarized 응답을 모두 처리한다.
pub fn parse_response(body: &str, duration: f64) -> Vec<SttSegment> {
    let v: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        // response_format=text 로 응답하는 서버
        Err(_) => return split_text(body.trim(), duration),
    };
    if let Some(arr) = v.get("segments").and_then(|s| s.as_array()) {
        let segs: Vec<SttSegment> = arr
            .iter()
            .filter_map(|s| {
                let text = s.get("text")?.as_str()?.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                if s.get("no_speech_prob").and_then(|x| x.as_f64()).unwrap_or(0.0) > 0.9 {
                    return None;
                }
                let start = s.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0);
                let end = s.get("end").and_then(|x| x.as_f64()).unwrap_or(start);
                let speaker = match s.get("speaker") {
                    Some(Value::String(x)) => x.clone(),
                    Some(Value::Number(n)) => format!("화자 {n}"),
                    _ => String::new(),
                };
                Some(SttSegment { start, end, text, speaker })
            })
            .collect();
        if !segs.is_empty() || arr.is_empty() {
            return segs;
        }
    }
    let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("").trim();
    split_text(text, duration)
}

/// 타임스탬프가 없는 텍스트를 문장 단위로 나누고 글자 수에 비례해 시간을 배분한다.
fn split_text(text: &str, duration: f64) -> Vec<SttSegment> {
    if text.is_empty() {
        return vec![];
    }
    let mut sentences: Vec<String> = vec![];
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if matches!(ch, '.' | '?' | '!' | '。' | '\n') && cur.trim().chars().count() >= 8 {
            sentences.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        sentences.push(cur.trim().to_string());
    }
    let total: usize = sentences.iter().map(|s| s.chars().count()).sum::<usize>().max(1);
    let mut t = 0.0;
    sentences
        .into_iter()
        .map(|s| {
            let d = duration * s.chars().count() as f64 / total as f64;
            let seg = SttSegment { start: t, end: t + d, text: s, speaker: String::new() };
            t += d;
            seg
        })
        .collect()
}

/// 범위 보정, 무음 구간 환각 제거, 연속 반복 제거.
fn clean_segments(segs: Vec<SttSegment>, samples: &[i16], duration: f64) -> Vec<SttSegment> {
    let mut out: Vec<SttSegment> = vec![];
    let mut repeat = 0;
    for mut s in segs {
        s.start = s.start.clamp(0.0, duration);
        s.end = s.end.clamp(s.start, duration);
        let a = (s.start * SAMPLE_RATE as f64) as usize;
        let b = ((s.end * SAMPLE_RATE as f64) as usize).min(samples.len());
        if b > a + SAMPLE_RATE as usize / 5 && rms_i16(&samples[a..b]) < SILENCE_RMS * 0.6 {
            continue; // 무음 구간에 생성된 텍스트
        }
        if let Some(prev) = out.last() {
            if prev.text == s.text {
                repeat += 1;
                if repeat >= 2 {
                    continue; // 같은 문장 3회 이상 반복
                }
            } else {
                repeat = 0;
            }
        }
        out.push(s);
    }
    out
}

/// 소스 레벨(mic/system)로 화자를 추정한다. levels 는 start_sec 기준 100ms 블록.
pub fn label_by_source(start: f64, end: f64, levels: &[(u8, u8)], my_name: &str, other_name: &str) -> String {
    let a = (start * 10.0).floor().max(0.0) as usize;
    let b = ((end * 10.0).ceil() as usize).min(levels.len());
    if a >= b {
        return String::new();
    }
    let (mut em, mut es) = (0.0f64, 0.0f64);
    for (m, s) in &levels[a..b] {
        em += (crate::audio::dequantize_level(*m) as f64).powi(2);
        es += (crate::audio::dequantize_level(*s) as f64).powi(2);
    }
    let n = (b - a) as f64;
    let th = (SILENCE_RMS as f64 * 0.5).powi(2);
    let (em, es) = (em / n, es / n);
    // 스피커 사용 시 마이크에 상대방 소리가 섞이므로 system 쪽에 가중치를 둔다
    if es > th && es >= em * 0.5 {
        other_name.to_string()
    } else if em > th {
        my_name.to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_verbose_json_with_speaker() {
        let body = r#"{"text":"a b","segments":[
            {"start":0.0,"end":2.5,"text":" 안녕하세요 ","speaker":"SPEAKER_00"},
            {"start":2.5,"end":4.0,"text":"","speaker":"SPEAKER_01"},
            {"start":4.0,"end":5.0,"text":"잡음","no_speech_prob":0.95},
            {"start":5.0,"end":7.0,"text":"네 시작하죠","speaker":1}]}"#;
        let s = parse_response(body, 10.0);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].text, "안녕하세요");
        assert_eq!(s[0].speaker, "SPEAKER_00");
        assert_eq!(s[1].speaker, "화자 1");
    }

    #[test]
    fn parses_plain_json_and_text() {
        let s = parse_response(r#"{"text":"첫 번째 문장입니다. 두 번째 문장도 있습니다. 끝"}"#, 30.0);
        assert_eq!(s.len(), 3);
        assert!((s.last().unwrap().end - 30.0).abs() < 1e-6);
        assert!(s[1].start > 0.0);
        assert_eq!(parse_response("그냥 텍스트 응답", 5.0).len(), 1);
        assert!(parse_response(r#"{"text":""}"#, 5.0).is_empty());
    }

    #[test]
    fn cleans_hallucinations() {
        let mut samples = vec![0i16; SAMPLE_RATE as usize * 10];
        for (i, s) in samples.iter_mut().enumerate().take(SAMPLE_RATE as usize * 5) {
            *s = ((i as f32 * 0.2).sin() * 6000.0) as i16;
        }
        let seg = |a: f64, b: f64, t: &str| SttSegment { start: a, end: b, text: t.into(), speaker: String::new() };
        let out = clean_segments(
            vec![seg(0.0, 1.0, "네"), seg(1.0, 2.0, "네"), seg(2.0, 3.0, "네"), seg(3.0, 4.0, "네"),
                 seg(4.0, 5.0, "좋습니다"), seg(6.0, 9.0, "시청해주셔서 감사합니다"), seg(9.0, 99.0, "x")],
            &samples, 10.0);
        let texts: Vec<&str> = out.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["네", "네", "좋습니다"]);
    }

    #[test]
    fn labels_by_source() {
        let q = crate::audio::quantize_level;
        let levels = vec![(q(0.1), q(0.0)), (q(0.1), q(0.0)), (q(0.02), q(0.2)), (q(0.02), q(0.2)), (0, 0)];
        assert_eq!(label_by_source(0.0, 0.2, &levels, "나", "상대방"), "나");
        assert_eq!(label_by_source(0.2, 0.4, &levels, "나", "상대방"), "상대방");
        assert_eq!(label_by_source(0.4, 0.5, &levels, "나", "상대방"), "");
        assert_eq!(label_by_source(3.0, 4.0, &levels, "나", "상대방"), "");
    }
}
