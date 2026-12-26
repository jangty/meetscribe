//! 16kHz mono PCM16 WAV 입출력.
//! Writer 는 주기적으로 헤더를 갱신하므로 녹음 중 비정상 종료되어도 파일이 유효하다.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const SAMPLE_RATE: u32 = 16000;

fn header(data_bytes: u32, sample_rate: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36u32.wrapping_add(data_bytes)).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

pub fn encode_wav(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(&header((samples.len() * 2) as u32, SAMPLE_RATE));
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub struct WavWriter {
    file: BufWriter<File>,
    data_bytes: u64,
    last_patch: u64,
}

impl WavWriter {
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut file = BufWriter::new(File::create(path)?);
        file.write_all(&header(0, SAMPLE_RATE))?;
        Ok(Self { file, data_bytes: 0, last_patch: 0 })
    }

    pub fn write(&mut self, samples: &[i16]) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.data_bytes += bytes.len() as u64;
        // 약 5초마다 헤더 갱신
        if self.data_bytes - self.last_patch >= (SAMPLE_RATE as u64) * 2 * 5 {
            self.patch_header()?;
        }
        Ok(())
    }

    pub fn samples_written(&self) -> u64 {
        self.data_bytes / 2
    }

    fn patch_header(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let f = self.file.get_mut();
        let size = self.data_bytes.min(u32::MAX as u64 - 36) as u32;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&header(size, SAMPLE_RATE))?;
        f.seek(SeekFrom::End(0))?;
        f.flush()?;
        self.last_patch = self.data_bytes;
        Ok(())
    }

    pub fn finalize(mut self) -> io::Result<u64> {
        self.patch_header()?;
        Ok(self.data_bytes / 2)
    }
}

pub struct WavReader {
    file: File,
    data_offset: u64,
    total_samples: u64,
}

impl WavReader {
    /// 이 앱이 만든 표준 포맷(16kHz mono PCM16)만 지원한다. 그 외는 decode 모듈로 변환 후 사용.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut riff = [0u8; 12];
        file.read_exact(&mut riff)?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            anyhow::bail!("WAV 파일이 아닙니다");
        }
        let mut pos = 12u64;
        let mut fmt_ok = false;
        loop {
            let mut ch = [0u8; 8];
            file.seek(SeekFrom::Start(pos))?;
            if file.read_exact(&mut ch).is_err() {
                anyhow::bail!("WAV data chunk 를 찾을 수 없습니다");
            }
            let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
            let body = pos + 8;
            match &ch[0..4] {
                b"fmt " => {
                    let mut f = [0u8; 16];
                    file.read_exact(&mut f)?;
                    let format = u16::from_le_bytes([f[0], f[1]]);
                    let channels = u16::from_le_bytes([f[2], f[3]]);
                    let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
                    let bits = u16::from_le_bytes([f[14], f[15]]);
                    if format != 1 || channels != 1 || rate != SAMPLE_RATE || bits != 16 {
                        anyhow::bail!(
                            "지원하지 않는 WAV 포맷 (format={format}, ch={channels}, rate={rate}, bits={bits})"
                        );
                    }
                    fmt_ok = true;
                }
                b"data" => {
                    if !fmt_ok {
                        anyhow::bail!("WAV fmt chunk 가 없습니다");
                    }
                    // 헤더가 갱신되기 전에 종료된 파일은 파일 길이로 보정한다.
                    let avail = file_len.saturating_sub(body);
                    let data = if size == 0 || size > avail { avail } else { size };
                    return Ok(Self { file, data_offset: body, total_samples: data / 2 });
                }
                _ => {}
            }
            pos = body + size + (size & 1);
        }
    }

    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    pub fn duration_sec(&self) -> f64 {
        self.total_samples as f64 / SAMPLE_RATE as f64
    }

    pub fn read_range(&mut self, start: u64, count: usize) -> io::Result<Vec<i16>> {
        if start >= self.total_samples {
            return Ok(vec![]);
        }
        let n = count.min((self.total_samples - start) as usize);
        let mut bytes = vec![0u8; n * 2];
        self.file.seek(SeekFrom::Start(self.data_offset + start * 2))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_crash_recovery() {
        let dir = std::env::temp_dir().join(format!("ms-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        let samples: Vec<i16> = (0..SAMPLE_RATE as i32 * 7).map(|i| (i % 1000) as i16).collect();
        {
            let mut w = WavWriter::create(&p).unwrap();
            w.write(&samples).unwrap();
            // finalize 없이 flush 만 (비정상 종료 시뮬레이션)
            w.file.flush().unwrap();
        }
        let mut r = WavReader::open(&p).unwrap();
        assert_eq!(r.total_samples(), samples.len() as u64);
        assert_eq!(r.read_range(100, 5).unwrap(), &samples[100..105]);

        let mut w = WavWriter::create(&p).unwrap();
        w.write(&samples[..1000]).unwrap();
        assert_eq!(w.finalize().unwrap(), 1000);
        let mut r = WavReader::open(&p).unwrap();
        assert_eq!(r.total_samples(), 1000);
        assert_eq!(r.read_range(990, 100).unwrap().len(), 10);
        let enc = encode_wav(&samples[..10]);
        assert_eq!(enc.len(), 44 + 20);
        std::fs::remove_dir_all(&dir).ok();
    }
}
