//! 회의록 생성: 템플릿, 프롬프트, 긴 회의 분할 요약(map-reduce).

use crate::config::Template;
use crate::llm::{LlmClient, Msg};
use crate::store::{Meeting, Segment};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn builtin_templates() -> Vec<Template> {
    let t = |id: &str, name: &str, ins: &str| Template { id: id.into(), name: name.into(), instructions: ins.trim().into(), builtin: true };
    vec![
        t("standard", "표준 회의록", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자 — 알 수 없으면 대화에서 확인되는 화자만}

## 요약
(회의 전체를 3~5문장으로. 결론부터.)

## 주요 논의 내용
### {주제 1}
- (논의된 내용, 근거, 제기된 의견을 구체적으로. 수치·일정·고유명사는 그대로.)
### {주제 2}
- ...

## 결정 사항
- (합의/확정된 것만. 없으면 "없음")

## 액션 아이템
| 담당자 | 할 일 | 기한 |
|---|---|---|
| (언급된 경우만, 없으면 "미정") | | |

## 미결 사항 / 후속 논의
- (결론 나지 않은 쟁점, 다음 회의 안건)
"#),
        t("weekly", "주간/정기 회의", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자}

## 한 줄 요약

## 지난 액션 아이템 점검
| 항목 | 담당자 | 상태(완료/진행/지연) | 비고 |
|---|---|---|---|
(참고 회의록이 있으면 그 액션 아이템을 기준으로, 이번 회의에서 언급된 진행 상황을 채운다. 언급되지 않은 항목은 "언급 없음")

## 담당자별/프로젝트별 진행 상황
### {이름 또는 프로젝트}
- 진행:
- 이슈/리스크:
- 다음 주 계획:

## 결정 사항

## 신규 액션 아이템
| 담당자 | 할 일 | 기한 |
|---|---|---|

## 다음 회의 안건
"#),
        t("one_on_one", "1:1 미팅", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자}

## 요약

## 논의 주제
### {주제}
- 현재 상황:
- 의견/피드백:
- 합의한 방향:

## 지원 요청 / 장애물

## 액션 아이템
| 담당자 | 할 일 | 기한 |
|---|---|---|

## 다음 1:1 에서 이어갈 내용
"#),
        t("customer", "고객/외부 미팅", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자 (소속 구분)}

## 요약

## 고객 요구사항 / 니즈
- (요구사항별로. 고객이 사용한 표현과 수치를 살려서)

## 고객 질문과 답변
| 질문 | 답변 | 후속 조치 필요 |
|---|---|---|

## 우려 사항 / 리스크

## 합의 사항

## 후속 조치
| 담당자 | 할 일 | 기한 |
|---|---|---|
"#),
        t("brainstorm", "브레인스토밍", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자}

## 목표 / 문제 정의

## 아이디어 목록
### {테마}
- **{아이디어}** — 제안자(알 수 있으면), 핵심 내용, 장단점

## 유망 아이디어와 선정 이유

## 다음 단계
| 담당자 | 할 일 | 기한 |
|---|---|---|
"#),
        t("tech_review", "기술 리뷰/장애 회고", r#"
# {회의 제목}

- **일시**: {일시}
- **참석자**: {참석자}

## 요약

## 배경 / 현황
- (시스템, 버전, 수치, 타임라인을 정확히)

## 논의된 옵션과 트레이드오프
| 옵션 | 장점 | 단점/리스크 | 비고 |
|---|---|---|---|

## 결정 사항과 근거

## 액션 아이템
| 담당자 | 할 일 | 기한 |
|---|---|---|

## 리스크 / 확인 필요 사항
"#),
    ]
}

pub fn all_templates(user: &[Template]) -> Vec<Template> {
    let mut v = builtin_templates();
    v.extend(user.iter().filter(|t| !t.id.is_empty()).cloned());
    v
}

pub fn find_template(user: &[Template], id: &str) -> Template {
    let all = all_templates(user);
    all.iter().find(|t| t.id == id).cloned().unwrap_or_else(|| all[0].clone())
}

const SYSTEM: &str = "당신은 숙련된 회의록 작성자입니다. 회의 대화록(음성 인식 결과)을 읽고 정확하고 읽기 쉬운 한국어 회의록을 작성합니다.

원칙:
- 대화록에 있는 내용만 쓴다. 추측으로 결정 사항, 담당자, 기한, 수치를 만들어내지 않는다. 불확실하면 \"(확인 필요)\"라고 적는다.
- 음성 인식 오류(동음이의어, 잘못 인식된 고유명사·기술 용어)는 문맥으로 바로잡는다.
- 잡담, 반복, 추임새는 빼고 정보 밀도를 높인다. 단, 수치·일정·고유명사·결정의 근거는 빠뜨리지 않는다.
- 화자 표시가 있으면 누가 말했는지 반영한다. \"나\"/\"상대방\" 같은 임시 표시는 참석자 정보로 실명을 알 수 있을 때만 바꾼다.
- 출력은 마크다운 본문만. 인사말, 설명, 코드펜스(```)로 전체를 감싸는 것은 금지.";

pub fn fmt_time(sec: f64) -> String {
    let s = sec.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// 대화록을 LLM 입력용 텍스트로. 같은 화자의 연속 발화는 합친다.
pub fn format_transcript(segs: &[Segment]) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    let mut cur_speaker: Option<&str> = None;
    let mut cur_len = 0usize;
    for s in segs {
        let text = s.text.trim();
        if text.is_empty() {
            continue;
        }
        let same = cur_speaker == Some(s.speaker.as_str()) && cur_len < 400 && !lines.is_empty();
        if same {
            let last = lines.last_mut().unwrap();
            last.push(' ');
            last.push_str(text);
            cur_len += text.chars().count();
        } else {
            let who = if s.speaker.is_empty() { String::new() } else { format!(" {}:", s.speaker) };
            lines.push(format!("[{}]{} {}", fmt_time(s.start), who, text));
            cur_speaker = Some(s.speaker.as_str());
            cur_len = text.chars().count();
        }
    }
    lines
}

/// 줄 단위로 budget(글자 수) 이하의 묶음으로 나눈다.
pub fn split_lines(lines: &[String], budget: usize) -> Vec<String> {
    let mut parts = vec![];
    let mut cur = String::new();
    let mut cur_n = 0usize;
    for l in lines {
        let n = l.chars().count() + 1;
        if cur_n + n > budget && cur_n > 0 {
            parts.push(std::mem::take(&mut cur));
            cur_n = 0;
        }
        if n > budget {
            // 한 줄이 예산보다 길면 잘라서 넣는다
            let chars: Vec<char> = l.chars().collect();
            for c in chars.chunks(budget.max(1)) {
                parts.push(c.iter().collect());
            }
            continue;
        }
        cur.push_str(l);
        cur.push('\n');
        cur_n += n;
    }
    if cur_n > 0 {
        parts.push(cur);
    }
    parts
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let t: String = s.chars().take(max).collect();
    format!("{t}\n…(길이 제한으로 이하 생략)")
}

#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Reference {
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct MinutesInput {
    pub meeting: Meeting,
    pub segments: Vec<Segment>,
    pub notes: String,
    pub references: Vec<Reference>,
    pub template: Template,
    pub extra_instructions: String,
}

pub enum Progress<'a> {
    Stage(&'a str, f32),
    Delta(&'a str),
}

fn meta_block(m: &Meeting) -> String {
    let date = chrono::DateTime::parse_from_rfc3339(&m.created_at)
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| m.created_at.clone());
    let mut s = format!("- 회의 제목: {}\n- 일시: {}\n", m.title, date);
    if m.duration_sec > 0.0 {
        s.push_str(&format!("- 길이: {}\n", fmt_time(m.duration_sec)));
    }
    if !m.participants.trim().is_empty() {
        s.push_str(&format!("- 참석자: {}\n", m.participants.trim()));
    }
    s
}

fn references_block(refs: &[Reference], budget: usize) -> String {
    if refs.is_empty() || budget < 200 {
        return String::new();
    }
    let per = budget / refs.len();
    let mut s = String::from(
        "\n## 참고: 지난 회의록\n아래는 사용자가 제공한 이전 회의록입니다. 용어·프로젝트 맥락을 맞추고, 이전 액션 아이템/미결 사항이 이번 회의에서 어떻게 다뤄졌는지 연결하는 데 사용하세요. 이번 회의에서 언급되지 않은 내용을 이번 회의 내용처럼 쓰면 안 됩니다. 이전 회의와 이어지는 내용이 있으면 회의록 끝에 `## 지난 회의 대비 진행 상황` 섹션을 추가하세요.\n",
    );
    for r in refs {
        s.push_str(&format!("\n<지난_회의록 이름=\"{}\">\n{}\n</지난_회의록>\n", r.name, truncate_chars(r.text.trim(), per)));
    }
    s
}

