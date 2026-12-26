//! 애플리케이션 서비스 계층: 녹음 세션, 받아쓰기/회의록 job, 설정/저장소 관리.

use crate::audio::{rms_i16, SILENCE_RMS};
use crate::config::Config;
use crate::live::{AudioChunk, LiveSegmenter};
use crate::llm::LlmClient;
use crate::minutes::{self, MinutesInput, Progress, Reference};
use crate::recorder::{load_sources, BlockSink, RecorderHandle, RecordingOptions, StartInfo};
use crate::store::{Meeting, Segment, Store, Transcript};
use crate::stt::{label_by_source, SttClient, SttSegment};
use crate::wav::{WavReader, SAMPLE_RATE};
use crate::Sink;
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::mpsc;

pub struct Paths {
    pub config_file: PathBuf,
    pub default_data_dir: PathBuf,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct MinutesOptions {
    pub template_id: String,
    pub extra_instructions: String,
    /// 참고할 지난 회의 ID
    pub reference_ids: Vec<String>,
    /// 외부에서 불러온 참고 회의록
    pub references: Vec<Reference>,
}

struct LiveState {
    stop: AtomicBool,
    cancel: AtomicBool,
    notify: tokio::sync::Notify,
}

struct ActiveRecording {
    meeting_id: String,
    handle: RecorderHandle,
    stt_task: Option<tokio::task::JoinHandle<bool>>,
    minutes_task: Option<tokio::task::JoinHandle<()>>,
    live: Arc<LiveState>,
}

pub struct Core {
    paths: Paths,
    config: RwLock<Config>,
    store: RwLock<Arc<Store>>,
    sink: Sink,
    jobs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    rec: tokio::sync::Mutex<Option<ActiveRecording>>,
}

fn data_root(cfg: &Config, paths: &Paths) -> PathBuf {
    if cfg.data_dir.trim().is_empty() {
        paths.default_data_dir.clone()
    } else {
        PathBuf::from(cfg.data_dir.trim())
    }
}

struct JobGuard<'a> {
    core: &'a Core,
    key: String,
}
impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        self.core.jobs.lock().unwrap().remove(&self.key);
    }
}

impl Core {
    pub fn new(paths: Paths, sink: Sink) -> Result<Arc<Self>> {
        let cfg = Config::load(&paths.config_file);
        let store = match Store::new(data_root(&cfg, &paths)) {
            Ok(s) => s,
            // 설정된 폴더를 쓸 수 없으면 기본 위치로
            Err(_) => Store::new(paths.default_data_dir.clone())?,
        };
        // 비정상 종료로 '녹음 중' 상태로 남은 회의 복구
        for m in store.list() {
            if m.recording {
                let dur = store
                    .audio_path(&m.id)
                    .ok()
                    .and_then(|p| WavReader::open(&p).ok())
                    .map(|r| r.duration_sec())
                    .unwrap_or(0.0);
                let _ = store.update_meta(&m.id, |x| {
                    x.recording = false;
                    x.duration_sec = dur;
                });
            }
        }
        Ok(Arc::new(Self {
            paths,
            config: RwLock::new(cfg),
            store: RwLock::new(Arc::new(store)),
            sink,
            jobs: Mutex::new(HashMap::new()),
            rec: tokio::sync::Mutex::new(None),
        }))
    }

    pub fn config(&self) -> Config {
        self.config.read().unwrap().clone()
    }

    pub fn store(&self) -> Arc<Store> {
        self.store.read().unwrap().clone()
    }

    pub fn data_dir(&self) -> PathBuf {
        self.store().root().to_path_buf()
    }

    pub async fn set_config(&self, cfg: Config) -> Result<()> {
        crate::config::parse_extra(&cfg.stt.extra_params)?;
        crate::config::parse_extra(&cfg.llm.extra_params)?;
        let new_root = data_root(&cfg, &self.paths);
        if new_root != self.store().root() {
            if self.rec.lock().await.is_some() {
                return Err(anyhow!("녹음 중에는 데이터 폴더를 바꿀 수 없습니다"));
            }
            let s = Store::new(new_root)?;
            *self.store.write().unwrap() = Arc::new(s);
        }
        cfg.save(&self.paths.config_file)?;
        *self.config.write().unwrap() = cfg;
        self.sink.emit("meetings-changed", json!({}));
        Ok(())
    }

