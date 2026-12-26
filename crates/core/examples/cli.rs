//! 헤드리스 실행/검증용 CLI.
//!   cargo run -p meetscribe-core --example cli -- <작업폴더> models
//!   cargo run -p meetscribe-core --example cli -- <작업폴더> run <오디오파일> [참고회의록.md ...]
//! <작업폴더>/config.json 을 설정으로 사용하고 <작업폴더>/data 에 저장한다.

use meetscribe_core::minutes::Reference;
use meetscribe_core::pipeline::{MinutesOptions, Paths};
use meetscribe_core::{Core, EventSink};
use std::path::PathBuf;
use std::sync::Arc;

struct PrintSink;
impl EventSink for PrintSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        match event {
            "minutes-delta" | "rec-level" => {}
            "transcript" => eprintln!("[transcript] +{} segments", payload["segments"].as_array().map(|a| a.len()).unwrap_or(0)),
            _ => eprintln!("[{event}] {payload}"),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: cli <workdir> models | run <audio> [reference.md ...] | resume <meeting-id>");
        std::process::exit(2);
    }
    let dir = PathBuf::from(&args[0]);
    let core = Core::new(Paths { config_file: dir.join("config.json"), default_data_dir: dir.join("data") }, Arc::new(PrintSink))?;
    match args[1].as_str() {
        "models" => {
            let c = core.config();
            for m in meetscribe_core::llm::list_models(&c.llm.base_url, &c.llm.api_key, c.llm.insecure_tls).await? {
                println!("{m}");
            }
        }
        "run" => {
            let m = core.import_audio(&PathBuf::from(&args[2])).await?;
            eprintln!("imported {} ({:.1}s)", m.id, m.duration_sec);
            core.transcribe(&m.id, false).await?;
            let references = args[3..]
                .iter()
                .map(|p| Ok(Reference { name: p.clone(), text: std::fs::read_to_string(p)? }))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let md = core.generate_minutes(&m.id, MinutesOptions { references, ..Default::default() }).await?;
            println!("{md}");
            eprintln!("meeting_id={}", m.id);
        }
        "devices" => println!("{:?}", meetscribe_core::recorder::list_devices()),
        "record" => {
            // 지정한 초만큼 녹음하고 종료 후 마무리(받아쓰기/회의록)를 기다린다.
            let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10);
            let (m, info) = core.start_recording("CLI 녹음").await?;
            eprintln!("recording {} {:?}", m.id, info);
            for i in 0..secs {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if i == secs / 2 {
                    let _ = core.refresh_live_minutes().await;
                }
            }
            let m = core.stop_recording().await?;
            eprintln!("stopped: {:.1}s", m.duration_sec);
            for _ in 0..60 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let g = core.store().get(&m.id)?;
                if g.transcript_complete && g.has_minutes && core.running_jobs().is_empty() {
                    break;
                }
            }
            let g = core.store().get(&m.id)?;
            eprintln!("final: segments={} complete={} minutes={} history={}", g.segment_count, g.transcript_complete, g.has_minutes, core.store().history(&m.id).len());
            println!("{}", core.store().minutes(&m.id));
        }
        "resume" => {
            core.transcribe(&args[2], false).await?;
            let t = core.store().load_transcript(&args[2])?;
            eprintln!("segments={} complete={}", t.segments.len(), t.complete);
        }
        other => anyhow::bail!("unknown command: {other}"),
    }
    Ok(())
}
