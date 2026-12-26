// 릴리스 빌드에서 콘솔 창을 띄우지 않는다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use meetscribe_core::config::{Config, LlmConfig, SttConfig, Template};
use meetscribe_core::llm::{LlmClient, Msg};
use meetscribe_core::pipeline::{MinutesOptions, Paths};
use meetscribe_core::recorder::{DeviceList, StartInfo};
use meetscribe_core::store::{Meeting, Transcript};
use meetscribe_core::stt::SttClient;
use meetscribe_core::{Core, EventSink};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::{Emitter, Manager, State};

type Res<T> = Result<T, String>;
type CoreState<'a> = State<'a, Arc<Core>>;

fn e<T>(r: anyhow::Result<T>) -> Res<T> {
    r.map_err(|e| format!("{e:#}"))
}

struct TauriSink(tauri::AppHandle);
impl EventSink for TauriSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
}

#[derive(Serialize)]
struct MeetingDetail {
    meeting: Meeting,
    transcript: Transcript,
    minutes: String,
    notes: String,
    history: Vec<String>,
}

#[derive(Serialize)]
struct AppInfo {
    version: String,
    data_dir: String,
    recording_id: Option<String>,
    running_jobs: Vec<String>,
}

#[tauri::command]
async fn app_info(core: CoreState<'_>) -> Res<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        data_dir: core.data_dir().to_string_lossy().to_string(),
        recording_id: core.recording_id().await,
        running_jobs: core.running_jobs(),
    })
}

#[tauri::command]
fn get_config(core: CoreState<'_>) -> Config {
    core.config()
}

#[tauri::command]
async fn save_config(core: CoreState<'_>, config: Config) -> Res<()> {
    e(core.set_config(config).await)
}

#[tauri::command]
fn list_templates(core: CoreState<'_>) -> Vec<Template> {
    meetscribe_core::minutes::all_templates(&core.config().templates)
}

#[tauri::command]
async fn list_models(base_url: String, api_key: String, insecure_tls: bool) -> Res<Vec<String>> {
    e(meetscribe_core::llm::list_models(&base_url, &api_key, insecure_tls).await)
}

/// 현재 입력값으로 LLM 연결을 시험한다.
#[tauri::command]
async fn test_llm(config: LlmConfig) -> Res<String> {
    let mut cfg = config;
    cfg.max_output_tokens = cfg.max_output_tokens.clamp(1, 256);
    cfg.timeout_sec = 60;
    let llm = e(LlmClient::new(&cfg))?;
    let cancel = AtomicBool::new(false);
    let out = e(llm.chat_simple(&[Msg::user("연결 테스트입니다. \"OK\" 라고만 답하세요.")], &cancel).await)?;
    Ok(out.chars().take(200).collect())
}

/// 현재 입력값으로 STT 연결을 시험한다 (2초짜리 톤 전송).
#[tauri::command]
async fn test_stt(config: SttConfig) -> Res<String> {
    let mut cfg = config;
    cfg.timeout_sec = 60;
    let stt = e(SttClient::new(&cfg))?;
    let samples: Vec<i16> = (0..32000).map(|i| ((i as f32 * 0.05).sin() * 3000.0) as i16).collect();
    let segs = e(stt.transcribe(&samples, "").await)?;
    Ok(format!("연결 성공 (응답 세그먼트 {}개)", segs.len()))
}