    fn emit_job(&self, id: &str, kind: &str, state: &str, progress: f32, message: &str) {
        self.sink.emit(
            "job",
            json!({"meeting_id": id, "kind": kind, "state": state, "progress": progress, "message": message}),
        );
    }

    fn job_start(&self, kind: &str, id: &str) -> Result<(JobGuard<'_>, Arc<AtomicBool>)> {
        let key = format!("{kind}:{id}");
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.contains_key(&key) {
            return Err(anyhow!("이미 진행 중인 작업입니다"));
        }
        let flag = Arc::new(AtomicBool::new(false));
        jobs.insert(key.clone(), flag.clone());
        Ok((JobGuard { core: self, key }, flag))
    }

    pub fn cancel_job(&self, kind: &str, id: &str) {
        if let Some(f) = self.jobs.lock().unwrap().get(&format!("{kind}:{id}")) {
            f.store(true, Ordering::SeqCst);
        }
    }

    pub fn running_jobs(&self) -> Vec<String> {
        self.jobs.lock().unwrap().keys().cloned().collect()
    }

    /// job 결과를 이벤트로 알리고 그대로 돌려준다.
    fn finish_job<T>(&self, id: &str, kind: &str, cancel: &AtomicBool, r: Result<T>) -> Result<T> {
        match &r {
            Ok(_) => self.emit_job(id, kind, "done", 1.0, ""),
            Err(_) if cancel.load(Ordering::Relaxed) => self.emit_job(id, kind, "cancelled", 0.0, "취소되었습니다"),
            Err(e) => self.emit_job(id, kind, "error", 0.0, &format!("{e:#}")),
        }
        self.sink.emit("meetings-changed", json!({}));
        r
    }

    // ---------------------------------------------------------------- import

    pub async fn import_audio(self: &Arc<Self>, path: &Path) -> Result<Meeting> {
        let store = self.store();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("audio").to_string();
        let stem = path.file_stem().and_then(|n| n.to_str()).unwrap_or("가져온 녹음").to_string();
        let m = store.create(&stem, "import")?;
        let id = m.id.clone();
        store.update_meta(&id, |x| x.original_name = name)?;
        let (guard, cancel) = self.job_start("import", &id)?;
        self.emit_job(&id, "import", "running", 0.0, "오디오 변환 중");
        self.sink.emit("meetings-changed", json!({}));
        let dst = store.audio_path(&id)?;
        let src = path.to_path_buf();
        let (core, id2, c2) = (self.clone(), id.clone(), cancel.clone());
        let r = tokio::task::spawn_blocking(move || {
            let mut prog = |p: f32| core.emit_job(&id2, "import", "running", p, "오디오 변환 중");
            crate::decode::convert_to_wav(&src, &dst, &mut prog, &c2)
        })
        .await
        .map_err(|e| anyhow!("변환 작업 실패: {e}"))
        .and_then(|r| r);
        drop(guard);
        let r = match r {
            Ok(dur) => store.update_meta(&id, |x| x.duration_sec = dur),
            Err(e) => {
                let _ = store.delete(&id, "all");
                Err(e)
            }
        };
        self.finish_job(&id, "import", &cancel, r)
    }

    // ------------------------------------------------------------ transcribe

    /// 녹음 파일 전체를 받아쓴다. restart=false 이면 중단된 지점부터 이어서 진행한다.
    pub async fn transcribe(self: &Arc<Self>, id: &str, restart: bool) -> Result<()> {
        if self.rec.lock().await.as_ref().map(|r| r.meeting_id == id).unwrap_or(false) {
            return Err(anyhow!("녹음 중인 회의입니다"));
        }
        let (_guard, cancel) = self.job_start("transcribe", id)?;
        self.emit_job(id, "transcribe", "running", 0.0, "받아쓰기 준비 중");
        let r = self.transcribe_inner(id, restart, &cancel).await;
        self.finish_job(id, "transcribe", &cancel, r)
    }