fn final_instructions(inp: &MinutesInput) -> String {
    let mut s = format!(
        "\n## 작성 형식\n아래 구조를 따라 회의록을 작성하세요. `{{...}}` 와 괄호 안 안내문은 실제 내용으로 바꾸고, 해당 내용이 없는 섹션은 \"없음\"으로 적습니다.\n\n{}\n",
        inp.template.instructions
    );
    if !inp.extra_instructions.trim().is_empty() {
        s.push_str(&format!("\n## 추가 요청 (우선 적용)\n{}\n", inp.extra_instructions.trim()));
    }
    s
}

/// 회의록을 생성한다. 대화록이 컨텍스트를 넘으면 구간별 노트 -> 통합의 2단계로 처리한다.
pub async fn generate(
    llm: &LlmClient,
    inp: &MinutesInput,
    progress: &mut (dyn FnMut(Progress) + Send),
    cancel: &AtomicBool,
) -> Result<String> {
    let budget = llm.input_char_budget();
    let lines = format_transcript(&inp.segments);
    let notes = truncate_chars(inp.notes.trim(), budget / 6);
    let notes_block = if notes.is_empty() {
        String::new()
    } else {
        format!("\n## 사용자가 회의 중 작성한 메모 (중요도 높음, 반드시 반영)\n{notes}\n")
    };
    let instr = final_instructions(inp);
    let meta = meta_block(&inp.meeting);
    let fixed = SYSTEM.chars().count() + instr.chars().count() + meta.chars().count() + notes_block.chars().count() + 200;
    let avail = budget.saturating_sub(fixed).max(1000);
    let transcript_len: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    if transcript_len == 0 && notes.is_empty() {
        anyhow::bail!("받아쓰기 내용이 없습니다. 먼저 받아쓰기를 실행하세요.");
    }

    // 참고 회의록은 남는 공간의 최대 30%
    let ref_budget = if inp.references.is_empty() { 0 } else { (avail * 3 / 10).min(inp.references.iter().map(|r| r.text.chars().count() + 300).sum()) };
    let body_budget = avail - ref_budget;
    let refs = references_block(&inp.references, ref_budget);

    let body = if transcript_len <= body_budget {
        format!("\n## 회의 대화록\n{}", lines.join("\n"))
    } else {
        // map: 구간별 상세 노트
        let map_budget = budget.saturating_sub(SYSTEM.chars().count() + 700).max(600);
        let parts = split_lines(&lines, map_budget);
        let total = parts.len();
        let mut notes_parts: Vec<String> = Vec::with_capacity(total);
        for (i, p) in parts.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                anyhow::bail!("취소됨");
            }
            progress(Progress::Stage(&format!("긴 회의 분할 정리 중 ({}/{})", i + 1, total), i as f32 / (total as f32 + 1.0)));
            let n = llm.chat_simple(&[Msg::system(SYSTEM), Msg::user(map_prompt(&meta, p, i + 1, total))], cancel).await?;
            notes_parts.push(format!("### 구간 {}/{}\n{}", i + 1, total, n));
        }
        // reduce: 노트가 여전히 길면 묶어서 다시 압축
        let mut round = 0;
        loop {
            let len: usize = notes_parts.iter().map(|s| s.chars().count() + 2).sum();
            if len <= body_budget || notes_parts.len() <= 1 || round >= 3 {
                break;
            }
            round += 1;
            progress(Progress::Stage("구간 노트 통합 중", 0.9));
            let grouped = split_lines(&notes_parts, map_budget);
            let mut next = vec![];
            for g in &grouped {
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("취소됨");
                }
                next.push(llm.chat_simple(&[Msg::system(SYSTEM), Msg::user(condense_prompt(g, body_budget / grouped.len().max(1)))], cancel).await?);
            }
            notes_parts = next;
        }
        let joined = truncate_chars(&notes_parts.join("\n\n"), body_budget);
        format!("\n## 회의 구간별 상세 노트 (긴 회의를 시간순으로 나누어 정리한 것)\n{joined}")
    };

    progress(Progress::Stage("회의록 작성 중", 0.95));
    let user = format!("## 회의 정보\n{meta}{refs}{notes_block}{body}\n{instr}");
    let mut on_delta = |d: &str| progress(Progress::Delta(d));
    llm.chat(&[Msg::system(SYSTEM), Msg::user(user)], &mut on_delta, cancel).await
}

