//! MeetScribe core: 녹음, 받아쓰기(STT), 회의록 생성(LLM), 저장소.
//! UI(Tauri)와 분리되어 있어 CLI/테스트에서 그대로 사용할 수 있다.

pub mod audio;
pub mod config;
pub mod decode;
pub mod live;
pub mod llm;
pub mod minutes;
pub mod pipeline;
pub mod recorder;
pub mod store;
pub mod stt;
pub mod wav;

use std::sync::Arc;

/// UI 로 이벤트를 내보내는 추상화. Tauri 에서는 AppHandle::emit 으로 연결된다.
pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: serde_json::Value);
}

pub type Sink = Arc<dyn EventSink>;

/// 이벤트를 버리는 sink (CLI/테스트용).
pub struct NullSink;
impl EventSink for NullSink {
    fn emit(&self, _event: &str, _payload: serde_json::Value) {}
}

pub use pipeline::Core;