    async fn transcribe_inner(&self, id: &str, restart: bool, cancel: &AtomicBool) -> Result<()> {
        let cfg = self.config();
        let store = self.store();
        let stt = Arc::new(SttClient::new(&cfg.stt)?);
        let reader = WavReader::open(&store.audio_path(id)?).map_err(|e| anyhow!("녹음 파일을 열 수 없습니다: {e}"))?;
        let total = reader.total_samples();
        if total == 0 {
            return Err(anyhow!("녹음 파일이 비어 있습니다"));
        }
        let levels = load_sources(&store.sources_path(id)?);
        let existing = store.load_transcript(id)?;
        let start_sample = if restart || existing.complete || existing.segments.is_empty() {
            store.save_transcript(id, &Transcript::default())?;
            self.sink.emit("transcript-reset", json!({"meeting_id": id}));
            0
        } else {
            ((existing.processed_sec * SAMPLE_RATE as f64) as u64).min(total)
        };

        let chunk_samples = cfg.stt.chunk_seconds.clamp(10, 1500) as usize * SAMPLE_RATE as usize;
        let iter = ChunkIter { reader, pos: start_sample, total, chunk_samples };
        let conc = cfg.stt.concurrency.clamp(1, 8) as usize;
        let stream = futures_util::stream::iter(iter)
            .map(|item| {
                let stt = stt.clone();
                async move {
                    let (start, samples) = item?;
                    let end = start + samples.len() as u64;
                    if rms_i16(&samples) < SILENCE_RMS * 0.5 {
                        return Ok::<_, anyhow::Error>((start, end, vec![]));
                    }
                    let segs = stt.transcribe(&samples, "").await?;
                    Ok((start, end, segs))
                }
            })
            .buffered(conc);
        let mut stream = std::pin::pin!(stream);
        while let Some(res) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                return Err(anyhow!("취소됨"));
            }
            let (start, end, segs) = res.map_err(|e| anyhow!("{e:#} — 처리된 부분까지 저장되었습니다. '이어서 받아쓰기'로 계속할 수 있습니다."))?;
            let start_sec = start as f64 / SAMPLE_RATE as f64;
            let end_sec = end as f64 / SAMPLE_RATE as f64;
            let new = self.append_segments(id, &cfg, segs, start_sec, &levels, 0.0, end_sec, end >= total)?;
            self.sink.emit("transcript", json!({"meeting_id": id, "segments": new, "processed_sec": end_sec}));
            self.emit_job(
                id,
                "transcribe",
                "running",
                end as f32 / total as f32,
                &format!("받아쓰기 중 {} / {}", minutes::fmt_time(end_sec), minutes::fmt_time(total as f64 / SAMPLE_RATE as f64)),
            );
        }
        store.with_transcript(id, |t| {
            t.complete = true;
            t.processed_sec = total as f64 / SAMPLE_RATE as f64;
        })?;
        Ok(())
    }

    /// STT 결과를 저장소 세그먼트로 변환/저장한다. levels_origin 은 levels[0] 의 절대 시각.
    #[allow(clippy::too_many_arguments)]
    fn append_segments(
        &self,
        id: &str,
        cfg: &Config,
        segs: Vec<SttSegment>,
        offset_sec: f64,
        levels: &[(u8, u8)],
        levels_origin: f64,
        processed_sec: f64,
        complete: bool,
    ) -> Result<Vec<Segment>> {
        let mode = cfg.recording.speaker_mode.as_str();
        let items: Vec<Segment> = segs
            .into_iter()
            .map(|s| {
                let (a, b) = (s.start + offset_sec, s.end + offset_sec);
                let speaker = match mode {
                    "none" => String::new(),
                    "stt" => s.speaker,
                    _ => {
                        let by_src = label_by_source(
                            a - levels_origin,
                            b - levels_origin,
                            levels,
                            &cfg.recording.my_name,
                            &cfg.recording.other_name,
                        );
                        if by_src.is_empty() { s.speaker } else { by_src }
                    }
                };
                Segment { id: 0, start: a, end: b, text: s.text, speaker }
            })
            .collect();
        self.store().with_transcript(id, |t| {
            let out: Vec<Segment> = items.into_iter().map(|s| t.push(s)).collect();
            t.processed_sec = t.processed_sec.max(processed_sec);
            t.complete = complete;
            out
        })
    }

    // --------------------------------------------------------------- minutes

    pub async fn generate_minutes(self: &Arc<Self>, id: &str, opts: MinutesOptions) -> Result<String> {
        let (_guard, cancel) = self.job_start("minutes", id)?;
        self.emit_job(id, "minutes", "running", 0.0, "회의록 생성 준비 중");
        let r = self.generate_minutes_inner(id, opts, &cancel).await;
        self.finish_job(id, "minutes", &cancel, r)
    }

    async fn generate_minutes_inner(&self, id: &str, opts: MinutesOptions, cancel: &AtomicBool) -> Result<String> {
        let cfg = self.config();
        let store = self.store();
        let llm = LlmClient::new(&cfg.llm)?;
        let meeting = store.get(id)?;
        let transcript = store.load_transcript(id)?;
        let mut references = vec![];
        for rid in &opts.reference_ids {
            if rid == id {
                continue;
            }
            if let Ok(m) = store.get(rid) {
                let text = store.minutes(rid);
                if !text.trim().is_empty() {
                    let date: String = m.created_at.chars().take(10).collect();
                    references.push(Reference { name: format!("{} ({})", m.title, date), text });
                }
            }
        }
        references.extend(opts.references.into_iter().filter(|r| !r.text.trim().is_empty()));
        let tid = if opts.template_id.is_empty() { cfg.default_template.clone() } else { opts.template_id };
        let inp = MinutesInput {
            meeting,
            segments: transcript.segments,
            notes: store.notes(id),
            references,
            template: minutes::find_template(&cfg.templates, &tid),
            extra_instructions: opts.extra_instructions,
        };
        self.sink.emit("minutes-delta", json!({"meeting_id": id, "reset": true, "delta": ""}));
        let sink = self.sink.clone();
        let idc = id.to_string();
        let mut progress = move |p: Progress| match p {
            Progress::Stage(msg, v) => sink.emit(
                "job",
                json!({"meeting_id": idc, "kind": "minutes", "state": "running", "progress": v, "message": msg}),
            ),
            Progress::Delta(d) => sink.emit("minutes-delta", json!({"meeting_id": idc, "delta": d})),
        };
        let md = minutes::generate(&llm, &inp, &mut progress, cancel).await?;
        store.save_minutes(id, &md, true)?;
        Ok(md)
    }

    pub async fn infer_speakers(self: &Arc<Self>, id: &str) -> Result<usize> {
        let (_guard, cancel) = self.job_start("speakers", id)?;
        self.emit_job(id, "speakers", "running", 0.0, "AI 화자 추정 중");
        let r = async {
            let cfg = self.config();
            let store = self.store();
            let llm = LlmClient::new(&cfg.llm)?;
            let m = store.get(id)?;
            let t = store.load_transcript(id)?;
            if t.segments.is_empty() {
                return Err(anyhow!("받아쓰기 내용이 없습니다"));
            }
            let sink = self.sink.clone();
            let idc = id.to_string();
            let mut prog = move |p: f32| {
                sink.emit("job", json!({"meeting_id": idc, "kind": "speakers", "state": "running", "progress": p, "message": "AI 화자 추정 중"}))
            };
            let map: HashMap<u32, String> =
                minutes::infer_speakers(&llm, &t.segments, &m.participants, &mut prog, &cancel).await?.into_iter().collect();
            let n = store.with_transcript(id, |t| {
                let mut n = 0;
                for s in t.segments.iter_mut() {
                    if let Some(sp) = map.get(&s.id) {
                        s.speaker = sp.clone();
                        n += 1;
                    }
                }
                n
            })?;
            Ok(n)
        }
        .await;
        self.finish_job(id, "speakers", &cancel, r)
    }

    pub async fn ask(self: &Arc<Self>, id: &str, question: &str) -> Result<String> {
        let (_guard, cancel) = self.job_start("ask", id)?;
        let cfg = self.config();
        let store = self.store();
        let llm = LlmClient::new(&cfg.llm)?;
        let m = store.get(id)?;
        let t = store.load_transcript(id)?;
        let sink = self.sink.clone();
        let idc = id.to_string();
        let mut on_delta = move |d: &str| sink.emit("ask-delta", json!({"meeting_id": idc, "delta": d}));
        minutes::ask(&llm, &m, &store.minutes(id), &t.segments, question, &mut on_delta, &cancel).await
    }

    // ------------------------------------------------------------- recording

    pub async fn recording_id(&self) -> Option<String> {
        self.rec.lock().await.as_ref().map(|r| r.meeting_id.clone())
    }

    pub async fn start_recording(self: &Arc<Self>, title: &str) -> Result<(Meeting, StartInfo)> {
        let mut rec = self.rec.lock().await;
        if rec.is_some() {
            return Err(anyhow!("이미 녹음 중입니다"));
        }
        let cfg = self.config();
        let store = self.store();
        let meeting = store.create(title, "record")?;
        let id = meeting.id.clone();

        // 실시간 받아쓰기는 STT 설정이 유효할 때만
        let stt = if cfg.live.transcribe { SttClient::new(&cfg.stt).ok() } else { None };
        let (tx, rx) = mpsc::unbounded_channel::<AudioChunk>();
        let block_sink = LiveBlockSink {
            seg: stt.as_ref().map(|_| LiveSegmenter::new(cfg.live.chunk_seconds)),
            tx: Some(tx),
            sink: self.sink.clone(),
            meeting_id: id.clone(),
        };
        let opts = RecordingOptions {
            wav_path: store.audio_path(&id)?,
            sources_path: store.sources_path(&id)?,
            capture_mic: cfg.recording.capture_mic,
            capture_system: cfg.recording.capture_system,
            input_device: cfg.recording.input_device.clone(),
            output_device: cfg.recording.output_device.clone(),
        };
        let handle = match tokio::task::spawn_blocking(move || RecorderHandle::start(opts, Box::new(block_sink)))
            .await
            .map_err(|e| anyhow!("녹음 시작 실패: {e}"))
            .and_then(|r| r)
        {
            Ok(h) => h,
            Err(e) => {
                let _ = store.delete(&id, "all");
                return Err(e);
            }
        };
        let info = handle.info.clone();
        let meeting = store.update_meta(&id, |m| m.recording = true)?;
        let live = Arc::new(LiveState { stop: AtomicBool::new(false), cancel: AtomicBool::new(false), notify: tokio::sync::Notify::new() });
        let live_on = stt.is_some();
        let stt_task = stt.map(|stt| tokio::spawn(live_stt_worker(self.clone(), id.clone(), rx, stt, cfg.clone())));
        let minutes_task = if live_on && cfg.live.minutes {
            Some(tokio::spawn(live_minutes_loop(self.clone(), id.clone(), live.clone(), cfg.live.minutes_interval_sec.max(30) as u64)))
        } else {
            None
        };
        *rec = Some(ActiveRecording { meeting_id: id, handle, stt_task, minutes_task, live });
        self.sink.emit("meetings-changed", json!({}));
        Ok((meeting, info))
    }

    pub async fn pause_recording(&self, paused: bool) -> Result<()> {
        match self.rec.lock().await.as_ref() {
            Some(r) => {
                r.handle.set_paused(paused);
                Ok(())
            }
            None => Err(anyhow!("녹음 중이 아닙니다")),
        }
    }

    /// 실시간 회의록을 즉시 갱신한다.
    pub async fn refresh_live_minutes(&self) -> Result<()> {
        match self.rec.lock().await.as_ref() {
            Some(r) if r.minutes_task.is_some() => {
                r.live.notify.notify_one();
                Ok(())
            }
            Some(_) => Err(anyhow!("실시간 회의록이 꺼져 있습니다 (설정 > 실시간)")),
            None => Err(anyhow!("녹음 중이 아닙니다")),
        }
    }

    /// 녹음을 멈춘다. 남은 받아쓰기와 최종 회의록 생성은 백그라운드에서 이어진다.
    pub async fn stop_recording(self: &Arc<Self>) -> Result<Meeting> {
        let active = self.rec.lock().await.take().ok_or_else(|| anyhow!("녹음 중이 아닙니다"))?;
        let ActiveRecording { meeting_id: id, handle, stt_task, minutes_task, live } = active;
        let store = self.store();
        let dur = tokio::task::spawn_blocking(move || handle.stop()).await.map_err(|e| anyhow!("{e}")).and_then(|r| r);
        let dur_val = *dur.as_ref().unwrap_or(&0.0);
        let meeting = store.update_meta(&id, |m| {
            m.recording = false;
            m.duration_sec = dur_val;
        })?;
        self.sink.emit("rec-stopped", json!({"meeting_id": id}));
        self.sink.emit("meetings-changed", json!({}));

        let core = self.clone();
        let idc = id.clone();
        tokio::spawn(async move {
            let cfg = core.config();
            let had_live = stt_task.is_some();
            let mut ok = false;
            if let Some(t) = stt_task {
                core.emit_job(&idc, "finalize", "running", 0.5, "남은 받아쓰기 마무리 중");
                ok = t.await.unwrap_or(false);
                if ok {
                    let _ = core.store().with_transcript(&idc, |t| {
                        t.complete = true;
                        t.processed_sec = dur_val;
                    });
                }
            }
            live.stop.store(true, Ordering::SeqCst);
            live.cancel.store(true, Ordering::SeqCst);
            live.notify.notify_one();
            if let Some(t) = minutes_task {
                let _ = t.await;
            }
            core.emit_job(&idc, "finalize", "done", 1.0, "");
            core.sink.emit("meetings-changed", json!({}));
            let has_text = core.store().load_transcript(&idc).map(|t| !t.segments.is_empty()).unwrap_or(false);
            if had_live && ok && has_text && cfg.live.auto_minutes_on_stop && !cfg.llm.model.trim().is_empty() {
                let _ = core.generate_minutes(&idc, MinutesOptions::default()).await;
            }
        });
        dur?;
        Ok(meeting)
    }
}

