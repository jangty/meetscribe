//! 실시간 받아쓰기를 위한 청크 분할기.
//! 기준 길이(min) 이후 첫 침묵에서 끊고, max 길이에서는 강제로 끊는다. 무음 청크는 버린다.

use crate::audio::{rms_i16, SILENCE_RMS};

#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub start_sec: f64,
    pub samples: Vec<i16>,
    /// 블록(100ms)별 (mic_q, sys_q)
    pub levels: Vec<(u8, u8)>,
}

impl AudioChunk {
    pub fn duration(&self) -> f64 {
        self.samples.len() as f64 / crate::wav::SAMPLE_RATE as f64
    }
}

pub struct LiveSegmenter {
    min_blocks: usize,
    max_blocks: usize,
    buf: Vec<i16>,
    levels: Vec<(u8, u8)>,
    start_block: u64,
    voiced: usize,
    trailing_silence: usize,
}

impl LiveSegmenter {
    pub fn new(chunk_seconds: u32) -> Self {
        let c = chunk_seconds.clamp(3, 120) as usize;
        Self {
            min_blocks: c * 10,
            max_blocks: c * 20,
            buf: Vec::new(),
            levels: Vec::new(),
            start_block: 0,
            voiced: 0,
            trailing_silence: 0,
        }
    }

    /// 블록을 추가하고, 청크가 완성되면 돌려준다.
    pub fn push(&mut self, index: u64, samples: &[i16], mic_q: u8, sys_q: u8) -> Option<AudioChunk> {
        if self.levels.is_empty() {
            self.start_block = index;
        }
        let silent = rms_i16(samples) < SILENCE_RMS;
        // 앞쪽 무음은 쌓지 않는다 (청크 시작을 발화 시작에 맞춤)
        if silent && self.voiced == 0 {
            self.buf.clear();
            self.levels.clear();
            return None;
        }
        self.buf.extend_from_slice(samples);
        self.levels.push((mic_q, sys_q));
        if silent {
            self.trailing_silence += 1;
        } else {
            self.voiced += 1;
            self.trailing_silence = 0;
        }
        let n = self.levels.len();
        // 발화 후 1.5초 이상 조용하면 길이와 무관하게 끊는다 (문장 끝 -> 빠른 표시)
        let long_pause = self.trailing_silence >= 15 && self.voiced >= 5;
        if (n >= self.min_blocks && self.trailing_silence >= 4) || n >= self.max_blocks || long_pause {
            return self.flush();
        }
        None
    }

    /// 남은 내용을 청크로 내보낸다 (녹음 종료 시).
    pub fn flush(&mut self) -> Option<AudioChunk> {
        let voiced = self.voiced;
        let chunk = AudioChunk {
            start_sec: self.start_block as f64 / 10.0,
            samples: std::mem::take(&mut self.buf),
            levels: std::mem::take(&mut self.levels),
        };
        self.voiced = 0;
        self.trailing_silence = 0;
        // 발화가 0.3초 미만이면 버린다 (Whisper 환각 방지)
        if voiced < 3 {
            None
        } else {
            Some(chunk)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::BLOCK;

    fn voice() -> Vec<i16> {
        (0..BLOCK).map(|i| ((i as f32 * 0.3).sin() * 8000.0) as i16).collect()
    }
    fn quiet() -> Vec<i16> {
        vec![0; BLOCK]
    }

    #[test]
    fn cuts_at_silence_after_min_and_forces_at_max() {
        let mut s = LiveSegmenter::new(3); // min 30 blocks, max 60
        let mut out = vec![];
        let mut idx = 0u64;
        let mut feed = |s: &mut LiveSegmenter, v: Vec<i16>, n: usize, out: &mut Vec<AudioChunk>| {
            for _ in 0..n {
                if let Some(c) = s.push(idx, &v, 100, 0) {
                    out.push(c);
                }
                idx += 1;
            }
        };
        feed(&mut s, quiet(), 20, &mut out); // 앞 무음은 무시
        feed(&mut s, voice(), 35, &mut out);
        assert!(out.is_empty());
        feed(&mut s, quiet(), 4, &mut out); // min 이후 0.4초 침묵 -> cut
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start_sec, 2.0);
        assert_eq!(out[0].levels.len(), 39);
        feed(&mut s, voice(), 70, &mut out); // 침묵 없이 max 초과 -> 강제 cut
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].levels.len(), 60);
        feed(&mut s, voice(), 8, &mut out);
        feed(&mut s, quiet(), 15, &mut out); // 긴 침묵 -> 짧아도 cut
        assert_eq!(out.len(), 3);
        feed(&mut s, voice(), 2, &mut out);
        assert!(s.flush().is_none()); // 너무 짧은 발화는 버림
    }
}