#[tauri::command]
async fn list_devices() -> Res<DeviceList> {
    tauri::async_runtime::spawn_blocking(meetscribe_core::recorder::list_devices).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn list_meetings(core: CoreState<'_>) -> Vec<Meeting> {
    core.store().list()
}

#[derive(Serialize)]
struct SearchHit {
    id: String,
    excerpt: String,
}

#[tauri::command]
async fn search_meetings(core: CoreState<'_>, query: String) -> Res<Vec<SearchHit>> {
    let store = core.store();
    tauri::async_runtime::spawn_blocking(move || {
        store.search(&query).into_iter().map(|(id, excerpt)| SearchHit { id, excerpt }).collect()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_meeting(core: CoreState<'_>, id: String) -> Res<MeetingDetail> {
    let s = core.store();
    Ok(MeetingDetail {
        meeting: e(s.get(&id))?,
        transcript: e(s.load_transcript(&id))?,
        minutes: s.minutes(&id),
        notes: s.notes(&id),
        history: s.history(&id),
    })
}

#[tauri::command]
fn update_meeting(core: CoreState<'_>, id: String, title: String, participants: String) -> Res<Meeting> {
    e(core.store().update_meta(&id, |m| {
        if !title.trim().is_empty() {
            m.title = title.trim().to_string();
        }
        m.participants = participants.trim().to_string();
    }))
}

#[tauri::command]
fn save_minutes(core: CoreState<'_>, id: String, content: String, backup: Option<bool>) -> Res<()> {
    e(core.store().save_minutes(&id, &content, backup.unwrap_or(false)))
}

#[tauri::command]
fn save_notes(core: CoreState<'_>, id: String, content: String) -> Res<()> {
    e(core.store().save_notes(&id, &content))
}

#[tauri::command]
fn read_history(core: CoreState<'_>, id: String, name: String) -> Res<String> {
    e(core.store().read_history(&id, &name))
}

#[tauri::command]
fn update_segment(core: CoreState<'_>, id: String, segment_id: u32, text: String, speaker: String) -> Res<()> {
    e(core.store().with_transcript(&id, |t| {
        if text.trim().is_empty() {
            t.segments.retain(|s| s.id != segment_id);
        } else if let Some(s) = t.segments.iter_mut().find(|s| s.id == segment_id) {
            s.text = text.trim().to_string();
            s.speaker = speaker.trim().to_string();
        }
    }))
}

#[tauri::command]
fn rename_speaker(core: CoreState<'_>, id: String, from: String, to: String) -> Res<usize> {
    e(core.store().with_transcript(&id, |t| {
        let mut n = 0;
        for s in t.segments.iter_mut().filter(|s| s.speaker == from) {
            s.speaker = to.trim().to_string();
            n += 1;
        }
        n
    }))
}

#[tauri::command]
async fn delete_meeting(core: CoreState<'_>, id: String, what: String) -> Res<()> {
    if core.recording_id().await.as_deref() == Some(id.as_str()) {
        return Err("녹음 중인 회의는 삭제할 수 없습니다".into());
    }
    e(core.store().delete(&id, &what))
}

#[tauri::command]
async fn import_audio(core: CoreState<'_>, path: String) -> Res<Meeting> {
    e(core.import_audio(&PathBuf::from(path)).await)
}

#[derive(Serialize)]
struct RecordingStarted {
    meeting: Meeting,
    info: StartInfo,
}

#[tauri::command]
async fn start_recording(core: CoreState<'_>, title: String) -> Res<RecordingStarted> {
    let (meeting, info) = e(core.start_recording(&title).await)?;
    Ok(RecordingStarted { meeting, info })
}

#[tauri::command]
async fn pause_recording(core: CoreState<'_>, paused: bool) -> Res<()> {
    e(core.pause_recording(paused).await)
}

#[tauri::command]
async fn stop_recording(core: CoreState<'_>) -> Res<Meeting> {
    e(core.stop_recording().await)
}

#[tauri::command]
async fn refresh_live_minutes(core: CoreState<'_>) -> Res<()> {
    e(core.refresh_live_minutes().await)
}

#[tauri::command]
async fn transcribe(core: CoreState<'_>, id: String, restart: bool) -> Res<()> {
    e(core.transcribe(&id, restart).await)
}

#[tauri::command]
async fn generate_minutes(core: CoreState<'_>, id: String, options: MinutesOptions) -> Res<String> {
    e(core.generate_minutes(&id, options).await)
}

#[tauri::command]
async fn infer_speakers(core: CoreState<'_>, id: String) -> Res<usize> {
    e(core.infer_speakers(&id).await)
}

#[tauri::command]
async fn ask_meeting(core: CoreState<'_>, id: String, question: String) -> Res<String> {
    e(core.ask(&id, &question).await)
}

#[tauri::command]
fn cancel_job(core: CoreState<'_>, kind: String, id: String) {
    core.cancel_job(&kind, &id);
}

/// 참고 회의록 등 사용자가 고른 텍스트 파일 읽기 (최대 2MB).
#[tauri::command]
fn read_text_file(path: String) -> Res<String> {
    let md = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if md.len() > 2 * 1024 * 1024 {
        return Err("파일이 너무 큽니다 (최대 2MB)".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

/// 내보내기: 사용자가 저장 대화상자에서 고른 경로에 쓴다.
#[tauri::command]
fn write_text_file(path: String, content: String) -> Res<()> {
    std::fs::write(&path, content).map_err(|e| e.to_string())
}

/// 녹음 파일(WAV)을 사용자가 고른 경로로 복사한다.
#[tauri::command]
fn export_audio(core: CoreState<'_>, id: String, path: String) -> Res<()> {
    let src = e(core.store().audio_path(&id))?;
    std::fs::copy(src, path).map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_folder(core: CoreState<'_>, id: String) -> Res<()> {
    let dir = if id.is_empty() { core.data_dir() } else { e(core.store().dir(&id))? };
    let cmd = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd).arg(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// 녹음 재생용 로컬 HTTP 서버 (127.0.0.1 전용, Range 지원).
/// WebView 의 <audio> 가 플랫폼과 무관하게 탐색(seek) 가능한 스트림을 받을 수 있게 한다.
struct AudioServer {
    port: u16,
    token: String,
}

fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{a:016x}{b:016x}")
}

fn start_audio_server(core: Arc<Core>) -> std::io::Result<AudioServer> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = random_token();
    let tk = token.clone();
    std::thread::Builder::new().name("audio-http".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let (core, tk) = (core.clone(), tk.clone());
            let _ = std::thread::Builder::new().name("audio-conn".into()).spawn(move || {
                let _ = serve_audio(stream, &core, &tk);
            });
        }
    })?;
    Ok(AudioServer { port, token })
}

fn serve_audio(mut stream: std::net::TcpStream, core: &Core, token: &str) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(30)))?;
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let req = String::from_utf8_lossy(&buf);
    let mut lines = req.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let range = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.trim().to_string());
    let fail = |stream: &mut std::net::TcpStream, code: &str| {
        stream.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())
    };
    // 경로: /<token>/<id>.wav
    let id = path
        .split('?')
        .next()
        .and_then(|p| p.strip_prefix('/'))
        .and_then(|p| p.strip_prefix(token))
        .and_then(|p| p.strip_prefix('/'))
        .and_then(|p| p.strip_suffix(".wav"));
    let (Some(id), true) = (id, method == "GET" || method == "HEAD") else {
        return fail(&mut stream, "403 Forbidden");
    };
    let Some(mut file) = core.store().audio_path(id).ok().and_then(|p| std::fs::File::open(p).ok()) else {
        return fail(&mut stream, "404 Not Found");
    };
    let len = file.metadata()?.len();
    let mut start = 0u64;
    let mut end = len.saturating_sub(1);
    let mut partial = false;
    if let Some(spec) = range.as_deref().and_then(|r| r.strip_prefix("bytes=")) {
        let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
        match (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
            (Ok(a), Ok(b)) => { start = a; end = b.min(end); }
            (Ok(a), Err(_)) => start = a,
            (Err(_), Ok(n)) => start = len.saturating_sub(n),
            _ => {}
        }
        partial = true;
        if start > end || start >= len {
            return stream.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
        }
    }
    let count = if len == 0 { 0 } else { end - start + 1 };
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: audio/wav\r\nAccept-Ranges: bytes\r\nContent-Length: {count}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        if partial { "206 Partial Content" } else { "200 OK" }
    );
    if partial {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{len}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if method == "HEAD" {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    std::io::copy(&mut file.take(count), &mut stream)?;
    Ok(())
}

#[tauri::command]
fn audio_url(server: State<'_, AudioServer>, id: String) -> String {
    format!("http://127.0.0.1:{}/{}/{}.wav", server.port, server.token, id)
}

#[tauri::command]
fn exit_app(app: tauri::AppHandle) {
    app.exit(0);
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let cfg_dir = app.path().app_config_dir()?;
            let data = app
                .path()
                .document_dir()
                .map(|d| d.join("MeetScribe"))
                .or_else(|_| app.path().app_data_dir())?;
            let core = Core::new(
                Paths { config_file: cfg_dir.join("config.json"), default_data_dir: data },
                Arc::new(TauriSink(handle)),
            )?;
            app.manage(start_audio_server(core.clone())?);
            app.manage(core);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // 녹음 중이면 바로 닫지 않고 UI 에서 확인을 받는다.
                let core = window.state::<Arc<Core>>().inner().clone();
                let recording = tauri::async_runtime::block_on(async move { core.recording_id().await.is_some() });
                if recording {
                    api.prevent_close();
                    let _ = window.emit("close-requested", serde_json::json!({}));
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            get_config,
            save_config,
            list_templates,
            list_models,
            test_llm,
            test_stt,
            list_devices,
            list_meetings,
            search_meetings,
            get_meeting,
            update_meeting,
            save_minutes,
            save_notes,
            read_history,
            update_segment,
            rename_speaker,
            delete_meeting,
            import_audio,
            start_recording,
            pause_recording,
            stop_recording,
            refresh_live_minutes,
            transcribe,
            generate_minutes,
            infer_speakers,
            ask_meeting,
            cancel_job,
            read_text_file,
            write_text_file,
            export_audio,
            open_folder,
            audio_url,
            exit_app,
        ])
        .run(tauri::generate_context!())
        .expect("MeetScribe 실행 실패");
}