/// 파일을 청크로 나누는 반복자. 청크 끝부분에서 가장 조용한 지점을 찾아 자른다.
struct ChunkIter {
    reader: WavReader,
    pos: u64,
    total: u64,
    chunk_samples: usize,
}

impl Iterator for ChunkIter {
    type Item = Result<(u64, Vec<i16>)>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.total {
            return None;
        }
        let mut samples = match self.reader.read_range(self.pos, self.chunk_samples) {
            Ok(s) => s,
            Err(e) => {
                self.pos = self.total;
                return Some(Err(anyhow!("녹음 파일 읽기 실패: {e}")));
            }
        };
        if samples.is_empty() {
            return None;
        }
        let start = self.pos;
        if start + (samples.len() as u64) < self.total {
            let cut = quiet_cut(&samples);
            samples.truncate(cut);
        }
        self.pos += samples.len() as u64;
        Some(Ok((start, samples)))
    }
}

/// 청크의 마지막 구간(최대 20초, 청크의 25%)에서 가장 조용한 0.3초 창의 중앙을 돌려준다.
pub fn quiet_cut(samples: &[i16]) -> usize {
    let sr = SAMPLE_RATE as usize;
    let win = sr * 3 / 10;
    let search = (sr * 20).min(samples.len() / 4);
    if search < win * 2 {
        return samples.len();
    }
    let from = samples.len() - search;
    let hop = sr / 20;
    let mut best = (f32::MAX, samples.len());
    let mut i = from;
    while i + win <= samples.len() {
        let r = rms_i16(&samples[i..i + win]);
        // 뒤쪽을 약간 선호 (<=)
        if r <= best.0 {
            best = (r, i + win / 2);
        }
        i += hop;
    }
    best.1
}

