//! 녹음: 마이크 + 시스템 소리(WASAPI loopback)를 16kHz mono 로 믹싱해 WAV 로 저장한다.
//! 소스별 레벨을 sources.bin(100ms 당 2바이트: mic, system)에 남겨 화자 구분에 쓴다.

use crate::audio::{f32_to_i16, quantize_level, rms_f32, Resampler};
use crate::wav::{WavWriter, SAMPLE_RATE};
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// 100ms 블록
pub const BLOCK: usize = (SAMPLE_RATE / 10) as usize;
const CUSHION_SEC: f64 = 0.25;

pub trait BlockSink: Send {
    /// 믹싱된 100ms 블록. index 는 블록 번호(=시간/100ms).
    fn on_block(&mut self, index: u64, samples: &[i16], mic_q: u8, sys_q: u8);
    fn on_level(&mut self, mic: f32, sys: f32, elapsed_sec: f64, paused: bool);
    /// 녹음 종료 시 한 번 호출된다.
    fn finish(&mut self);
}

/// 캡처 콜백 쪽 상태 (리샘플러). 무거운 변환은 락 밖에서 하고, 결과만 공유 큐에 넣는다.
pub struct SrcBuf {
    queue: Shared,
    resampler: Resampler,
    channels: usize,
    scratch: Vec<f32>,
    out: Vec<f32>,
}

impl SrcBuf {
    pub fn new(in_rate: u32, channels: usize) -> Self {
        Self {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            resampler: Resampler::new(in_rate, SAMPLE_RATE),
            channels: channels.max(1),
            scratch: Vec::new(),
            out: Vec::new(),
        }
    }

    pub fn queue(&self) -> Shared {
        self.queue.clone()
    }

    /// interleaved 입력을 mono 16k 로 변환해 큐에 넣는다.
    pub fn push_interleaved(&mut self, data: impl Iterator<Item = f32>) {
        self.scratch.clear();
        let ch = self.channels;
        let mut acc = 0.0f32;
        let mut n = 0usize;
        for s in data {
            acc += s;
            n += 1;
            if n == ch {
                self.scratch.push(acc / ch as f32);
                acc = 0.0;
                n = 0;
            }
        }
        self.out.clear();
        self.resampler.process(&self.scratch, &mut self.out);
        let mut q = self.queue.lock().unwrap();
        q.extend(self.out.iter().copied());
        // 소비가 멈춘 경우(일시정지 등) 무한정 쌓이지 않게 한다
        let max = SAMPLE_RATE as usize * 3;
        if q.len() > max {
            let drop = q.len() - max;
            q.drain(..drop);
        }
    }
}

fn take(q: &Shared, out: &mut [f32]) {
    let mut q = q.lock().unwrap();
    for o in out.iter_mut() {
        *o = q.pop_front().unwrap_or(0.0);
    }
}

pub type Shared = Arc<Mutex<VecDeque<f32>>>;

/// 두 소스를 블록 단위로 섞는다. (테스트 가능하도록 장치와 분리)
pub struct Mixer {
    pub mic: Option<Shared>,
    pub sys: Option<Shared>,
    pub written_blocks: u64,
}

impl Mixer {
    /// 블록 하나를 만들어 (samples, mic_rms, sys_rms) 를 돌려준다.
    pub fn next_block(&mut self) -> (Vec<i16>, f32, f32) {
        let mut a = [0.0f32; BLOCK];
        let mut b = [0.0f32; BLOCK];
        if let Some(m) = &self.mic {
            take(m, &mut a);
        }
        if let Some(s) = &self.sys {
            take(s, &mut b);
        }
        let (ra, rb) = (rms_f32(&a), rms_f32(&b));
        let mixed: Vec<i16> = a.iter().zip(b.iter()).map(|(x, y)| f32_to_i16(x + y)).collect();
        self.written_blocks += 1;
        (mixed, ra, rb)
    }

