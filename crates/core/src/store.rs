//! 파일 기반 저장소. 회의 1건 = 폴더 1개.
//!   <data>/meetings/<id>/meta.json, audio.wav, sources.bin, transcript.json, minutes.md, notes.md, history/

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Meeting {
    pub id: String,
    pub title: String,
    /// RFC3339 (로컬 타임존)
    pub created_at: String,
    pub duration_sec: f64,
    pub participants: String,
    /// "record" | "import" | "note"
    pub source: String,
    pub original_name: String,
    pub recording: bool,
    pub segment_count: usize,
    pub transcript_complete: bool,
    pub processed_sec: f64,
    // 아래는 조회 시 계산되는 값
    #[serde(skip_deserializing)]
    pub has_audio: bool,
    #[serde(skip_deserializing)]
    pub audio_bytes: u64,
    #[serde(skip_deserializing)]
    pub has_minutes: bool,
    #[serde(skip_deserializing)]
    pub minutes_updated: String,
    #[serde(skip_deserializing)]
    pub audio_path: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Segment {
    pub id: u32,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub speaker: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Transcript {
    pub segments: Vec<Segment>,
    /// 여기까지 받아쓰기 완료 (이어하기 기준점)
    pub processed_sec: f64,
    pub complete: bool,
    pub next_id: u32,
}

impl Transcript {
    pub fn push(&mut self, mut seg: Segment) -> Segment {
        self.next_id += 1;
        seg.id = self.next_id;
        self.segments.push(seg.clone());
        seg
    }

    pub fn text_len(&self) -> usize {
        self.segments.iter().map(|s| s.text.chars().count()).sum()
    }
}

pub struct Store {
    root: PathBuf,
    lock: Mutex<()>,
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("x")
    ));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() < 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl Store {
    pub fn new(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join("meetings"))
            .with_context(|| format!("데이터 폴더를 만들 수 없습니다: {}", root.display()))?;
        Ok(Self { root, lock: Mutex::new(()) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            anyhow::bail!("잘못된 회의 ID");
        }
        Ok(self.root.join("meetings").join(id))
    }

    pub fn audio_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir(id)?.join("audio.wav"))
    }

    pub fn sources_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir(id)?.join("sources.bin"))
    }

    pub fn create(&self, title: &str, source: &str) -> Result<Meeting> {
        let _g = self.lock.lock().unwrap();
        let now = chrono::Local::now();
        let base = now.format("%Y%m%d-%H%M%S").to_string();
        let mut id = base.clone();
        let mut n = 1;
        while self.root.join("meetings").join(&id).exists() {
            n += 1;
            id = format!("{base}-{n}");
        }
        let dir = self.root.join("meetings").join(&id);
        std::fs::create_dir_all(&dir)?;
        let title = if title.trim().is_empty() {
            format!("{} 회의", now.format("%Y-%m-%d %H:%M"))
        } else {
            title.trim().to_string()
        };
        let m = Meeting {
            id,
            title,
            created_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            source: source.into(),
            ..Default::default()
        };
        write_atomic(&dir.join("meta.json"), serde_json::to_string_pretty(&m)?.as_bytes())?;
        Ok(m)
    }

    fn decorate(&self, mut m: Meeting) -> Meeting {
        if let Ok(dir) = self.dir(&m.id) {
            let audio = dir.join("audio.wav");
            if let Ok(md) = std::fs::metadata(&audio) {
                m.has_audio = true;
                m.audio_bytes = md.len();
                m.audio_path = audio.to_string_lossy().to_string();
            }
            if let Ok(md) = std::fs::metadata(dir.join("minutes.md")) {
                m.has_minutes = md.len() > 0;
                if let Ok(t) = md.modified() {
                    let dt: chrono::DateTime<chrono::Local> = t.into();
                    m.minutes_updated = dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
                }
            }
        }
        m
    }

    pub fn get(&self, id: &str) -> Result<Meeting> {
        let s = std::fs::read_to_string(self.dir(id)?.join("meta.json"))
            .with_context(|| format!("회의를 찾을 수 없습니다: {id}"))?;
        let m: Meeting = serde_json::from_str(&s)?;
        Ok(self.decorate(m))
    }

    pub fn update_meta(&self, id: &str, f: impl FnOnce(&mut Meeting)) -> Result<Meeting> {
        let _g = self.lock.lock().unwrap();
        let path = self.dir(id)?.join("meta.json");
        let mut m: Meeting = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        f(&mut m);
        write_atomic(&path, serde_json::to_string_pretty(&m)?.as_bytes())?;
        Ok(self.decorate(m))
    }

    pub fn list(&self) -> Vec<Meeting> {
        let mut out = vec![];
        if let Ok(rd) = std::fs::read_dir(self.root.join("meetings")) {
            for e in rd.flatten() {
                if let Some(id) = e.file_name().to_str() {
                    if let Ok(m) = self.get(id) {
                        out.push(m);
                    }
                }
            }
        }
        out.sort_by(|a, b| b.id.cmp(&a.id));
        out
    }

    pub fn load_transcript(&self, id: &str) -> Result<Transcript> {
        match std::fs::read_to_string(self.dir(id)?.join("transcript.json")) {
            Ok(s) => Ok(serde_json::from_str(&s)?),
            Err(_) => Ok(Transcript::default()),
        }
    }

    pub fn save_transcript(&self, id: &str, t: &Transcript) -> Result<()> {
        write_atomic(&self.dir(id)?.join("transcript.json"), serde_json::to_string(t)?.as_bytes())?;
        self.update_meta(id, |m| {
            m.segment_count = t.segments.len();
            m.transcript_complete = t.complete;
            m.processed_sec = t.processed_sec;
        })?;
        Ok(())
    }

    /// transcript 를 읽고-수정하고-저장하는 것을 직렬화한다.
    pub fn with_transcript<R>(&self, id: &str, f: impl FnOnce(&mut Transcript) -> R) -> Result<R> {
        static TLOCK: Mutex<()> = Mutex::new(());
        let _g = TLOCK.lock().unwrap();
        let mut t = self.load_transcript(id)?;
        let r = f(&mut t);
        self.save_transcript(id, &t)?;
        Ok(r)
    }

    pub fn read_text(&self, id: &str, name: &str) -> String {
        self.dir(id)
            .ok()
            .and_then(|d| std::fs::read_to_string(d.join(name)).ok())
            .unwrap_or_default()
    }

    pub fn minutes(&self, id: &str) -> String {
        self.read_text(id, "minutes.md")
    }

    pub fn notes(&self, id: &str) -> String {
        self.read_text(id, "notes.md")
    }

    pub fn save_notes(&self, id: &str, content: &str) -> Result<()> {
        write_atomic(&self.dir(id)?.join("notes.md"), content.as_bytes())
    }

    /// 회의록 저장. backup=true 이면 기존 내용을 history/ 에 보관한다 (AI 재생성으로 수정본을 잃지 않도록).
    pub fn save_minutes(&self, id: &str, content: &str, backup: bool) -> Result<()> {
        let dir = self.dir(id)?;
        let path = dir.join("minutes.md");
        if backup {
            if let Ok(old) = std::fs::read_to_string(&path) {
                if !old.trim().is_empty() && old != content {
                    let h = dir.join("history");
                    std::fs::create_dir_all(&h)?;
                    let base = format!("minutes-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                    let mut p = h.join(format!("{base}.md"));
                    let mut n = 1;
                    while p.exists() {
                        n += 1;
                        p = h.join(format!("{base}-{n}.md"));
                    }
                    std::fs::write(p, old)?;
                }
            }
        }
        write_atomic(&path, content.as_bytes())
    }

    pub fn history(&self, id: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .dir(id)
            .ok()
            .and_then(|d| std::fs::read_dir(d.join("history")).ok())
            .map(|rd| rd.flatten().filter_map(|e| e.file_name().to_str().map(String::from)).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    }

    pub fn read_history(&self, id: &str, name: &str) -> Result<String> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            anyhow::bail!("잘못된 파일명");
        }
        Ok(std::fs::read_to_string(self.dir(id)?.join("history").join(name))?)
    }

    /// what: "all" | "audio" | "minutes" | "transcript"
    pub fn delete(&self, id: &str, what: &str) -> Result<()> {
        let dir = self.dir(id)?;
        match what {
            "all" => std::fs::remove_dir_all(&dir)?,
            "audio" => {
                std::fs::remove_file(dir.join("audio.wav")).ok();
                std::fs::remove_file(dir.join("sources.bin")).ok();
            }
            "minutes" => {
                // 삭제 전 history 로 보관
                self.save_minutes(id, "", true)?;
                std::fs::remove_file(dir.join("minutes.md")).ok();
            }
            "transcript" => {
                std::fs::remove_file(dir.join("transcript.json")).ok();
                self.update_meta(id, |m| {
                    m.segment_count = 0;
                    m.transcript_complete = false;
                    m.processed_sec = 0.0;
                })?;
            }
            _ => anyhow::bail!("알 수 없는 삭제 대상: {what}"),
        }
        Ok(())
    }

    /// 제목/참석자/회의록/받아쓰기 전체에서 검색. 일치하는 회의 ID 와 발췌를 돌려준다.
    pub fn search(&self, query: &str) -> Vec<(String, String)> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        let mut out = vec![];
        for m in self.list() {
            let mut hit: Option<String> = None;
            if m.title.to_lowercase().contains(&q) || m.participants.to_lowercase().contains(&q) {
                hit = Some(String::new());
            }
            if hit.is_none() {
                hit = excerpt(&self.minutes(&m.id), &q);
            }
            if hit.is_none() {
                hit = excerpt(&self.notes(&m.id), &q);
            }
            if hit.is_none() {
                if let Ok(t) = self.load_transcript(&m.id) {
                    hit = t
                        .segments
                        .iter()
                        .find(|s| s.text.to_lowercase().contains(&q))
                        .map(|s| s.text.clone());
                }
            }
            if let Some(h) = hit {
                out.push((m.id, h));
            }
        }
        out
    }
}