fn map_prompt(meta: &str, part: &str, i: usize, total: usize) -> String {
    format!(
        "## 회의 정보\n{meta}\n아래는 긴 회의 대화록의 {i}/{total} 번째 구간입니다. 나중에 전체 회의록으로 통합할 수 있도록 이 구간의 **상세 노트**를 작성하세요.\n\n포함할 것:\n- 논의 주제별 핵심 내용 (누가 어떤 의견을 냈는지, 근거, 수치, 일정, 고유명사)\n- 결정된 사항\n- 액션 아이템 (담당자, 기한이 언급된 경우 포함)\n- 결론 나지 않은 쟁점\n- 중요한 발언은 [mm:ss] 시각을 함께 표기\n\n요약하되 정보를 버리지 말고, 불릿 위주로 간결하게 작성하세요.\n\n## 대화록 구간 {i}/{total}\n{part}"
    )
}

fn condense_prompt(notes: &str, target_chars: usize) -> String {
    format!(
        "아래는 회의 구간별 노트입니다. 결정 사항, 액션 아이템(담당자/기한), 수치, 일정, 미결 쟁점은 모두 유지하면서 중복을 제거해 약 {target_chars}자 이내의 통합 노트로 정리하세요. 시간 순서를 유지하세요.\n\n{notes}"
    )
}