struct LiveBlockSink {
    seg: Option<LiveSegmenter>,
    tx: Option<mpsc::UnboundedSender<AudioChunk>>,
    sink: Sink,
    meeting_id: String,
}

impl BlockSink for LiveBlockSink {
    fn on_block(&mut self, index: u64, samples: &[i16], mic_q: u8, sys_q: u8) {
        if let (Some(seg), Some(tx)) = (self.seg.as_mut(), self.tx.as_ref()) {
            if let Some(chunk) = seg.push(index, samples, mic_q, sys_q) {
                let _ = tx.send(chunk);
            }
        }
    }
    fn on_level(&mut self, mic: f32, sys: f32, elapsed_sec: f64, paused: bool) {
        self.sink.emit(
            "rec-level",
            json!({"meeting_id": self.meeting_id, "mic": mic, "sys": sys, "elapsed": elapsed_sec, "paused": paused}),
        );
    }
    fn finish(&mut self) {
        if let (Some(seg), Some(tx)) = (self.seg.as_mut(), self.tx.as_ref()) {
            if let Some(chunk) = seg.flush() {
                let _ = tx.send(chunk);
            }
        }
        self.tx = None;
    }
}

/// 실시간 청크를 순서대로 받아쓴다. 실패 없이 끝나면 true.
async fn live_stt_worker(
    core: Arc<Core>,
    id: String,
    mut rx: mpsc::UnboundedReceiver<AudioChunk>,
    stt: SttClient,
    cfg: Config,
) -> bool {
    let mut failed = false;
    let mut tail = String::new();
    while let Some(chunk) = rx.recv().await {
        if failed {
            continue; // 실패 이후 청크는 버린다 (녹음 파일에서 '이어서 받아쓰기' 가능)
        }
        let end_sec = chunk.start_sec + chunk.duration();
        match stt.transcribe(&chunk.samples, &tail).await {
            Ok(segs) => {
                match core.append_segments(&id, &cfg, segs, chunk.start_sec, &chunk.levels, chunk.start_sec, end_sec, false) {
                    Ok(new) => {
                        if let Some(last) = new.last() {
                            let chars: Vec<char> = last.text.chars().collect();
                            tail = chars[chars.len().saturating_sub(120)..].iter().collect();
                        }
                        core.sink.emit(
                            "transcript",
                            json!({"meeting_id": id, "segments": new, "processed_sec": end_sec, "pending": rx.len()}),
                        );
                    }
                    Err(e) => {
                        failed = true;
                        core.sink.emit("rec-warning", json!({"meeting_id": id, "message": format!("받아쓰기 저장 실패: {e}")}));
                    }
                }
            }
            Err(e) => {
                failed = true;
                core.sink.emit(
                    "rec-warning",
                    json!({"meeting_id": id, "message": format!("실시간 받아쓰기 중단: {e:#}. 녹음은 계속됩니다. 종료 후 '이어서 받아쓰기'로 처리할 수 있습니다.")}),
                );
            }
        }
    }
    !failed
}