    fn drain(&mut self) {
        for s in [&self.mic, &self.sys].into_iter().flatten() {
            s.lock().unwrap().clear();
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct StartInfo {
    pub mic: bool,
    pub system: bool,
    pub mic_device: String,
    pub system_device: String,
    pub warnings: Vec<String>,
}

pub struct RecordingOptions {
    pub wav_path: PathBuf,
    pub sources_path: PathBuf,
    pub capture_mic: bool,
    pub capture_system: bool,
    pub input_device: String,
    pub output_device: String,
}

pub struct RecorderHandle {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<Result<f64>>>,
    pub info: StartInfo,
}

impl RecorderHandle {
    pub fn start(opts: RecordingOptions, sink: Box<dyn BlockSink>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<Result<StartInfo>>();
        let (s2, p2) = (stop.clone(), paused.clone());
        let thread = std::thread::Builder::new()
            .name("recorder".into())
            .spawn(move || run(opts, sink, s2, p2, tx))?;
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(info)) => Ok(Self { stop, paused, thread: Some(thread), info }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err(anyhow!("오디오 장치 초기화 시간 초과"))
            }
        }
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// 녹음을 멈추고 길이(초)를 돌려준다. (블로킹)
    pub fn stop(mut self) -> Result<f64> {
        self.stop.store(true, Ordering::SeqCst);
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| anyhow!("녹음 스레드 비정상 종료"))?,
            None => Ok(0.0),
        }
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn build_capture(device: &cpal::Device, cfg: cpal::SupportedStreamConfig) -> Result<(cpal::Stream, Shared)> {
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    let fmt = cfg.sample_format();
    let mut s = SrcBuf::new(rate, channels);
    let shared = s.queue();
    let err_fn = |e| eprintln!("[recorder] stream error: {e}");
    let sc: cpal::StreamConfig = cfg.into();
    let stream = match fmt {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &sc,
            move |d: &[f32], _: &_| s.push_interleaved(d.iter().copied()),
            err_fn,
            None,
        )?,
        cpal::SampleFormat::I16 => device.build_input_stream(
            &sc,
            move |d: &[i16], _: &_| s.push_interleaved(d.iter().map(|v| *v as f32 / 32768.0)),
            err_fn,
            None,
        )?,
        cpal::SampleFormat::U16 => device.build_input_stream(
            &sc,
            move |d: &[u16], _: &_| {
                s.push_interleaved(d.iter().map(|v| (*v as f32 - 32768.0) / 32768.0))
            },
            err_fn,
            None,
        )?,
        cpal::SampleFormat::I32 => device.build_input_stream(
            &sc,
            move |d: &[i32], _: &_| {
                s.push_interleaved(d.iter().map(|v| *v as f32 / 2147483648.0))
            },
            err_fn,
            None,
        )?,
        cpal::SampleFormat::U8 => device.build_input_stream(
            &sc,
            move |d: &[u8], _: &_| s.push_interleaved(d.iter().map(|v| (*v as f32 - 128.0) / 128.0)),
            err_fn,
            None,
        )?,
        other => return Err(anyhow!("지원하지 않는 샘플 포맷: {other:?}")),
    };
    stream.play()?;
    Ok((stream, shared))
}

fn find_device(devs: impl Iterator<Item = cpal::Device>, name: &str) -> Option<cpal::Device> {
    devs.into_iter().find(|d| d.name().map(|n| n == name).unwrap_or(false))
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DeviceList {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub default_input: String,
    pub default_output: String,
    pub loopback_supported: bool,
}

pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let names = |it: Option<Vec<cpal::Device>>| -> Vec<String> {
        it.unwrap_or_default().iter().filter_map(|d| d.name().ok()).collect()
    };
    DeviceList {
        inputs: names(host.input_devices().ok().map(|i| i.collect())),
        outputs: names(host.output_devices().ok().map(|i| i.collect())),
        default_input: host.default_input_device().and_then(|d| d.name().ok()).unwrap_or_default(),
        default_output: host.default_output_device().and_then(|d| d.name().ok()).unwrap_or_default(),
        loopback_supported: cfg!(windows),
    }
}

fn open_mic(host: &cpal::Host, name: &str) -> Result<(cpal::Stream, Shared, String)> {
    let dev = if name.is_empty() { None } else { host.input_devices().ok().and_then(|d| find_device(d, name)) };
    let dev = dev
        .or_else(|| host.default_input_device())
        .ok_or_else(|| anyhow!("마이크 장치를 찾을 수 없습니다"))?;
    let cfg = dev.default_input_config()?;
    let (st, sh) = build_capture(&dev, cfg)?;
    Ok((st, sh, dev.name().unwrap_or_default()))
}

fn open_loopback(host: &cpal::Host, name: &str) -> Result<(cpal::Stream, Shared, String)> {
    if !cfg!(windows) {
        return Err(anyhow!("시스템 소리 캡처는 Windows(WASAPI loopback)에서만 지원됩니다"));
    }
    let dev = if name.is_empty() { None } else { host.output_devices().ok().and_then(|d| find_device(d, name)) };
    let dev = dev
        .or_else(|| host.default_output_device())
        .ok_or_else(|| anyhow!("출력 장치를 찾을 수 없습니다"))?;
    // WASAPI: 출력 장치에 input stream 을 만들면 loopback 캡처가 된다.
    let cfg = dev.default_output_config()?;
    let (st, sh) = build_capture(&dev, cfg)?;
    Ok((st, sh, dev.name().unwrap_or_default()))
}

fn run(
    opts: RecordingOptions,
    mut sink: Box<dyn BlockSink>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<StartInfo>>,
) -> Result<f64> {
    let host = cpal::default_host();
    let mut info = StartInfo::default();
    let mut streams: Vec<cpal::Stream> = vec![];
    let mut mixer = Mixer { mic: None, sys: None, written_blocks: 0 };

    if opts.capture_mic {
        match open_mic(&host, &opts.input_device) {
            Ok((st, sh, name)) => {
                streams.push(st);
                mixer.mic = Some(sh);
                info.mic = true;
                info.mic_device = name;
            }
            Err(e) => info.warnings.push(format!("마이크를 열 수 없습니다: {e}")),
        }
    }
    if opts.capture_system {
        match open_loopback(&host, &opts.output_device) {
            Ok((st, sh, name)) => {
                streams.push(st);
                mixer.sys = Some(sh);
                info.system = true;
                info.system_device = name;
            }
            Err(e) => info.warnings.push(format!("시스템 소리를 캡처할 수 없습니다: {e}")),
        }
    }
    if streams.is_empty() {
        let msg = if info.warnings.is_empty() {
            "녹음할 소스가 없습니다 (마이크/시스템 소리 모두 꺼져 있음)".to_string()
        } else {
            info.warnings.join(" / ")
        };
        let _ = ready.send(Err(anyhow!(msg)));
        sink.finish();
        return Ok(0.0);
    }

    let mut wav = match WavWriter::create(&opts.wav_path) {
        Ok(w) => w,
        Err(e) => {
            let _ = ready.send(Err(anyhow!("녹음 파일을 만들 수 없습니다: {e}")));
            sink.finish();
            return Ok(0.0);
        }
    };
    let mut src_file = std::fs::File::create(&opts.sources_path).ok();
    let _ = ready.send(Ok(info));

    let mut clock = Instant::now();
    let mut active = Duration::ZERO; // 일시정지를 제외한 누적 시간
    let mut was_paused = false;
    let (mut peak_mic, mut peak_sys) = (0.0f32, 0.0f32);
    let mut last_level = Instant::now();
    let mut io_err: Option<std::io::Error> = None;

    let mut emit_blocks = |mixer: &mut Mixer, target: u64, sink: &mut Box<dyn BlockSink>, pm: &mut f32, ps: &mut f32| {
        while mixer.written_blocks < target {
            let idx = mixer.written_blocks;
            let (samples, rm, rs) = mixer.next_block();
            *pm = pm.max(rm);
            *ps = ps.max(rs);
            let (qm, qs) = (quantize_level(rm), quantize_level(rs));
            if let Err(e) = wav.write(&samples) {
                io_err = Some(e);
                return;
            }
            if let Some(f) = src_file.as_mut() {
                let _ = f.write_all(&[qm, qs]);
            }
            sink.on_block(idx, &samples, qm, qs);
        }
    };

    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = Instant::now();
        let is_paused = paused.load(Ordering::SeqCst);
        if !was_paused {
            active += now - clock;
        }
        clock = now;
        if is_paused && !was_paused {
            mixer.drain();
        }
        if !is_paused && was_paused {
            mixer.drain();
        }
        was_paused = is_paused;
        let stopping = stop.load(Ordering::SeqCst);

        if !is_paused || stopping {
            let cushion = if stopping { 0.0 } else { CUSHION_SEC };
            let target = (((active.as_secs_f64() - cushion).max(0.0)) * 10.0).floor() as u64;
            emit_blocks(&mut mixer, target, &mut sink, &mut peak_mic, &mut peak_sys);
        }
        if stopping {
            break;
        }
        if last_level.elapsed() >= Duration::from_millis(150) {
            sink.on_level(peak_mic, peak_sys, mixer.written_blocks as f64 / 10.0, is_paused);
            peak_mic = 0.0;
            peak_sys = 0.0;
            last_level = Instant::now();
        }
    }
    drop(streams);
    drop(emit_blocks);
    let samples = wav.finalize()?;
    sink.finish();
    if let Some(e) = io_err {
        return Err(anyhow!("녹음 파일 쓰기 실패 (디스크 공간 확인): {e}"));
    }
    Ok(samples as f64 / SAMPLE_RATE as f64)
}