/// 실시간 회의록: 기존 초안 + 새 대화 -> 갱신된 초안. 회의 길이와 무관하게 비용이 일정하다.
pub async fn update_live(
    llm: &LlmClient,
    meeting: &Meeting,
    current: &str,
    new_segments: &[Segment],
    notes: &str,
    cancel: &AtomicBool,
) -> Result<String> {
    let budget = llm.input_char_budget();
    let lines = format_transcript(new_segments);
    let new_text = truncate_chars(&lines.join("\n"), budget * 6 / 10);
    let cur = truncate_chars(current.trim(), budget * 3 / 10);
    let notes = truncate_chars(notes.trim(), budget / 12);
    let user = format!(
        "## 회의 정보\n{}\n회의가 진행 중입니다. 아래 '현재까지의 회의록 초안'에 '새로 추가된 대화'의 내용을 반영해 **갱신된 전체 초안**을 출력하세요.\n\n규칙:\n- 기존 초안의 내용은 유지하되, 새 대화로 바뀐 결론·추가된 논의·새 액션 아이템을 반영한다.\n- 구조: `## 진행 요약`(2~3문장), `## 논의 내용`(주제별 `###` + 불릿), `## 결정 사항`, `## 액션 아이템`(- [ ] 담당자: 할 일 (기한)), `## 미결 사항`.\n- 간결하게. 전체 길이는 초안이 길어져도 핵심 위주로 유지한다.\n\n## 현재까지의 회의록 초안\n{}\n{}\n## 새로 추가된 대화\n{}",
        meta_block(meeting),
        if cur.is_empty() { "(아직 없음)" } else { &cur },
        if notes.is_empty() { String::new() } else { format!("\n## 사용자 메모\n{notes}\n") },
        new_text
    );
    llm.chat_simple(&[Msg::system(SYSTEM), Msg::user(user)], cancel).await
}

