//! 외부 오디오/비디오 파일(mp3, m4a, mp4, wav, flac, ogg ...)을 16kHz mono WAV 로 변환한다.
//! 패킷 단위로 스트리밍 처리하므로 수 시간짜리 파일도 메모리를 거의 쓰지 않는다.

use crate::audio::{f32_to_i16, Resampler};
use crate::wav::{WavWriter, SAMPLE_RATE};
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// 변환 후 길이(초)를 돌려준다. progress 는 0..1 (전체 길이를 알 수 없으면 호출되지 않을 수 있다).
pub fn convert_to_wav(
    src: &Path,
    dst: &Path,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<f64> {
    let file = std::fs::File::open(src).with_context(|| format!("파일을 열 수 없습니다: {}", src.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = src.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_lowercase());
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| anyhow!("지원하지 않는 오디오 형식입니다 ({e}). mp3/m4a/mp4/wav/flac/ogg 를 지원합니다."))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
        .ok_or_else(|| anyhow!("오디오 트랙을 찾을 수 없습니다"))?;
    let track_id = track.id;
    let total_frames = track.codec_params.n_frames;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("지원하지 않는 코덱입니다: {e}"))?;

    let mut wav = WavWriter::create(dst)?;
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut resampler: Option<Resampler> = None;
    let mut mono: Vec<f32> = Vec::new();
    let mut out: Vec<f32> = Vec::new();
    let mut frames_done: u64 = 0;
    let mut last_report = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(wav);
            let _ = std::fs::remove_file(dst);
            return Err(anyhow!("취소됨"));
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => {
                if frames_done > 0 {
                    break; // 끝부분 손상은 무시하고 지금까지 변환한 것을 사용
                }
                return Err(anyhow!("오디오 읽기 실패: {e}"));
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(anyhow!("디코딩 실패: {e}")),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let frames = decoded.frames();
        if sbuf.as_ref().map(|b| b.capacity() < decoded.capacity() * ch).unwrap_or(true) {
            sbuf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        }
        let sb = sbuf.as_mut().unwrap();
        sb.copy_interleaved_ref(decoded);
        mono.clear();
        for fr in sb.samples().chunks_exact(ch) {
            mono.push(fr.iter().sum::<f32>() / ch as f32);
        }
        let rs = resampler.get_or_insert_with(|| Resampler::new(spec.rate, SAMPLE_RATE));
        out.clear();
        rs.process(&mono, &mut out);
        let pcm: Vec<i16> = out.iter().map(|v| f32_to_i16(*v)).collect();
        wav.write(&pcm)?;
        frames_done += frames as u64;
        if let Some(t) = total_frames {
            if t > 0 && frames_done - last_report > t / 100 {
                last_report = frames_done;
                progress((frames_done as f32 / t as f32).min(1.0));
            }
        }
    }
    let samples = wav.finalize()?;
    if samples == 0 {
        let _ = std::fs::remove_file(dst);
        return Err(anyhow!("오디오 데이터가 비어 있습니다"));
    }
    Ok(samples as f64 / SAMPLE_RATE as f64)
}