fn excerpt(text: &str, q_lower: &str) -> Option<String> {
    for line in text.lines() {
        if line.to_lowercase().contains(q_lower) {
            let t: String = line.trim().chars().take(120).collect();
            return Some(t);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_lifecycle() {
        let root = std::env::temp_dir().join(format!("ms-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let s = Store::new(root.clone()).unwrap();
        let a = s.create("주간 회의", "record").unwrap();
        let b = s.create("", "import").unwrap();
        assert_ne!(a.id, b.id);
        assert!(b.title.ends_with("회의"));
        s.save_minutes(&a.id, "# v1\n배포 일정 논의", false).unwrap();
        s.save_minutes(&a.id, "# v2", true).unwrap();
        assert_eq!(s.minutes(&a.id), "# v2");
        assert_eq!(s.history(&a.id).len(), 1);
        s.with_transcript(&a.id, |t| {
            t.push(Segment { start: 0.0, end: 1.0, text: "쿠버네티스 업그레이드".into(), ..Default::default() });
            t.processed_sec = 1.0;
        })
        .unwrap();
        let m = s.get(&a.id).unwrap();
        assert_eq!(m.segment_count, 1);
        assert!(m.has_minutes);
        assert_eq!(s.search("쿠버네티스").len(), 1);
        assert_eq!(s.search("주간").len(), 1);
        assert_eq!(s.list().len(), 2);
        assert!(s.dir("../x").is_err());
        s.delete(&a.id, "minutes").unwrap();
        assert!(!s.get(&a.id).unwrap().has_minutes);
        assert_eq!(s.history(&a.id).len(), 2);
        s.delete(&a.id, "all").unwrap();
        assert_eq!(s.list().len(), 1);
        std::fs::remove_dir_all(&root).ok();
    }
}
