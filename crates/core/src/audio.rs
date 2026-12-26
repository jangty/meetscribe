//! 오디오 유틸: 리샘플러, RMS, 레벨 양자화.

/// 스트리밍 리샘플러 (windowed-sinc low-pass + 선형 보간). STT 용 16kHz 변환에 충분한 품질.
pub struct Resampler {
    ratio: f64, // in_rate / out_rate
    taps: Vec<f32>,
    hist: Vec<f32>, // 직전 입력 (taps-1 개)
    prev: f32,      // 직전 필터 출력
    pos: f64,
    passthrough: bool,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let ratio = in_rate as f64 / out_rate as f64;
        let passthrough = in_rate == out_rate;
        let taps = if ratio > 1.0 {
            // cutoff: 출력 나이퀴스트의 90%
            let fc = 0.45 / ratio; // normalized (cycles/sample)
            let n = ((ratio * 16.0).ceil() as usize).clamp(16, 192) | 1;
            let m = (n - 1) as f64;
            let mut t: Vec<f32> = (0..n)
                .map(|i| {
                    let x = i as f64 - m / 2.0;
                    let sinc = if x.abs() < 1e-9 {
                        2.0 * fc
                    } else {
                        (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x)
                    };
                    let w = 0.54 - 0.46 * (2.0 * std::f64::consts::PI * i as f64 / m).cos();
                    (sinc * w) as f32
                })
                .collect();
            let sum: f32 = t.iter().sum();
            t.iter_mut().for_each(|v| *v /= sum);
            t
        } else {
            vec![1.0]
        };
        let hist = vec![0.0; taps.len() - 1];
        Self { ratio, taps, hist, prev: 0.0, pos: 0.0, passthrough }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        let nt = self.taps.len();
        // buf[0] = prev, buf[1..] = 필터링된 새 샘플
        let mut buf = Vec::with_capacity(input.len() + 1);
        buf.push(self.prev);
        if nt == 1 {
            buf.extend_from_slice(input);
        } else {
            let mut ext = Vec::with_capacity(self.hist.len() + input.len());
            ext.extend_from_slice(&self.hist);
            ext.extend_from_slice(input);
            for i in 0..input.len() {
                let w = &ext[i..i + nt];
                let mut acc = 0.0f32;
                for (a, b) in w.iter().zip(self.taps.iter()) {
                    acc += a * b;
                }
                buf.push(acc);
            }
            let keep = nt - 1;
            self.hist.copy_from_slice(&ext[ext.len() - keep..]);
        }
        let m = input.len();
        while self.pos + 1.0 <= m as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            out.push(buf[i] * (1.0 - frac) + buf[i + 1] * frac);
            self.pos += self.ratio;
        }
        self.pos -= m as f64;
        self.prev = buf[m];
    }
}

pub fn rms_f32(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt()
}

pub fn rms_i16(s: &[i16]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    let sum: f64 = s.iter().map(|v| (*v as f64 / 32768.0).powi(2)).sum();
    (sum / s.len() as f64).sqrt() as f32
}

/// RMS(0..1) -> u8 (-90dB..0dB 로그 스케일)
pub fn quantize_level(rms: f32) -> u8 {
    if rms <= 0.0 {
        return 0;
    }
    let db = 20.0 * rms.log10();
    (((db + 90.0) / 90.0).clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn dequantize_level(q: u8) -> f32 {
    if q == 0 {
        return 0.0;
    }
    let db = q as f32 / 255.0 * 90.0 - 90.0;
    10f32.powf(db / 20.0)
}

pub fn f32_to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// 침묵 판정 기준 (mixed RMS)
pub const SILENCE_RMS: f32 = 0.004;

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn resample_48k_to_16k_preserves_tone_and_length() {
        let input = sine(48000, 440.0, 2.0);
        let mut r = Resampler::new(48000, 16000);
        let mut out = Vec::new();
        for c in input.chunks(479) {
            r.process(c, &mut out);
        }
        assert!((out.len() as i64 - 32000).abs() < 4, "len={}", out.len());
        let rms = rms_f32(&out[1000..]);
        assert!((rms - 0.3535).abs() < 0.02, "rms={rms}");
    }

    #[test]
    fn resample_rejects_aliasing() {
        // 12kHz 톤은 16k 출력의 나이퀴스트(8k) 위 -> 크게 감쇠되어야 한다
        let input = sine(48000, 12000.0, 1.0);
        let mut r = Resampler::new(48000, 16000);
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert!(rms_f32(&out[500..]) < 0.02);
    }

    #[test]
    fn resample_44k1_and_upsample() {
        let mut out = Vec::new();
        Resampler::new(44100, 16000).process(&sine(44100, 300.0, 1.0), &mut out);
        assert!((out.len() as i64 - 16000).abs() < 4);
        let mut out = Vec::new();
        Resampler::new(8000, 16000).process(&sine(8000, 300.0, 1.0), &mut out);
        assert!((out.len() as i64 - 16000).abs() < 4);
        assert!((rms_f32(&out[100..]) - 0.3535).abs() < 0.02);
    }

    #[test]
    fn level_quantization_roundtrip() {
        for v in [0.001f32, 0.01, 0.1, 0.5] {
            let d = dequantize_level(quantize_level(v));
            assert!((d / v - 1.0).abs() < 0.05);
        }
        assert_eq!(quantize_level(0.0), 0);
    }
}