/// LLM 으로 화자를 추정한다 (문맥 기반). 결과: (segment id, speaker)
pub async fn infer_speakers(
    llm: &LlmClient,
    segments: &[Segment],
    participants: &str,
    progress: &mut (dyn FnMut(f32) + Send),
    cancel: &AtomicBool,
) -> Result<Vec<(u32, String)>> {
    let budget = llm.input_char_budget().saturating_sub(1500).max(1000) / 2;
    let lines: Vec<String> = segments.iter().map(|s| format!("{}|{}", s.id, s.text.trim())).collect();
    let parts = split_lines(&lines, budget);
    let mut result: Vec<(u32, String)> = vec![];
    let mut carry = String::new();
    let total = parts.len().max(1);
    for (i, p) in parts.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("취소됨");
        }
        progress(i as f32 / total as f32);
        let user = format!(
            "아래는 회의 음성 인식 결과입니다. 각 줄은 `번호|발화` 형식입니다. 대화의 흐름(질문-응답, 호칭, 말투, 역할)을 근거로 각 발화의 화자를 추정하세요.\n\n- 참석자 정보: {}\n- 이름을 알 수 있으면 이름을, 모르면 \"화자 1\", \"화자 2\"처럼 일관된 라벨을 사용합니다.\n- 이전 구간에서 사용한 라벨과 일관성을 유지하세요.\n- 출력은 JSON object 하나만: {{\"번호\": \"화자\", ...}}. 모든 번호를 포함하고 다른 텍스트는 쓰지 마세요.\n{}\n## 발화\n{}",
            if participants.trim().is_empty() { "(없음)" } else { participants.trim() },
            if carry.is_empty() { String::new() } else { format!("\n## 이전 구간의 마지막 부분 (화자 라벨 참고)\n{carry}\n") },
            p
        );
        let out = llm.chat_simple(&[Msg::system("당신은 대화 분석가입니다. 요청한 JSON 만 출력합니다."), Msg::user(user)], cancel).await?;
        let map = parse_speaker_json(&out);
        if map.is_empty() {
            anyhow::bail!("화자 추정 결과를 해석할 수 없습니다 (모델이 JSON 을 반환하지 않음)");
        }
        // 다음 구간을 위한 carry: 이 구간의 마지막 8줄을 라벨과 함께
        let mut tail = vec![];
        for l in p.lines().rev().take(8) {
            if let Some((id, text)) = l.split_once('|') {
                if let Some((_, sp)) = id.parse::<u32>().ok().and_then(|n| map.iter().find(|(k, _)| *k == n)) {
                    tail.push(format!("{sp}: {text}"));
                }
            }
        }
        tail.reverse();
        carry = tail.join("\n");
        result.extend(map);
    }
    Ok(result)
}

pub fn parse_speaker_json(out: &str) -> Vec<(u32, String)> {
    let (Some(a), Some(b)) = (out.find('{'), out.rfind('}')) else { return vec![] };
    if b <= a {
        return vec![];
    }
    match serde_json::from_str::<serde_json::Value>(&out[a..=b]) {
        Ok(serde_json::Value::Object(m)) => m
            .into_iter()
            .filter_map(|(k, v)| {
                let id = k.trim().parse::<u32>().ok()?;
                let sp = v.as_str()?.trim().to_string();
                if sp.is_empty() { None } else { Some((id, sp)) }
            })
            .collect(),
        _ => vec![],
    }
}