/// sources.bin 로드: 블록(100ms)별 (mic_q, sys_q)
pub fn load_sources(path: &std::path::Path) -> Vec<(u8, u8)> {
    std::fs::read(path)
        .map(|b| b.chunks_exact(2).map(|c| (c[0], c[1])).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_pads_missing_source_and_mixes() {
        let mut mic_src = SrcBuf::new(48000, 2);
        let mut sys_src = SrcBuf::new(16000, 1);
        let (mic, sys) = (mic_src.queue(), sys_src.queue());
        // mic: 48k stereo 0.2 DC 0.2초, sys: 없음(무음 구간에는 loopback 패킷이 오지 않는다)
        mic_src.push_interleaved(std::iter::repeat(0.2).take(48000 * 2 / 5));
        let mut m = Mixer { mic: Some(mic.clone()), sys: Some(sys.clone()), written_blocks: 0 };
        let (s, rm, rs) = m.next_block();
        assert_eq!(s.len(), BLOCK);
        assert!(rm > 0.15 && rs == 0.0);
        sys_src.push_interleaved(std::iter::repeat(0.9).take(BLOCK));
        let (s, _, rs) = m.next_block();
        assert!(rs > 0.8);
        // 0.2 + 0.9 -> 클리핑
        assert_eq!(s[BLOCK - 1], 32767);
        assert_eq!(m.written_blocks, 2);
    }
}