async fn live_minutes_loop(core: Arc<Core>, id: String, state: Arc<LiveState>, interval_sec: u64) {
    let llm = match LlmClient::new(&core.config().llm) {
        Ok(l) => l,
        Err(e) => {
            core.sink.emit("live-minutes", json!({"meeting_id": id, "status": "disabled", "message": format!("{e}")}));
            return;
        }
    };
    let mut summarized = 0usize;
    let mut draft = String::new();
    loop {
        let manual = tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(interval_sec)) => false,
            _ = state.notify.notified() => true,
        };
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        let store = core.store();
        let Ok(t) = store.load_transcript(&id) else { continue };
        let new = &t.segments[summarized.min(t.segments.len())..];
        let new_chars: usize = new.iter().map(|s| s.text.chars().count()).sum();
        if new.is_empty() || (!manual && new_chars < 80) {
            if manual {
                core.sink.emit("live-minutes", json!({"meeting_id": id, "status": "idle", "message": "새로 반영할 대화가 없습니다"}));
            }
            continue;
        }
        let Ok(meeting) = store.get(&id) else { break };
        core.sink.emit("live-minutes", json!({"meeting_id": id, "status": "updating"}));
        match minutes::update_live(&llm, &meeting, &draft, new, &store.notes(&id), &state.cancel).await {
            Ok(md) => {
                summarized = t.segments.len();
                draft = md;
                let _ = store.save_minutes(&id, &draft, false);
                core.sink.emit("live-minutes", json!({"meeting_id": id, "status": "ok", "content": draft}));
            }
            Err(e) => {
                if state.stop.load(Ordering::SeqCst) {
                    break;
                }
                core.sink.emit("live-minutes", json!({"meeting_id": id, "status": "error", "message": format!("{e:#}")}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_cut_finds_silence() {
        let sr = SAMPLE_RATE as usize;
        let mut s: Vec<i16> = (0..sr * 60).map(|i| ((i as f32 * 0.3).sin() * 8000.0) as i16).collect();
        // 52.0~52.6초 무음
        for v in &mut s[sr * 52..sr * 52 + sr * 6 / 10] {
            *v = 0;
        }
        let cut = quiet_cut(&s);
        assert!(cut > sr * 52 && cut < sr * 52 + sr * 6 / 10, "cut={}", cut as f32 / sr as f32);
        // 짧은 청크는 그대로
        assert_eq!(quiet_cut(&s[..sr]), sr);
    }
}
