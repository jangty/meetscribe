use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SttConfig {
    /// OpenAI 호환 base URL (예: http://stt.internal:8000/v1)
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// ISO-639-1 (빈 값이면 자동 감지)
    pub language: String,
    /// 용어집/고유명사 힌트 (Whisper prompt)
    pub prompt: String,
    /// 파일 받아쓰기 시 청크 길이(초)
    pub chunk_seconds: u32,
    /// 동시 요청 수
    pub concurrency: u32,
    /// 추가 form 필드 (JSON object 문자열). 예: {"diarize": true}
    pub extra_params: String,
    pub timeout_sec: u64,
    pub insecure_tls: bool,
}

impl Default for SttConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            language: "ko".into(),
            prompt: String::new(),
            chunk_seconds: 300,
            concurrency: 2,
            extra_params: String::new(),
            timeout_sec: 600,
            insecure_tls: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    /// 모델 컨텍스트 길이(토큰). 긴 회의는 이 값에 맞춰 분할 요약한다.
    pub context_tokens: u32,
    pub max_output_tokens: u32,
    /// 추가 body 필드 (JSON object 문자열). 예: {"chat_template_kwargs":{"enable_thinking":false}}
    pub extra_params: String,
    pub timeout_sec: u64,
    pub insecure_tls: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            temperature: 0.2,
            context_tokens: 16384,
            max_output_tokens: 4096,
            extra_params: String::new(),
            timeout_sec: 900,
            insecure_tls: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct RecordingConfig {
    /// 빈 값이면 시스템 기본 장치
    pub input_device: String,
    pub output_device: String,
    pub capture_mic: bool,
    /// 시스템 소리(상대방 음성) 캡처 - WASAPI loopback
    pub capture_system: bool,
    /// "source": 마이크/시스템 소리로 구분, "stt": STT 서버가 준 화자, "none"
    pub speaker_mode: String,
    pub my_name: String,
    pub other_name: String,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            input_device: String::new(),
            output_device: String::new(),
            capture_mic: true,
            capture_system: true,
            speaker_mode: "source".into(),
            my_name: "나".into(),
            other_name: "상대방".into(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LiveConfig {
    /// 녹음 중 실시간 받아쓰기
    pub transcribe: bool,
    /// 실시간 청크 기준 길이(초). 이 길이 이후 첫 침묵에서 끊고, 2배 길이에서 강제로 끊는다.
    pub chunk_seconds: u32,
    /// 녹음 중 실시간 회의록 갱신
    pub minutes: bool,
    pub minutes_interval_sec: u32,
    /// 녹음 종료 시 최종 회의록 자동 생성
    pub auto_minutes_on_stop: bool,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            transcribe: true,
            chunk_seconds: 12,
            minutes: true,
            minutes_interval_sec: 180,
            auto_minutes_on_stop: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Template {
    pub id: String,
    pub name: String,
    /// 회의록 구조/작성 지침 (마크다운)
    pub instructions: String,
    #[serde(skip_deserializing)]
    pub builtin: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub stt: SttConfig,
    pub llm: LlmConfig,
    pub recording: RecordingConfig,
    pub live: LiveConfig,
    /// 사용자 정의 템플릿
    pub templates: Vec<Template>,
    pub default_template: String,
    /// 데이터 저장 폴더 (빈 값이면 기본 위치)
    pub data_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            stt: Default::default(),
            llm: Default::default(),
            recording: Default::default(),
            live: Default::default(),
            templates: vec![],
            default_template: "standard".into(),
            data_dir: String::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Config {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// extra_params(JSON object 문자열)를 파싱한다. 빈 문자열은 빈 map.
pub fn parse_extra(s: &str) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    let t = s.trim();
    if t.is_empty() {
        return Ok(Default::default());
    }
    match serde_json::from_str::<serde_json::Value>(t) {
        Ok(serde_json::Value::Object(m)) => Ok(m),
        Ok(_) => anyhow::bail!("추가 파라미터는 JSON object 여야 합니다: {t}"),
        Err(e) => anyhow::bail!("추가 파라미터 JSON 파싱 실패: {e}"),
    }
}

pub fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim().trim_end_matches('/'), path.trim_start_matches('/'))
}
