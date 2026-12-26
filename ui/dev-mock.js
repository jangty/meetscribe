// 브라우저에서 UI 만 띄워 볼 때 쓰는 가짜 백엔드. 실제 앱(Tauri)에서는 window.__TAURI__ 가 있으므로 아무 일도 하지 않는다.
(() => {
  if (window.__TAURI__) return;
  const listeners = {};
  const emit = (ev, payload) => (listeners[ev] || []).forEach((f) => f({ payload }));
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const now = Date.now();
  const iso = (d) => new Date(now - d * 86400000).toISOString();
  const SAMPLE = `# 플랫폼팀 주간 회의

- **일시**: 2026-12-24 10:00
- **참석자**: 김팀장, 이대리, 박과장

## 요약
Kubernetes 1.34 업그레이드 일정을 1월 둘째 주로 확정했다. GPU 노드 증설은 FinOps 검토 후 결정하기로 했고, LLM 게이트웨이 장애 재발 방지책으로 rate limit 과 circuit breaker 를 적용한다.

## 주요 논의 내용
### 클러스터 업그레이드
- 스테이징 검증은 완료. PodDisruptionBudget 누락 워크로드 3건 확인
- 운영 반영은 **1월 13일(화) 22시** 점검 창에서 진행

### GPU 노드 증설
- 현재 GPU 사용률 평균 71%, 피크 96%
- 증설 2대 vs. 스케줄링 개선 — 비용 비교 자료 필요

## 결정 사항
- 운영 클러스터 업그레이드: 1월 13일 22시
- LLM 게이트웨이에 rate limit 적용

## 액션 아이템
| 담당자 | 할 일 | 기한 |
|---|---|---|
| 이대리 | PDB 누락 워크로드 수정 | 1/8 |
| 박과장 | GPU 증설 비용 비교 자료 작성 | 1/10 |
| 김팀장 | 점검 공지 | 1/9 |

## 미결 사항 / 후속 논의
- GPU 증설 여부 (다음 회의)
`;
  const segs = (list) => list.map(([start, speaker, text], i) => ({ id: i + 1, start, end: start + 6, speaker, text }));
  const db = {
    cfg: {
      stt: { base_url: 'http://stt.internal:8000/v1', api_key: '', model: 'Systran/faster-whisper-large-v3', language: 'ko', prompt: '', chunk_seconds: 300, concurrency: 2, extra_params: '', timeout_sec: 600, insecure_tls: false },
      llm: { base_url: 'http://llm.internal:8000/v1', api_key: '', model: 'qwen3-32b-instruct', temperature: 0.2, context_tokens: 32768, max_output_tokens: 4096, extra_params: '', timeout_sec: 900, insecure_tls: false },
      recording: { input_device: '', output_device: '', capture_mic: true, capture_system: true, speaker_mode: 'source', my_name: '나', other_name: '상대방' },
      live: { transcribe: true, chunk_seconds: 12, minutes: true, minutes_interval_sec: 180, auto_minutes_on_stop: true },
      templates: [], default_template: 'standard', data_dir: '',
    },
    meetings: [
      { id: '20261224-100000', title: '플랫폼팀 주간 회의', created_at: iso(0.2), duration_sec: 2710, participants: '김팀장, 이대리, 박과장', source: 'record', recording: false, segment_count: 8, transcript_complete: true, processed_sec: 2710, has_audio: true, audio_bytes: 86720000, has_minutes: true, audio_path: '' },
      { id: '20261223-140000', title: '고객사 PoC 킥오프', created_at: iso(1.1), duration_sec: 3920, participants: '', source: 'import', recording: false, segment_count: 3, transcript_complete: false, processed_sec: 1200, has_audio: true, audio_bytes: 125440000, has_minutes: false, audio_path: '' },
      { id: '20261218-093000', title: '장애 회고 — LLM 게이트웨이', created_at: iso(8), duration_sec: 1840, participants: '', source: 'record', recording: false, segment_count: 0, transcript_complete: false, processed_sec: 0, has_audio: true, audio_bytes: 58880000, has_minutes: false, audio_path: '' },
      { id: '20261217-160000', title: '1:1 이대리', created_at: iso(9), duration_sec: 0, participants: '이대리', source: 'note', recording: false, segment_count: 0, transcript_complete: false, processed_sec: 0, has_audio: false, audio_bytes: 0, has_minutes: true, audio_path: '' },
    ],
    detail: {
      '20261224-100000': { minutes: SAMPLE, notes: 'GPU 증설은 FinOps 검토 먼저', history: ['minutes-20261224-110501.md'], transcript: { complete: true, processed_sec: 2710, segments: segs([
        [3, '나', '그럼 주간 회의 시작하겠습니다. 먼저 클러스터 업그레이드 건부터 보죠.'],
        [11, '상대방', '스테이징은 1.34로 올려서 일주일 돌렸고요, PDB가 빠진 워크로드가 세 건 나왔습니다.'],
        [24, '나', '그거 수정은 언제까지 가능할까요?'],
        [29, '상대방', '1월 8일까지는 다 정리할 수 있습니다.'],
        [37, '나', '좋습니다. 그러면 운영 반영은 13일 화요일 22시 점검 창으로 잡죠.'],
        [48, '상대방', 'GPU 노드는 지금 평균 사용률이 71퍼센트고 피크 때는 96퍼센트까지 갑니다.'],
        [60, '나', '두 대 증설하는 거랑 스케줄링 개선하는 거 비용 비교 자료가 있으면 좋겠네요.'],
        [70, '상대방', '네, 10일까지 정리해서 공유드리겠습니다.'],
      ]) } },
      '20261223-140000': { minutes: '', notes: '', history: [], transcript: { complete: false, processed_sec: 1200, segments: segs([[2, '', '안녕하세요, 오늘 PoC 범위부터 이야기해 보겠습니다.'], [12, '', '네, 저희는 우선 사내 문서 검색 쪽을 먼저 보고 싶습니다.'], [25, '', '데이터는 온프렘에만 둬야 한다는 조건이 있습니다.']]) } },
      '20261218-093000': { minutes: '', notes: '', history: [], transcript: { complete: false, processed_sec: 0, segments: [] } },
      '20261217-160000': { minutes: '# 1:1 이대리\n\n## 요약\n- 온콜 부담 조정 논의\n', notes: '', history: [], transcript: { complete: false, processed_sec: 0, segments: [] } },
    },
    recId: null,
  };
  const TEMPLATES = [['standard', '표준 회의록'], ['weekly', '주간/정기 회의'], ['one_on_one', '1:1 미팅'], ['customer', '고객/외부 미팅'], ['brainstorm', '브레인스토밍'], ['tech_review', '기술 리뷰/장애 회고']]
    .map(([id, name]) => ({ id, name, builtin: true, instructions: '# {회의 제목}\n\n## 요약\n\n## 결정 사항\n' }));
  const find = (id) => db.meetings.find((m) => m.id === id);
  const job = (id, kind, state, progress, message) => emit('job', { meeting_id: id, kind, state, progress, message: message || '' });
  let recTimer = null;

  const api = {
    app_info: () => ({ version: '0.1.0', data_dir: 'C:\\Users\\me\\Documents\\MeetScribe', recording_id: db.recId, running_jobs: [] }),
    get_config: () => JSON.parse(JSON.stringify(db.cfg)),
    save_config: ({ config }) => { db.cfg = config; },
    list_templates: () => [...TEMPLATES, ...db.cfg.templates],
    list_models: async () => { await sleep(300); return ['gemma-3-27b-it', 'qwen3-32b-instruct', 'exaone-4.0-32b']; },
    test_llm: async () => { await sleep(400); return 'OK'; },
    test_stt: async () => { await sleep(400); return '연결 성공 (응답 세그먼트 0개)'; },
    list_devices: () => ({ inputs: ['마이크 (USB Audio)', '마이크 배열 (Realtek)'], outputs: ['스피커 (Realtek)', '헤드셋 (Jabra)'], default_input: '마이크 (USB Audio)', default_output: '스피커 (Realtek)', loopback_supported: true }),
    list_meetings: () => JSON.parse(JSON.stringify(db.meetings)),
    search_meetings: ({ query }) => db.meetings.filter((m) => (m.title + (db.detail[m.id].minutes || '')).toLowerCase().includes(query.toLowerCase())).map((m) => ({ id: m.id, excerpt: '' })),
    get_meeting: ({ id }) => { const m = find(id); if (!m) throw '회의를 찾을 수 없습니다'; return JSON.parse(JSON.stringify({ meeting: m, ...db.detail[id] })); },
    update_meeting: ({ id, title, participants }) => { const m = find(id); if (title.trim()) m.title = title.trim(); m.participants = participants; return { ...m }; },
    save_minutes: ({ id, content }) => { db.detail[id].minutes = content; find(id).has_minutes = !!content.trim(); },
    save_notes: ({ id, content }) => { db.detail[id].notes = content; },
    read_history: () => SAMPLE.replace('1월 13일', '1월 20일'),
    update_segment: ({ id, segmentId, text, speaker }) => { const s = db.detail[id].transcript.segments.find((x) => x.id === segmentId); if (s) { s.text = text; s.speaker = speaker; } },
    rename_speaker: ({ id, from, to }) => { let n = 0; db.detail[id].transcript.segments.forEach((s) => { if (s.speaker === from) { s.speaker = to; n++; } }); return n; },
    delete_meeting: ({ id, what }) => { if (what === 'all') { db.meetings = db.meetings.filter((m) => m.id !== id); } else { const m = find(id); m.has_audio = false; } },
    import_audio: async ({ path }) => { await sleep(300); const id = 'imp-' + Date.now(); const m = { id, title: path.split(/[\\/]/).pop(), created_at: new Date().toISOString(), duration_sec: 600, participants: '', source: 'import', recording: false, segment_count: 0, transcript_complete: false, processed_sec: 0, has_audio: true, audio_bytes: 19200000, has_minutes: false, audio_path: '' }; db.meetings.unshift(m); db.detail[id] = { minutes: '', notes: '', history: [], transcript: { segments: [], complete: false, processed_sec: 0 } }; return m; },
    start_recording: async () => {
      const id = 'rec-' + Date.now();
      const m = { id, title: '새 회의', created_at: new Date().toISOString(), duration_sec: 0, participants: '', source: 'record', recording: true, segment_count: 0, transcript_complete: false, processed_sec: 0, has_audio: true, audio_bytes: 0, has_minutes: false, audio_path: '' };
      db.meetings.unshift(m); db.detail[id] = { minutes: '', notes: '', history: [], transcript: { segments: [], complete: false, processed_sec: 0 } };
      db.recId = id;
      let t = 0, n = 0;
      const lines = [['나', '안녕하세요, 회의 시작하겠습니다.'], ['상대방', '네, 오늘 안건은 배포 일정과 모니터링 개선입니다.'], ['나', '배포는 다음 주 화요일로 생각하고 있습니다.'], ['상대방', '알림 임계값은 제가 정리해서 공유드릴게요.']];
      recTimer = setInterval(() => {
        t += 0.15;
        emit('rec-level', { meeting_id: id, mic: Math.random() * 0.2, sys: Math.random() * 0.1, elapsed: t, paused: false });
        if (Math.floor(t / 1.2) > n && n < lines.length) {
          const s = { id: n + 1, start: t, end: t + 3, speaker: lines[n][0], text: lines[n][1] };
          db.detail[id].transcript.segments.push(s); n++;
          emit('transcript', { meeting_id: id, segments: [s], processed_sec: t, pending: 0 });
          if (n === 3) emit('live-minutes', { meeting_id: id, status: 'ok', content: '## 진행 요약\n배포 일정과 모니터링 개선을 논의 중이다.\n\n## 결정 사항\n- 배포: 다음 주 화요일 (잠정)\n\n## 액션 아이템\n- [ ] 상대방: 알림 임계값 정리' });
        }
      }, 150);
      return { meeting: { ...m }, info: { mic: true, system: true, mic_device: '마이크', system_device: '스피커', warnings: [] } };
    },
    pause_recording: () => {},
    refresh_live_minutes: () => {},
    stop_recording: async () => { clearInterval(recTimer); const m = find(db.recId); m.recording = false; m.duration_sec = 75; m.segment_count = db.detail[m.id].transcript.segments.length; db.recId = null; return { ...m }; },
    transcribe: async ({ id }) => {
      job(id, 'transcribe', 'running', 0, '받아쓰기 준비 중');
      const tr = db.detail[id].transcript;
      for (let i = 1; i <= 4; i++) {
        await sleep(350);
        const s = { id: tr.segments.length + 1, start: 100 * i, end: 100 * i + 5, speaker: i % 2 ? '나' : '상대방', text: `받아쓰기 예시 문장 ${i} 입니다.` };
        tr.segments.push(s);
        emit('transcript', { meeting_id: id, segments: [s], processed_sec: 100 * i });
        job(id, 'transcribe', 'running', i / 4, `받아쓰기 중 ${i * 25}%`);
      }
      tr.complete = true; const m = find(id); m.transcript_complete = true; m.segment_count = tr.segments.length;
      job(id, 'transcribe', 'done', 1);
    },
    generate_minutes: async ({ id }) => {
      job(id, 'minutes', 'running', 0.1, '회의록 작성 중');
      emit('minutes-delta', { meeting_id: id, reset: true, delta: '' });
      for (const part of SAMPLE.match(/[\s\S]{1,40}/g)) { await sleep(25); emit('minutes-delta', { meeting_id: id, delta: part }); }
      db.detail[id].minutes = SAMPLE; find(id).has_minutes = true;
      job(id, 'minutes', 'done', 1);
      return SAMPLE;
    },
    infer_speakers: async ({ id }) => { await sleep(300); db.detail[id].transcript.segments.forEach((s, i) => (s.speaker = i % 2 ? '화자 2' : '화자 1')); job(id, 'speakers', 'done', 1); return db.detail[id].transcript.segments.length; },
    ask_meeting: async ({ id }) => { const a = '운영 클러스터 업그레이드는 **1월 13일 22시**로 결정되었습니다. [00:37]'; for (const c of a.match(/.{1,8}/g)) { await sleep(30); emit('ask-delta', { meeting_id: id, delta: c }); } return a; },
    audio_url: () => '',
    cancel_job: () => {}, read_text_file: () => '# 지난 회의록\n- 내용', write_text_file: () => {}, export_audio: () => {}, open_folder: () => {}, exit_app: () => {},
  };
  window.__mock = { db, emit };
  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args) => { if (!api[cmd]) throw `mock: 알 수 없는 명령 ${cmd}`; return api[cmd](args || {}); },
      convertFileSrc: (p) => p,
    },
    event: { listen: async (ev, fn) => { (listeners[ev] || (listeners[ev] = [])).push(fn); return () => {}; } },
    dialog: { open: async () => 'C:\\회의\\지난주_회의.mp3', save: async () => 'C:\\out.md' },
  };
})();