/// 회의 내용에 대한 질의응답.
pub async fn ask(
    llm: &LlmClient,
    meeting: &Meeting,
    minutes: &str,
    segments: &[Segment],
    question: &str,
    on_delta: &mut (dyn FnMut(&str) + Send),
    cancel: &AtomicBool,
) -> Result<String> {
    let budget = llm.input_char_budget().saturating_sub(800).max(1000);
    let minutes = truncate_chars(minutes.trim(), budget * 3 / 10);
    let lines = format_transcript(segments);
    let tb = budget.saturating_sub(minutes.chars().count());
    let joined = lines.join("\n");
    let transcript = if joined.chars().count() <= tb {
        joined
    } else {
        // 너무 길면 질문 키워드가 포함된 줄 주변을 우선 사용
        let kws: Vec<String> = question.split_whitespace().filter(|w| w.chars().count() >= 2).map(|w| w.to_lowercase()).collect();
        let mut keep = vec![false; lines.len()];
        for (i, l) in lines.iter().enumerate() {
            let ll = l.to_lowercase();
            if kws.iter().any(|k| ll.contains(k)) {
                for j in i.saturating_sub(2)..(i + 3).min(lines.len()) {
                    keep[j] = true;
                }
            }
        }
        let picked: Vec<&str> = lines.iter().zip(keep.iter()).filter(|(_, k)| **k).map(|(l, _)| l.as_str()).collect();
        let base = if picked.is_empty() { joined } else { picked.join("\n") };
        truncate_chars(&base, tb)
    };
    let user = format!(
        "## 회의 정보\n{}\n## 회의록\n{}\n\n## 대화록 (발췌일 수 있음)\n{}\n\n## 질문\n{}\n\n위 회의 자료만을 근거로 한국어 마크다운으로 간결하게 답하세요. 근거가 되는 발언의 [시각]을 함께 제시하고, 자료에 없으면 없다고 답하세요.",
        meta_block(meeting),
        if minutes.is_empty() { "(없음)" } else { &minutes },
        if transcript.is_empty() { "(없음)" } else { &transcript },
        question.trim()
    );
    llm.chat(&[Msg::system("당신은 회의 내용을 정확히 찾아 답하는 어시스턴트입니다."), Msg::user(user)], on_delta, cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(id: u32, start: f64, sp: &str, text: &str) -> Segment {
        Segment { id, start, end: start + 1.0, text: text.into(), speaker: sp.into() }
    }

    #[test]
    fn formats_and_merges_same_speaker() {
        let l = format_transcript(&[seg(1, 0.0, "나", "안녕하세요"), seg(2, 2.0, "나", "시작할게요"), seg(3, 65.0, "상대방", "네"), seg(4, 3700.0, "", "끝")]);
        assert_eq!(l, vec!["[00:00] 나: 안녕하세요 시작할게요", "[01:05] 상대방: 네", "[1:01:40] 끝"]);
    }

    #[test]
    fn splits_within_budget() {
        let lines: Vec<String> = (0..10).map(|i| format!("line {i} {}", "가".repeat(20))).collect();
        let parts = split_lines(&lines, 60);
        assert_eq!(parts.len(), 5);
        assert!(parts.iter().all(|p| p.chars().count() <= 60));
        let parts = split_lines(&["가".repeat(150)], 60);
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn speaker_json() {
        let m = parse_speaker_json("결과:\n```json\n{\"1\": \"김팀장\", \"2\": \"화자 2\", \"x\": \"무시\"}\n```");
        assert_eq!(m.len(), 2);
        assert!(parse_speaker_json("모르겠습니다").is_empty());
    }

    #[test]
    fn templates_available() {
        assert!(builtin_templates().len() >= 5);
        let user = vec![Template { id: "u1".into(), name: "내 양식".into(), instructions: "# x".into(), builtin: false }];
        assert_eq!(find_template(&user, "u1").name, "내 양식");
        assert_eq!(find_template(&user, "없는것").id, "standard");
    }
}
