(() => {
'use strict';

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const listen = (ev, fn) => T.event.listen(ev, (e) => fn(e.payload || {}));

// ---------------------------------------------------------------- helpers
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const md = (text) => DOMPurify.sanitize(marked.parse(text || '', { gfm: true, breaks: true }));
const pad = (n) => String(n).padStart(2, '0');
const fmtTime = (sec) => {
  const s = Math.max(0, Math.floor(sec || 0));
  return s >= 3600 ? `${Math.floor(s / 3600)}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}` : `${pad(Math.floor(s / 60))}:${pad(s % 60)}`;
};
const fmtDur = (sec) => {
  const s = Math.round(sec || 0);
  if (s < 60) return `${s}초`;
  const m = Math.round(s / 60);
  return m < 60 ? `${m}분` : `${Math.floor(m / 60)}시간${m % 60 ? ' ' + (m % 60) + '분' : ''}`;
};
const fmtBytes = (b) => (b >= 1 << 30 ? (b / (1 << 30)).toFixed(1) + ' GB' : b >= 1 << 20 ? (b / (1 << 20)).toFixed(0) + ' MB' : Math.max(1, Math.round(b / 1024)) + ' KB');
const dayKey = (iso) => (iso || '').slice(0, 10);
const dayLabel = (iso) => {
  const d = new Date(iso);
  if (isNaN(d)) return dayKey(iso);
  const today = new Date(); today.setHours(0, 0, 0, 0);
  const that = new Date(d); that.setHours(0, 0, 0, 0);
  const diff = Math.round((today - that) / 86400000);
  if (diff === 0) return '오늘';
  if (diff === 1) return '어제';
  return `${d.getFullYear()}년 ${d.getMonth() + 1}월 ${d.getDate()}일 (${'일월화수목금토'[d.getDay()]})`;
};
const clock = (iso) => { const d = new Date(iso); return isNaN(d) ? '' : `${pad(d.getHours())}:${pad(d.getMinutes())}`; };
const fullDate = (iso) => { const d = new Date(iso); return isNaN(d) ? iso : `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${clock(iso)}`; };
const debounce = (fn, ms) => { let t; const f = (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); }; f.cancel = () => clearTimeout(t); return f; };
const safeName = (s) => (s || '회의록').replace(/[\\/:*?"<>|]/g, '_').trim() || '회의록';

function toast(msg, isErr = false, ms = 4500) {
  const el = document.createElement('div');
  el.className = 'toast' + (isErr ? ' err' : '');
  el.textContent = msg;
  $('#toasts').appendChild(el);
  setTimeout(() => el.remove(), isErr ? 9000 : ms);
}
const fail = (e) => toast(typeof e === 'string' ? e : (e && e.message) || String(e), true);

// ---------------------------------------------------------------- state
const S = {
  meetings: [], listMode: 'minutes', hits: null,
  cur: null, tab: 'minutes', editMode: 'split',
  recId: null, recInfo: null, recWarn: '',
  jobs: {},            // meetingId -> { kind: {state, progress, message} }
  cfg: null, templates: [],
  stream: '',          // 생성 중인 회의록 스트림
  live: { content: '', status: '', message: '' },
  qa: {},              // meetingId -> [{q, a, done}]
  dirty: false,
};
const curId = () => (S.cur ? S.cur.meeting.id : null);
const runningJob = (id, kind) => { const j = (S.jobs[id] || {})[kind]; return j && j.state === 'running' ? j : null; };
const anyRunning = (id) => Object.values(S.jobs[id] || {}).some((j) => j.state === 'running');
const sttReady = () => S.cfg && S.cfg.stt.base_url.trim() && S.cfg.stt.model.trim();
const llmReady = () => S.cfg && S.cfg.llm.base_url.trim() && S.cfg.llm.model.trim();

// ---------------------------------------------------------------- modal / menu
function modal(html, { wide = false, onClose } = {}) {
  const ov = document.createElement('div');
  ov.className = 'overlay';
  ov.innerHTML = `<div class="modal${wide ? ' wide' : ''}" role="dialog" aria-modal="true">${html}</div>`;
  const close = (v) => { ov.remove(); document.removeEventListener('keydown', onKey, true); onClose && onClose(v); };
  const onKey = (e) => { if (e.key === 'Escape') { e.stopPropagation(); close(null); } };
  document.addEventListener('keydown', onKey, true);
  ov.addEventListener('mousedown', (e) => { if (e.target === ov) close(null); });
  $('#modal-root').appendChild(ov);
  const first = $('[autofocus]', ov) || $('input,textarea,select,button', ov);
  first && first.focus();
  return { el: ov, close };
}
function confirmDialog({ title, message, ok = '확인', danger = false }) {
  return new Promise((resolve) => {
    const m = modal(`<div class="modal-head">${esc(title)}</div><div class="modal-body">${esc(message).replace(/\n/g, '<br>')}</div>
      <div class="modal-foot"><button class="btn" data-a="no">취소</button><button class="btn ${danger ? 'danger solid' : 'primary'}" data-a="yes" autofocus>${esc(ok)}</button></div>`, { onClose: (v) => resolve(!!v) });
    $('[data-a=no]', m.el).onclick = () => m.close(false);
    $('[data-a=yes]', m.el).onclick = () => m.close(true);
  });
}
function promptDialog({ title, label, value = '', check }) {
  return new Promise((resolve) => {
    const m = modal(`<div class="modal-head">${esc(title)}</div><div class="modal-body">
      <div class="field"><label>${esc(label)}</label><input type="text" id="pd-in" value="${esc(value)}" autofocus></div>
      ${check ? `<label class="checkline"><input type="checkbox" id="pd-ck" checked><span>${esc(check)}</span></label>` : ''}</div>
      <div class="modal-foot"><button class="btn" data-a="no">취소</button><button class="btn primary" data-a="yes">확인</button></div>`, { onClose: (v) => resolve(v || null) });
    const done = () => m.close({ value: $('#pd-in', m.el).value.trim(), checked: check ? $('#pd-ck', m.el).checked : false });
    $('[data-a=no]', m.el).onclick = () => m.close(null);
    $('[data-a=yes]', m.el).onclick = done;
    $('#pd-in', m.el).addEventListener('keydown', (e) => { if (e.key === 'Enter') done(); });
    $('#pd-in', m.el).select();
  });
}
function popMenu(anchor, items) {
  $$('.menu').forEach((m) => m.remove());
  const el = document.createElement('div');
  el.className = 'menu';
  el.innerHTML = items.map((it, i) => (it === '-' ? '<hr>' : `<button data-i="${i}" class="${it.danger ? 'danger' : ''}">${esc(it.label)}</button>`)).join('');
  document.body.appendChild(el);
  const r = anchor.getBoundingClientRect();
  el.style.top = Math.min(r.bottom + 4, innerHeight - el.offsetHeight - 8) + 'px';
  el.style.left = Math.max(8, Math.min(r.right - el.offsetWidth, innerWidth - el.offsetWidth - 8)) + 'px';
  const off = (e) => { if (!el.contains(e.target)) { el.remove(); document.removeEventListener('mousedown', off, true); } };
  setTimeout(() => document.addEventListener('mousedown', off, true));
  el.onclick = (e) => { const b = e.target.closest('button'); if (!b) return; el.remove(); document.removeEventListener('mousedown', off, true); items[+b.dataset.i].run(); };
}

// ---------------------------------------------------------------- list
async function refreshList() {
  S.meetings = await invoke('list_meetings');
  renderList();
}
const refreshListSoon = debounce(() => refreshList().catch(fail), 150);

function badgeFor(m) {
  if (m.recording) return '<span class="badge rec">녹음 중</span>';
  if (anyRunning(m.id)) return '<span class="badge run">처리 중</span>';
  if (S.listMode === 'audio') {
    if (m.transcript_complete) return '<span class="badge ok">받아쓰기 완료</span>';
    if (m.segment_count > 0) return '<span class="badge warn">받아쓰기 일부</span>';
    return '<span class="badge">미처리</span>';
  }
  if (m.has_minutes) return '';
  if (m.segment_count > 0) return '<span class="badge warn">회의록 없음</span>';
  return '<span class="badge">녹음만</span>';
}

function renderList() {
  const el = $('#list');
  let items = S.meetings;
  if (S.listMode === 'audio') items = items.filter((m) => m.has_audio);
  if (S.hits) items = items.filter((m) => S.hits.has(m.id));
  if (!items.length) {
    el.innerHTML = `<div class="empty-list">${S.hits ? '검색 결과가 없습니다' : S.listMode === 'audio' ? '녹음 파일이 없습니다' : '아직 회의가 없습니다.<br>새 녹음을 시작하거나 파일을 가져오세요.'}</div>`;
    return;
  }
  let html = '', last = '';
  for (const m of items) {
    const k = dayKey(m.created_at);
    if (k !== last) { html += `<div class="day">${esc(dayLabel(m.created_at))}</div>`; last = k; }
    const meta = S.listMode === 'audio'
      ? `${clock(m.created_at)} · ${fmtDur(m.duration_sec)} · ${fmtBytes(m.audio_bytes)}`
      : `${clock(m.created_at)}${m.duration_sec ? ' · ' + fmtDur(m.duration_sec) : ''}`;
    const ex = S.hits && S.hits.get(m.id) ? `<div class="x">${esc(S.hits.get(m.id))}</div>` : '';
    html += `<button class="item${m.id === curId() ? ' on' : ''}" data-id="${esc(m.id)}"><div class="t">${esc(m.title)}</div><div class="m"><span>${esc(meta)}</span>${badgeFor(m)}</div>${ex}</button>`;
  }
  el.innerHTML = html;
}

// ---------------------------------------------------------------- open / save
let saveTimer = null;
async function flushMinutes() {
  clearTimeout(saveTimer);
  if (!S.dirty || !S.cur) return;
  const ta = $('#md-editor');
  if (ta) S.cur.minutes = ta.value;
  S.dirty = false;
  try {
    await invoke('save_minutes', { id: curId(), content: S.cur.minutes, backup: false });
    setStatus('저장됨 ' + clock(new Date().toISOString()));
    refreshListSoon();
  } catch (e) { S.dirty = true; fail(e); }
}
function setStatus(t) { const s = $('#save-status'); if (s) s.textContent = t; }
function markDirty() {
  S.dirty = true;
  setStatus('수정됨…');
  clearTimeout(saveTimer);
  saveTimer = setTimeout(flushMinutes, 1500);
}
const saveNotes = debounce(async (id, value) => { try { await invoke('save_notes', { id, content: value }); } catch (e) { fail(e); } }, 600);

async function openMeeting(id, tab) {
  await flushMinutes();
  try {
    S.cur = await invoke('get_meeting', { id });
  } catch (e) { S.cur = null; fail(e); }
  S.stream = '';
  if (S.cur) {
    const c = S.cur;
    S.tab = tab || (c.minutes.trim() || runningJob(id, 'minutes') ? 'minutes' : c.transcript.segments.length || c.meeting.has_audio ? 'transcript' : 'minutes');
    if (S.tab === 'minutes' && !c.minutes.trim()) S.editMode = S.editMode || 'split';
  }
  renderList();
  renderMain();
}
async function reloadCur() {
  if (!S.cur) return;
  const id = curId();
  await flushMinutes();
  try { S.cur = await invoke('get_meeting', { id }); } catch { S.cur = null; }
  renderMain();
}

// ---------------------------------------------------------------- main render
function renderMain() {
  const main = $('#main');
  $('#btn-record').classList.toggle('recording', !!S.recId);
  $('#btn-record .label').textContent = S.recId ? '녹음 중 — 보기' : '새 녹음';
  if (!S.cur) return renderHome(main);
  if (S.recId && S.recId === curId()) return renderRecording(main);
  renderDetail(main);
}

function renderHome(main) {
  const c = S.cfg || { stt: {}, llm: {} };
  main.innerHTML = `<div class="empty">
    <h2>회의를 녹음하고, 회의록은 AI에게 맡기세요</h2>
    <p>마이크와 PC에서 나는 소리(상대방 음성)를 함께 녹음하고, 사내 OpenAI 호환 모델로 받아쓰기와 회의록 작성을 처리합니다.</p>
    <div class="actions"><button class="btn primary" id="home-rec"><span class="dot"></span>새 녹음 시작</button><button class="btn" id="home-imp">녹음 파일 가져오기</button></div>
    <div class="checks">
      <div class="check ${sttReady() ? 'ok' : ''}"><span class="s"></span><div class="d"><b>음성 인식(STT)</b><small>${sttReady() ? esc(c.stt.model + ' · ' + c.stt.base_url) : '서버 주소와 모델을 설정하세요'}</small></div><button class="btn small" data-set="stt">설정</button></div>
      <div class="check ${llmReady() ? 'ok' : ''}"><span class="s"></span><div class="d"><b>회의록 작성 모델(LLM)</b><small>${llmReady() ? esc(c.llm.model + ' · ' + c.llm.base_url) : '서버 주소를 입력하고 모델을 선택하세요'}</small></div><button class="btn small" data-set="llm">설정</button></div>
    </div></div>`;
  $('#home-rec').onclick = startRecording;
  $('#home-imp').onclick = importFiles;
  $$('[data-set]', main).forEach((b) => (b.onclick = () => openSettings(b.dataset.set)));
}

function jobBanner(id) {
  const jobs = S.jobs[id] || {};
  let html = '';
  for (const [kind, j] of Object.entries(jobs)) {
    if (kind === 'ask') continue;
    if (j.state === 'running') {
      html += `<div class="job" data-kind="${kind}"><span class="msg">${esc(j.message || '처리 중')}</span><div class="bar"><i style="width:${Math.round((j.progress || 0) * 100)}%"></i></div>${kind === 'finalize' ? '' : `<button class="btn small" data-cancel="${kind}">취소</button>`}</div>`;
    } else if (j.state === 'error') {
      html += `<div class="job err" data-kind="${kind}"><span class="msg" style="flex:1">${esc(j.message)}</span><button class="btn small" data-dismiss="${kind}">닫기</button></div>`;
    }
  }
  return html;
}
function updateJobBanner() {
  const box = $('#jobs');
  if (!box || !S.cur) return;
  box.innerHTML = jobBanner(curId());
}

function renderDetail(main) {
  const { meeting: m, transcript: t } = S.cur;
  main.innerHTML = `
    <div class="head">
      <div class="head-row">
        <input class="title-input" id="title" value="${esc(m.title)}" aria-label="회의 제목" spellcheck="false">
        <button class="btn primary" id="btn-gen">회의록 생성</button>
        <button class="btn" id="btn-more" aria-label="더 보기">⋯</button>
      </div>
      <div class="meta"><span>${esc(fullDate(m.created_at))}</span>${m.duration_sec ? `<span>${fmtDur(m.duration_sec)}</span>` : ''}
        <input id="participants" value="${esc(m.participants)}" placeholder="참석자 입력 (예: 김팀장, 이대리, 고객사 박과장)" aria-label="참석자" spellcheck="false"></div>
      ${m.has_audio ? `<div class="player"><audio id="audio" controls preload="metadata"></audio>
        <select id="rate" aria-label="재생 속도"><option value="1">1.0×</option><option value="1.25">1.25×</option><option value="1.5">1.5×</option><option value="2">2.0×</option></select></div>` : ''}
      <div id="jobs">${jobBanner(m.id)}</div>
    </div>
    <div class="tabs" role="tablist">
      <button data-tab="minutes">회의록</button>
      <button data-tab="transcript">받아쓰기<span class="count">${t.segments.length || ''}</span></button>
      <button data-tab="notes">메모</button>
      <button data-tab="qa">질문하기</button>
    </div>
    <div class="pane" id="pane"></div>`;
  $('#title').onchange = saveMeta;
  $('#participants').onchange = saveMeta;
  $('#btn-gen').onclick = () => openGenerate();
  $('#btn-more').onclick = (e) => moreMenu(e.currentTarget);
  $$('.tabs button', main).forEach((b) => (b.onclick = async () => { await flushMinutes(); S.tab = b.dataset.tab; renderTab(); }));
  const audio = $('#audio');
  if (audio) {
    $('#rate').onchange = (e) => (audio.playbackRate = +e.target.value);
    audio.ontimeupdate = () => highlightSegment(audio.currentTime, !audio.paused);
    invoke('audio_url', { id: m.id }).then((u) => { if (u && curId() === m.id && $('#audio') === audio) audio.src = u; }).catch(() => {});
    audio.onerror = () => { const p = $('.player'); if (p && !p.dataset.err) { p.dataset.err = 1; p.insertAdjacentHTML('beforeend', '<span class="hint">이 환경에서는 재생할 수 없습니다</span>'); } };
  }
  renderTab();
}

async function saveMeta() {
  if (!S.cur) return;
  try {
    S.cur.meeting = await invoke('update_meeting', { id: curId(), title: $('#title').value, participants: ($('#participants') || { value: S.cur.meeting.participants }).value });
    refreshListSoon();
  } catch (e) { fail(e); }
}

function renderTab() {
  $$('.tabs button').forEach((b) => b.classList.toggle('on', b.dataset.tab === S.tab));
  const pane = $('#pane');
  if (!pane) return;
  ({ minutes: tabMinutes, transcript: tabTranscript, notes: tabNotes, qa: tabQa }[S.tab] || tabMinutes)(pane);
}

// ---------------------------------------------------------------- minutes tab
function tabMinutes(pane) {
  const id = curId();
  const { meeting: m, transcript: t, history } = S.cur;
  if (runningJob(id, 'minutes')) {
    pane.innerHTML = `<div class="toolbar"><span class="status">AI가 회의록을 작성하고 있습니다…</span></div>
      <div class="pane-body"><div class="preview"><div class="md-body cursor" id="stream">${md(S.stream)}</div></div></div>`;
    return;
  }
  if (!S.cur.minutes.trim() && !S.forceEdit) {
    const canGen = t.segments.length > 0 || m.has_audio;
    pane.innerHTML = `<div class="empty"><h2>아직 회의록이 없습니다</h2>
      <p>${canGen ? (t.segments.length ? '받아쓰기 내용을 바탕으로 AI가 회의록을 작성합니다.' : '녹음 파일을 받아쓴 뒤 AI가 회의록을 작성합니다.') : '녹음이나 받아쓰기 없이 직접 작성할 수도 있습니다.'}</p>
      <div class="actions">${canGen ? '<button class="btn primary" id="e-gen">회의록 생성</button>' : ''}<button class="btn" id="e-write">직접 작성</button></div></div>`;
    if (canGen) $('#e-gen').onclick = () => openGenerate();
    $('#e-write').onclick = () => { S.forceEdit = true; S.editMode = 'split'; tabMinutes(pane); };
    return;
  }
  S.forceEdit = false;
  pane.innerHTML = `<div class="toolbar">
      <div class="seg" id="mode"><button data-m="edit">편집</button><button data-m="split">나란히</button><button data-m="view">미리보기</button></div>
      <span class="sp"></span><span class="status" id="save-status"></span>
      ${history.length ? '<button class="btn small" id="btn-hist">이전 버전</button>' : ''}
      <button class="btn small" id="btn-copy">복사</button>
      <button class="btn small" id="btn-export">내보내기</button>
      <button class="btn small primary" id="btn-save">저장</button>
    </div>
    <div class="editor-wrap" id="ew"></div>`;
  const draw = () => {
    $$('#mode button').forEach((b) => b.classList.toggle('on', b.dataset.m === S.editMode));
    const ew = $('#ew');
    const keep = $('#md-editor') ? $('#md-editor').value : S.cur.minutes;
    ew.className = 'editor-wrap' + (S.editMode === 'split' ? ' split' : '');
    ew.innerHTML = (S.editMode !== 'view' ? '<textarea class="md" id="md-editor" spellcheck="false" aria-label="회의록 마크다운 편집"></textarea>' : '')
      + (S.editMode !== 'edit' ? '<div class="preview"><div class="md-body" id="md-preview"></div></div>' : '');
    const ta = $('#md-editor'), pv = $('#md-preview');
    if (pv) pv.innerHTML = md(keep);
    if (ta) {
      ta.value = keep;
      const upd = debounce(() => { if (pv) pv.innerHTML = md(ta.value); }, 120);
      ta.oninput = () => { S.cur.minutes = ta.value; markDirty(); upd(); };
      ta.onkeydown = (e) => {
        if (e.key === 'Tab') { e.preventDefault(); ta.setRangeText('  ', ta.selectionStart, ta.selectionEnd, 'end'); ta.oninput(); }
      };
    }
  };
  $$('#mode button').forEach((b) => (b.onclick = () => { if ($('#md-editor')) S.cur.minutes = $('#md-editor').value; S.editMode = b.dataset.m; draw(); }));
  $('#btn-save').onclick = async () => { S.dirty = true; await flushMinutes(); };
  $('#btn-copy').onclick = async () => { try { await navigator.clipboard.writeText(S.cur.minutes); toast('회의록을 클립보드에 복사했습니다'); } catch (e) { fail('복사 실패: ' + e); } };
  $('#btn-export').onclick = exportMinutes;
  if ($('#btn-hist')) $('#btn-hist').onclick = (e) => historyMenu(e.currentTarget);
  draw();
}

async function exportMinutes() {
  await flushMinutes();
  const path = await T.dialog.save({ defaultPath: safeName(S.cur.meeting.title) + '.md', filters: [{ name: 'Markdown', extensions: ['md'] }] });
  if (!path) return;
  try { await invoke('write_text_file', { path, content: S.cur.minutes }); toast('내보냈습니다: ' + path); } catch (e) { fail(e); }
}
function transcriptText() {
  return S.cur.transcript.segments.map((s) => `[${fmtTime(s.start)}] ${s.speaker ? s.speaker + ': ' : ''}${s.text}`).join('\n');
}
async function exportTranscript() {
  const path = await T.dialog.save({ defaultPath: safeName(S.cur.meeting.title) + '_받아쓰기.txt', filters: [{ name: 'Text', extensions: ['txt'] }] });
  if (!path) return;
  try { await invoke('write_text_file', { path, content: transcriptText() }); toast('내보냈습니다: ' + path); } catch (e) { fail(e); }
}
async function exportAudio() {
  const path = await T.dialog.save({ defaultPath: safeName(S.cur.meeting.title) + '.wav', filters: [{ name: 'WAV', extensions: ['wav'] }] });
  if (!path) return;
  try { await invoke('export_audio', { id: curId(), path }); toast('내보냈습니다: ' + path); } catch (e) { fail(e); }
}

function historyMenu(anchor) {
  popMenu(anchor, S.cur.history.slice(0, 12).map((name) => {
    const mm = name.match(/(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})/);
    const label = mm ? `${mm[1]}-${mm[2]}-${mm[3]} ${mm[4]}:${mm[5]}:${mm[6]}` : name;
    return { label, run: () => showHistory(name, label) };
  }));
}
async function showHistory(name, label) {
  let text;
  try { text = await invoke('read_history', { id: curId(), name }); } catch (e) { return fail(e); }
  const m = modal(`<div class="modal-head">이전 버전 · ${esc(label)}</div><div class="modal-body"><div class="md-body">${md(text)}</div></div>
    <div class="modal-foot"><span class="hint">복원하면 현재 내용은 이전 버전 목록에 보관됩니다.</span><span class="sp"></span><button class="btn" data-a="no">닫기</button><button class="btn primary" data-a="yes">이 버전으로 복원</button></div>`, { wide: true });
  $('[data-a=no]', m.el).onclick = () => m.close();
  $('[data-a=yes]', m.el).onclick = async () => {
    m.close();
    await flushMinutes();
    try { await invoke('save_minutes', { id: curId(), content: text, backup: true }); await reloadCur(); toast('복원했습니다'); } catch (e) { fail(e); }
  };
}

function moreMenu(anchor) {
  const { meeting: m, transcript: t } = S.cur;
  const items = [];
  if (S.cur.minutes.trim()) items.push({ label: '회의록 내보내기 (.md)', run: exportMinutes });
  if (t.segments.length) items.push({ label: '받아쓰기 내보내기 (.txt)', run: exportTranscript });
  if (m.has_audio) items.push({ label: '녹음 파일 내보내기 (.wav)', run: exportAudio });
  items.push({ label: '저장 폴더 열기', run: () => invoke('open_folder', { id: m.id }).catch(fail) });
  items.push('-');
  if (m.has_audio) items.push({ label: `녹음 파일만 삭제 (${fmtBytes(m.audio_bytes)})`, danger: true, run: () => removeMeeting('audio') });
  items.push({ label: '회의 삭제', danger: true, run: () => removeMeeting('all') });
  popMenu(anchor, items);
}
async function removeMeeting(what) {
  const m = S.cur.meeting;
  const ok = await confirmDialog(what === 'audio'
    ? { title: '녹음 파일 삭제', message: `"${m.title}"의 녹음 파일을 삭제합니다.\n받아쓰기와 회의록은 유지되지만, 다시 듣거나 다시 받아쓸 수 없습니다.`, ok: '녹음 파일 삭제', danger: true }
    : { title: '회의 삭제', message: `"${m.title}"의 녹음 파일, 받아쓰기, 회의록, 메모를 모두 삭제합니다.\n되돌릴 수 없습니다.`, ok: '모두 삭제', danger: true });
  if (!ok) return;
  try {
    S.dirty = false;
    await invoke('delete_meeting', { id: m.id, what });
    if (what === 'all') { S.cur = null; delete S.jobs[m.id]; renderMain(); } else await reloadCur();
    await refreshList();
  } catch (e) { fail(e); }
}

// ---------------------------------------------------------------- transcript tab
const speakerColors = new Map();
const colorOf = (sp) => { if (!sp) return ''; if (!speakerColors.has(sp)) speakerColors.set(sp, 'c' + (speakerColors.size % 6)); return speakerColors.get(sp); };
const segHtml = (s, editable = true) => `<div class="seg-row" data-id="${s.id}" data-start="${s.start}" data-end="${s.end}">
  <button class="time" title="이 위치부터 재생">${fmtTime(s.start)}</button>
  <button class="who ${colorOf(s.speaker)}" title="화자 변경">${esc(s.speaker || '화자')}</button>
  <div class="txt" ${editable ? 'contenteditable="plaintext-only"' : ''} spellcheck="false">${esc(s.text)}</div></div>`;

function tabTranscript(pane) {
  const id = curId();
  const { meeting: m, transcript: t } = S.cur;
  const running = runningJob(id, 'transcribe') || runningJob(id, 'finalize');
  const partial = t.segments.length > 0 && !t.complete;
  let action = '';
  if (m.has_audio && !running) {
    action = !t.segments.length ? '<button class="btn small primary" data-tr="start">받아쓰기 시작</button>'
      : partial ? '<button class="btn small primary" data-tr="resume">이어서 받아쓰기</button><button class="btn small" data-tr="restart">처음부터 다시</button>'
      : '<button class="btn small" data-tr="restart">다시 받아쓰기</button>';
  }
  pane.innerHTML = `<div class="toolbar">${action}
      ${t.segments.length && !running ? '<button class="btn small" id="btn-spk">AI 화자 추정</button>' : ''}
      <span class="sp"></span>
      <span class="status">${partial && !running ? `${fmtTime(t.processed_sec)} / ${fmtTime(m.duration_sec)} 까지 처리됨` : ''}</span>
      ${t.segments.length ? '<button class="btn small" id="btn-tcopy">복사</button>' : ''}
    </div>
    <div class="pane-body" id="segs">${t.segments.length ? t.segments.map((s) => segHtml(s)).join('')
      : `<div class="empty"><h2>받아쓰기 내용이 없습니다</h2><p>${m.has_audio ? (running ? '받아쓰는 중입니다…' : sttReady() ? '녹음 파일을 받아쓰면 여기에 시간·화자별로 표시됩니다.' : '먼저 설정에서 음성 인식(STT) 서버를 지정하세요.') : '녹음 파일이 없는 회의입니다.'}</p></div>`}</div>`;
  $$('[data-tr]', pane).forEach((b) => (b.onclick = () => startTranscribe(b.dataset.tr === 'restart')));
  if ($('#btn-spk')) $('#btn-spk').onclick = inferSpeakers;
  if ($('#btn-tcopy')) $('#btn-tcopy').onclick = async () => { try { await navigator.clipboard.writeText(transcriptText()); toast('받아쓰기를 복사했습니다'); } catch (e) { fail('복사 실패: ' + e); } };
  bindSegEvents($('#segs'));
}

function bindSegEvents(box) {
  if (!box) return;
  box.onclick = (e) => {
    const row = e.target.closest('.seg-row');
    if (!row) return;
    if (e.target.classList.contains('time')) {
      const a = $('#audio');
      if (a) { a.currentTime = +row.dataset.start; a.play().catch(() => {}); }
    } else if (e.target.classList.contains('who')) changeSpeaker(+row.dataset.id);
  };
  box.addEventListener('focusout', (e) => {
    if (!e.target.classList || !e.target.classList.contains('txt')) return;
    const row = e.target.closest('.seg-row');
    const seg = S.cur && S.cur.transcript.segments.find((s) => s.id === +row.dataset.id);
    if (!seg) return;
    const text = e.target.innerText.replace(/\n+/g, ' ').trim();
    if (text === seg.text) return;
    invoke('update_segment', { id: curId(), segmentId: seg.id, text, speaker: seg.speaker }).then(() => {
      if (!text) { S.cur.transcript.segments = S.cur.transcript.segments.filter((s) => s.id !== seg.id); row.remove(); } else seg.text = text;
    }).catch(fail);
  });
  box.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.target.classList.contains('txt')) { e.preventDefault(); e.target.blur(); } });
}

async function changeSpeaker(segId) {
  const seg = S.cur.transcript.segments.find((s) => s.id === segId);
  if (!seg) return;
  const same = S.cur.transcript.segments.filter((s) => s.speaker === seg.speaker).length;
  const r = await promptDialog({ title: '화자 변경', label: '화자 이름', value: seg.speaker, check: seg.speaker && same > 1 ? `"${seg.speaker}"로 표시된 발화 ${same}개 모두 변경` : undefined });
  if (!r || r.value === seg.speaker) return;
  try {
    if (r.checked) {
      await invoke('rename_speaker', { id: curId(), from: seg.speaker, to: r.value });
      const from = seg.speaker;
      S.cur.transcript.segments.forEach((s) => { if (s.speaker === from) s.speaker = r.value; });
    } else {
      await invoke('update_segment', { id: curId(), segmentId: seg.id, text: seg.text, speaker: r.value });
      seg.speaker = r.value;
    }
    renderTab();
  } catch (e) { fail(e); }
}

let lastNow = null;
function highlightSegment(time, follow) {
  const box = $('#segs');
  if (!box || !S.cur) return;
  const segs = S.cur.transcript.segments;
  let lo = 0, hi = segs.length - 1, idx = -1;
  while (lo <= hi) { const mid = (lo + hi) >> 1; if (segs[mid].start <= time) { idx = mid; lo = mid + 1; } else hi = mid - 1; }
  const id = idx >= 0 && time <= segs[idx].end + 1.5 ? segs[idx].id : null;
  if (id === lastNow) return;
  lastNow = id;
  $$('.seg-row.now', box).forEach((r) => r.classList.remove('now'));
  if (id == null) return;
  const row = $(`.seg-row[data-id="${id}"]`, box);
  if (row) { row.classList.add('now'); if (follow) row.scrollIntoView({ block: 'nearest', behavior: 'smooth' }); }
}

async function startTranscribe(restart) {
  if (!sttReady()) { toast('먼저 음성 인식(STT) 서버를 설정하세요', true); return openSettings('stt'); }
  const id = curId();
  if (restart && S.cur.transcript.segments.length) {
    const ok = await confirmDialog({ title: '다시 받아쓰기', message: '기존 받아쓰기 내용(직접 수정한 내용 포함)을 지우고 처음부터 다시 받아씁니다.', ok: '다시 받아쓰기', danger: true });
    if (!ok) return;
  }
  runTranscribe(id, restart, false);
}
/** 받아쓰기를 실행한다. thenMinutes 가 주어지면 완료 후 회의록까지 생성한다. */
async function runTranscribe(id, restart, thenMinutes) {
  try {
    await invoke('transcribe', { id, restart });
  } catch (e) { return; /* job 이벤트에서 표시 */ }
  if (thenMinutes) runMinutes(id, thenMinutes === true ? {} : thenMinutes);
}
async function runMinutes(id, options) {
  try { await invoke('generate_minutes', { id, options }); } catch (e) { /* job 이벤트에서 표시 */ }
}
async function inferSpeakers() {
  if (!llmReady()) { toast('먼저 회의록 작성 모델(LLM)을 설정하세요', true); return openSettings('llm'); }
  const ok = await confirmDialog({ title: 'AI 화자 추정', message: 'LLM이 대화 흐름(호칭, 질문-응답, 말투)을 근거로 화자를 추정해 표시를 바꿉니다.\n음성 특징을 분석하는 것이 아니므로 틀릴 수 있습니다. 참석자를 입력해 두면 정확도가 올라갑니다.', ok: '추정 실행' });
  if (!ok) return;
  try { const n = await invoke('infer_speakers', { id: curId() }); toast(`발화 ${n}개의 화자를 갱신했습니다`); } catch (e) { /* job 이벤트 */ }
}

// ---------------------------------------------------------------- notes / QA
function tabNotes(pane) {
  const id = curId();
  pane.innerHTML = `<div class="toolbar"><span class="hint">회의 중 적은 메모는 회의록을 생성할 때 우선 반영됩니다. 자동 저장됩니다.</span></div>
    <div class="editor-wrap"><textarea class="md" id="notes" placeholder="핵심 결정, 꼭 들어가야 할 내용, 이름·용어 등을 자유롭게 적어 두세요." aria-label="메모"></textarea></div>`;
  const ta = $('#notes');
  ta.value = S.cur.notes;
  ta.oninput = () => { S.cur.notes = ta.value; saveNotes(id, ta.value); };
}

function tabQa(pane) {
  const id = curId();
  const list = S.qa[id] || (S.qa[id] = []);
  const sugg = ['결정된 사항만 정리해줘', '내가 해야 할 일은?', '결론이 나지 않은 쟁점은?', '일정과 기한이 언급된 부분을 찾아줘'];
  pane.innerHTML = `<div class="pane-body"><div class="qa">
    <form class="qa-form" id="qa-form"><input id="qa-in" placeholder="이 회의에 대해 물어보세요" autocomplete="off"><button class="btn primary" id="qa-go">질문</button></form>
    ${list.length ? '' : `<div class="chips">${sugg.map((s) => `<button class="chip" type="button">${esc(s)}</button>`).join('')}</div>`}
    <div id="qa-list">${list.map((x, i) => `<div class="qa-item"><div class="qa-q">${esc(x.q)}</div><div class="qa-a md-body${x.done ? '' : ' cursor'}" data-i="${i}">${md(x.a)}</div></div>`).reverse().join('')}</div>
  </div></div>`;
  const ask = async (q) => {
    q = q.trim();
    if (!q) return;
    if (!llmReady()) { toast('먼저 회의록 작성 모델(LLM)을 설정하세요', true); return openSettings('llm'); }
    if (list.some((x) => !x.done)) return;
    const item = { q, a: '', done: false };
    list.push(item);
    tabQa(pane);
    try { item.a = await invoke('ask_meeting', { id, question: q }); } catch (e) { item.a = (item.a ? item.a + '\n\n' : '') + '> 오류: ' + (typeof e === 'string' ? e : e.message || e); }
    item.done = true;
    if (curId() === id && S.tab === 'qa') tabQa($('#pane'));
  };
  $('#qa-form').onsubmit = (e) => { e.preventDefault(); ask($('#qa-in').value); };
  $$('.chip', pane).forEach((c) => (c.onclick = () => ask(c.textContent)));
  if (!list.some((x) => !x.done)) $('#qa-in').focus();
}

// ---------------------------------------------------------------- recording
async function startRecording() {
  if (S.recId) return openMeeting(S.recId);
  await flushMinutes();
  try {
    const r = await invoke('start_recording', { title: '' });
    S.recId = r.meeting.id;
    S.recInfo = r.info;
    S.recWarn = (r.info.warnings || []).join(' / ');
    S.live = { content: '', status: '', message: '' };
    await refreshList();
    await openMeeting(S.recId);
    $('#title') && $('#title').select();
  } catch (e) { fail(e); }
}
async function stopRecording() {
  const id = S.recId;
  if (!id) return;
  const btn = $('#rec-stop');
  if (btn) btn.disabled = true;
  try { await invoke('stop_recording'); } catch (e) { fail(e); }
  S.recId = null; S.recInfo = null;
  await refreshList();
  await openMeeting(id, S.live.content ? 'minutes' : 'transcript');
}

function renderRecording(main) {
  const { meeting: m, transcript: t } = S.cur;
  const info = S.recInfo || { mic: true, system: true };
  const liveOn = S.cfg.live.transcribe && sttReady();
  const minutesOn = liveOn && S.cfg.live.minutes && llmReady();
  main.innerHTML = `
    <div class="head">
      <div class="head-row"><input class="title-input" id="title" value="${esc(m.title)}" aria-label="회의 제목" spellcheck="false"></div>
      <div class="meta"><span>${esc(fullDate(m.created_at))}</span><input id="participants" value="${esc(m.participants)}" placeholder="참석자 입력 (선택)" aria-label="참석자" spellcheck="false"></div>
      <div class="recbar">
        <div class="state" id="rec-state"><span class="dot"></span><span>녹음 중</span></div>
        <div class="timer" id="rec-timer">00:00</div>
        <div class="meters">
          <div class="meter${info.mic ? '' : ' off'}"><span>마이크</span><div class="track"><i id="lv-mic"></i></div></div>
          <div class="meter${info.system ? '' : ' off'}"><span>PC 소리</span><div class="track"><i id="lv-sys"></i></div></div>
        </div>
        <button class="btn" id="rec-pause">일시정지</button>
        <button class="btn danger solid" id="rec-stop">녹음 종료</button>
      </div>
      ${S.recWarn ? `<div class="job warn"><span class="msg" style="flex:1">${esc(S.recWarn)}</span></div>` : ''}
    </div>
    <div class="live">
      <div class="card"><div class="card-head">실시간 받아쓰기<span class="sp"></span><span class="status" id="live-stt-status"></span></div>
        <div class="card-body" id="segs">${t.segments.map((s) => segHtml(s, false)).join('') || `<div class="hint" style="padding:8px" id="live-empty">${liveOn ? '말소리가 감지되면 잠시 후 여기에 표시됩니다.' : '실시간 받아쓰기가 꺼져 있거나 STT 서버가 설정되지 않았습니다. 녹음은 정상적으로 저장되며, 종료 후 받아쓸 수 있습니다.'}</div>`}</div></div>
      <div class="right-col">
        <div class="card"><div class="card-head">실시간 회의록<span class="sp"></span><span class="status" id="live-min-status"></span>${minutesOn ? '<button class="btn small" id="live-refresh">지금 갱신</button>' : ''}</div>
          <div class="card-body"><div class="md-body" id="live-minutes">${S.live.content ? md(S.live.content) : `<div class="hint" style="padding:4px">${minutesOn ? `대화가 쌓이면 약 ${Math.round(S.cfg.live.minutes_interval_sec / 60) || 1}분마다 자동으로 갱신됩니다.` : '실시간 회의록이 꺼져 있습니다. 종료 후 회의록을 생성할 수 있습니다.'}</div>`}</div></div></div>
        <div class="card"><div class="card-head">메모<span class="sp"></span><button class="btn small" id="note-mark" title="현재 녹음 시각을 메모에 넣습니다 (중요한 순간 표시)">시각 표시 넣기</button></div><div class="card-body"><textarea id="notes" placeholder="회의 중 메모 — 회의록 생성 시 우선 반영됩니다." aria-label="메모"></textarea></div></div>
      </div>
    </div>`;
  $('#title').onchange = saveMeta;
  $('#participants').onchange = saveMeta;
  $('#rec-stop').onclick = stopRecording;
  let paused = false;
  $('#rec-pause').onclick = async () => {
    try { await invoke('pause_recording', { paused: !paused }); paused = !paused; $('#rec-pause').textContent = paused ? '녹음 재개' : '일시정지'; } catch (e) { fail(e); }
  };
  if ($('#live-refresh')) $('#live-refresh').onclick = () => invoke('refresh_live_minutes').catch(fail);
  const ta = $('#notes');
  ta.value = S.cur.notes;
  ta.oninput = () => { S.cur.notes = ta.value; saveNotes(m.id, ta.value); };
  $('#note-mark').onclick = () => {
    const mark = `${ta.value && !ta.value.endsWith('\n') ? '\n' : ''}[${$('#rec-timer').textContent}] `;
    ta.value += mark;
    ta.focus();
    ta.setSelectionRange(ta.value.length, ta.value.length);
    ta.oninput();
  };
}

function appendSegments(segs) {
  const box = $('#segs');
  if (!box) return;
  const empty = $('.empty, #live-empty', box);
  if (empty) empty.remove();
  const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  const live = S.recId && S.recId === curId();
  box.insertAdjacentHTML('beforeend', segs.map((s) => segHtml(s, !live)).join(''));
  if (live && nearBottom) box.scrollTop = box.scrollHeight;
  const cnt = $('.tabs .count');
  if (cnt) cnt.textContent = S.cur.transcript.segments.length;
}

// ---------------------------------------------------------------- import
const AUDIO_EXT = ['mp3', 'm4a', 'mp4', 'wav', 'flac', 'ogg', 'oga', 'aac', 'mkv', 'mka', 'webm', 'mov', 'm4b', '3gp'];
async function importFiles() {
  const sel = await T.dialog.open({ multiple: true, filters: [{ name: '오디오/비디오', extensions: AUDIO_EXT }] });
  if (!sel) return;
  importPaths(Array.isArray(sel) ? sel : [sel]);
}
async function importPaths(paths) {
  let lastId = null;
  for (const path of paths) {
    try {
      toast('가져오는 중: ' + path.split(/[\\/]/).pop());
      const m = await invoke('import_audio', { path });
      lastId = m.id;
      await refreshList();
      if (sttReady()) runTranscribe(m.id, false, llmReady() && S.cfg.live.auto_minutes_on_stop);
    } catch (e) { fail(e); }
  }
  if (lastId) openMeeting(lastId, 'transcript');
}

// ---------------------------------------------------------------- generate dialog
async function openGenerate() {
  if (!S.cur) return;
  if (!llmReady()) { toast('먼저 회의록 작성 모델(LLM)을 설정하세요', true); return openSettings('llm'); }
  await flushMinutes();
  const id = curId();
  const { meeting: m, transcript: t } = S.cur;
  const needStt = m.has_audio && !t.complete && !(t.segments.length && !m.has_audio);
  if (!t.segments.length && !m.has_audio && !S.cur.notes.trim()) return toast('받아쓰기나 메모가 있어야 회의록을 생성할 수 있습니다', true);
  if (needStt && !sttReady()) { toast('먼저 음성 인식(STT) 서버를 설정하세요', true); return openSettings('stt'); }
  const refs = S.meetings.filter((x) => x.has_minutes && x.id !== id);
  const ext = [];
  const dlg = modal(`<div class="modal-head">회의록 생성</div><div class="modal-body">
      <div class="row"><div class="field"><label for="g-tpl">양식</label><select id="g-tpl">${S.templates.map((x) => `<option value="${esc(x.id)}"${x.id === S.cfg.default_template ? ' selected' : ''}>${esc(x.name)}</option>`).join('')}</select></div>
      <div class="field"><label for="g-part">참석자</label><input type="text" id="g-part" value="${esc(m.participants)}" placeholder="김팀장, 이대리 …"></div></div>
      <div class="field"><div class="lab">지난 회의록 참고 <span class="hint">— 용어·맥락을 맞추고 이전 액션 아이템의 진행 상황을 연결합니다</span></div>
        ${refs.length ? `<div class="reflist">${refs.slice(0, 50).map((x) => `<label><input type="checkbox" value="${esc(x.id)}"><span class="n">${esc(x.title)}</span><span class="d">${esc(dayKey(x.created_at))}</span></label>`).join('')}</div>` : '<div class="hint">저장된 회의록이 아직 없습니다. 아래에서 파일을 추가할 수 있습니다.</div>'}
        <div id="g-ext"></div>
        <button class="btn small" id="g-add" type="button" style="margin-top:8px">파일에서 추가 (.md, .txt)</button></div>
      <div class="field"><label for="g-extra">추가 요청 <span class="hint">(선택)</span></label><textarea id="g-extra" placeholder="예: 인프라 비용 관련 논의를 자세히, 액션 아이템은 담당자별로 묶어서"></textarea></div>
      ${needStt ? `<div class="hint">받아쓰기가 ${t.segments.length ? '완료되지 않아 이어서' : '아직 없어 먼저'} 진행한 뒤 회의록을 작성합니다.</div>` : ''}
      ${S.cur.minutes.trim() ? '<div class="hint">현재 회의록은 ‘이전 버전’에 보관된 뒤 새로 작성됩니다.</div>' : ''}
    </div><div class="modal-foot"><button class="btn" data-a="no">취소</button><button class="btn primary" data-a="yes">생성</button></div>`);
  const drawExt = () => {
    $('#g-ext', dlg.el).innerHTML = ext.map((r, i) => `<div class="ext-ref"><span class="badge ok">파일</span><span style="flex:1">${esc(r.name)}</span><button class="btn small ghost" data-rm="${i}" type="button">제거</button></div>`).join('');
    $$('[data-rm]', dlg.el).forEach((b) => (b.onclick = () => { ext.splice(+b.dataset.rm, 1); drawExt(); }));
  };
  $('#g-add', dlg.el).onclick = async () => {
    const sel = await T.dialog.open({ multiple: true, filters: [{ name: '회의록', extensions: ['md', 'markdown', 'txt'] }] });
    for (const p of sel ? (Array.isArray(sel) ? sel : [sel]) : []) {
      try { ext.push({ name: p.split(/[\\/]/).pop(), text: await invoke('read_text_file', { path: p }) }); } catch (e) { fail(e); }
    }
    drawExt();
  };
  $('[data-a=no]', dlg.el).onclick = () => dlg.close();
  $('[data-a=yes]', dlg.el).onclick = async () => {
    const options = {
      template_id: $('#g-tpl', dlg.el).value,
      extra_instructions: $('#g-extra', dlg.el).value,
      reference_ids: $$('.reflist input:checked', dlg.el).map((c) => c.value),
      references: ext,
    };
    const part = $('#g-part', dlg.el).value;
    dlg.close();
    if (part !== m.participants) {
      try { S.cur.meeting = await invoke('update_meeting', { id, title: m.title, participants: part }); const p = $('#participants'); if (p) p.value = part; } catch (e) { fail(e); }
    }
    S.tab = 'minutes';
    if (needStt) runTranscribe(id, false, options); else runMinutes(id, options);
  };
}

// ---------------------------------------------------------------- settings
const getPath = (o, p) => p.split('.').reduce((a, k) => (a == null ? a : a[k]), o);
const setPath = (o, p, v) => { const ks = p.split('.'); const last = ks.pop(); ks.reduce((a, k) => a[k], o)[last] = v; };

async function openSettings(section = 'llm') {
  const cfg = JSON.parse(JSON.stringify(S.cfg));
  let devices = { inputs: [], outputs: [], loopback_supported: true };
  let info = { data_dir: '', version: '' };
  try { [devices, info] = await Promise.all([invoke('list_devices'), invoke('app_info')]); } catch {}
  const f = (path, label, o = {}) => {
    const v = getPath(cfg, path);
    const id = 'f-' + path.replace(/\./g, '-');
    const attr = `id="${id}" data-path="${path}"`;
    let input;
    if (o.type === 'check') return `<label class="checkline"><input type="checkbox" ${attr}${v ? ' checked' : ''}><span>${esc(label)}${o.help ? `<small>${esc(o.help)}</small>` : ''}</span></label>`;
    if (o.type === 'select') input = `<select ${attr}>${o.options.map(([val, lab]) => `<option value="${esc(val)}"${String(v) === String(val) ? ' selected' : ''}>${esc(lab)}</option>`).join('')}</select>`;
    else if (o.type === 'area') input = `<textarea ${attr} class="${o.code ? 'code' : ''}" placeholder="${esc(o.ph || '')}" spellcheck="false">${esc(v)}</textarea>`;
    else input = `<input type="${o.type || 'text'}" ${attr} value="${esc(v)}" placeholder="${esc(o.ph || '')}" ${o.min != null ? `min="${o.min}"` : ''} ${o.max != null ? `max="${o.max}"` : ''} ${o.step ? `step="${o.step}"` : ''} ${o.list ? `list="${o.list}"` : ''} spellcheck="false" autocomplete="off">`;
    return `<div class="field"><label for="${id}">${esc(label)}</label>${o.wrap ? o.wrap(input) : input}${o.help ? `<small>${esc(o.help)}</small>` : ''}</div>`;
  };
  const devOpts = (list) => [['', '시스템 기본 장치'], ...list.map((d) => [d, d])];
  const sections = {
    llm: () => `
      ${f('llm.base_url', '서버 주소 (OpenAI 호환 Base URL)', { ph: 'http://llm.internal:8000/v1', help: 'vLLM, Ollama(/v1), llama.cpp, LM Studio, LiteLLM 등 /chat/completions 를 제공하는 서버' })}
      ${f('llm.api_key', 'API 키', { type: 'password', ph: '필요 없으면 비워 두세요' })}
      ${f('llm.model', '모델', { list: 'dl-llm', ph: '모델 불러오기를 누르거나 직접 입력', wrap: (i) => `<div class="inline">${i}<button class="btn" type="button" id="llm-models">모델 불러오기</button><button class="btn" type="button" id="llm-test">연결 테스트</button></div><datalist id="dl-llm"></datalist><div class="test-result" id="llm-result"></div>` })}
      <div class="row3">${f('llm.context_tokens', '컨텍스트 길이 (토큰)', { type: 'number', min: 2048, step: 1024 })}${f('llm.max_output_tokens', '최대 출력 토큰', { type: 'number', min: 256, step: 256 })}${f('llm.temperature', 'Temperature', { type: 'number', min: 0, max: 2, step: 0.1 })}</div>
      <div class="hint" style="margin:-6px 0 12px">회의 대화록이 컨텍스트 길이를 넘으면 구간별로 나눠 정리한 뒤 하나의 회의록으로 통합합니다. 서버에 설정된 실제 컨텍스트 길이에 맞추세요.</div>
      <details class="adv"><summary>고급</summary>
        ${f('llm.extra_params', '추가 요청 파라미터 (JSON)', { type: 'area', code: true, ph: '{"chat_template_kwargs": {"enable_thinking": false}}', help: '요청 body 에 그대로 병합됩니다. 추론(thinking) 끄기, top_p 등' })}
        <div class="row">${f('llm.timeout_sec', '요청 제한 시간 (초)', { type: 'number', min: 30 })}<div></div></div>
        ${f('llm.insecure_tls', 'TLS 인증서 검증 생략', { type: 'check', help: '사설 인증서를 쓰는 내부 서버용. 신뢰할 수 있는 네트워크에서만 사용하세요.' })}
      </details>`,
    stt: () => `
      ${f('stt.base_url', '서버 주소 (OpenAI 호환 Base URL)', { ph: 'http://stt.internal:8000/v1', help: 'speaches(faster-whisper-server), whisper.cpp server, vLLM, LocalAI 등 /audio/transcriptions 를 제공하는 서버' })}
      ${f('stt.api_key', 'API 키', { type: 'password', ph: '필요 없으면 비워 두세요' })}
      ${f('stt.model', '모델', { list: 'dl-stt', ph: '예: Systran/faster-whisper-large-v3', wrap: (i) => `<div class="inline">${i}<button class="btn" type="button" id="stt-models">모델 불러오기</button><button class="btn" type="button" id="stt-test">연결 테스트</button></div><datalist id="dl-stt"></datalist><div class="test-result" id="stt-result"></div>` })}
      <div class="row3">${f('stt.language', '언어', { ph: 'ko (비우면 자동 감지)' })}${f('stt.chunk_seconds', '파일 분할 길이 (초)', { type: 'number', min: 10, max: 1500, step: 10 })}${f('stt.concurrency', '동시 요청 수', { type: 'number', min: 1, max: 8 })}</div>
      ${f('stt.prompt', '용어집 (인식 힌트)', { type: 'area', ph: '예: Kubernetes, ArgoCD, 온프렘, FinOps, 홍길동 팀장', help: '자주 틀리는 고유명사·기술 용어를 적어 두면 인식률이 올라갑니다 (Whisper prompt).' })}
      <details class="adv"><summary>고급</summary>
        ${f('stt.extra_params', '추가 요청 필드 (JSON)', { type: 'area', code: true, ph: '{"diarize": true}', help: 'multipart form 필드로 추가됩니다. 화자 분리를 지원하는 서버라면 여기에 옵션을 넣고 화자 구분 방식을 "STT 서버 결과 사용"으로 바꾸세요.' })}
        <div class="row">${f('stt.timeout_sec', '요청 제한 시간 (초)', { type: 'number', min: 30 })}<div></div></div>
        ${f('stt.insecure_tls', 'TLS 인증서 검증 생략', { type: 'check', help: '사설 인증서를 쓰는 내부 서버용' })}
      </details>`,
    rec: () => `
      ${f('recording.capture_mic', '마이크 녹음 (내 목소리)', { type: 'check' })}
      ${f('recording.input_device', '마이크 장치', { type: 'select', options: devOpts(devices.inputs) })}
      ${f('recording.capture_system', 'PC 소리 녹음 (화상회의 상대방 목소리)', { type: 'check', help: devices.loopback_supported ? 'Windows WASAPI loopback 으로 스피커/헤드셋으로 나가는 소리를 함께 녹음합니다.' : '이 OS 에서는 지원되지 않습니다 (Windows 전용).' })}
      ${f('recording.output_device', '출력 장치', { type: 'select', options: devOpts(devices.outputs) })}
      ${f('recording.speaker_mode', '화자 구분 방식', { type: 'select', options: [['source', '마이크 / PC 소리로 구분 (나 · 상대방)'], ['stt', 'STT 서버 결과 사용 (화자 분리 지원 서버)'], ['none', '구분하지 않음']], help: '받아쓰기 후 ‘AI 화자 추정’으로 문맥 기반 추정을 추가로 실행할 수 있고, 화자 이름은 클릭해서 바꿀 수 있습니다.' })}
      <div class="row">${f('recording.my_name', '마이크 화자 이름')}${f('recording.other_name', 'PC 소리 화자 이름')}</div>
      <div class="lab" style="font-weight:600;margin:6px 0 8px">실시간</div>
      ${f('live.transcribe', '녹음 중 실시간 받아쓰기', { type: 'check' })}
      ${f('live.minutes', '녹음 중 실시간 회의록 갱신', { type: 'check' })}
      <div class="row">${f('live.chunk_seconds', '받아쓰기 단위 (초)', { type: 'number', min: 3, max: 60, help: '짧을수록 빨리 표시되지만 문맥이 끊겨 정확도가 떨어질 수 있습니다.' })}${f('live.minutes_interval_sec', '회의록 갱신 주기 (초)', { type: 'number', min: 30, step: 30 })}</div>
      ${f('live.auto_minutes_on_stop', '녹음 종료 · 파일 받아쓰기 완료 시 회의록 자동 생성', { type: 'check' })}`,
    tpl: () => `
      ${f('default_template', '기본 양식', { type: 'select', options: [...S.templates.filter((t) => t.builtin), ...cfg.templates].map((t) => [t.id, t.name]) })}
      <div class="lab" style="font-weight:600;margin-bottom:6px">양식 목록</div>
      <div class="tpl-list">${[...S.templates.filter((t) => t.builtin), ...cfg.templates].map((t) => `<div class="tpl"><span class="n">${esc(t.name)}</span>${t.builtin ? '<span class="badge">기본</span>' : ''}
        <button class="btn small" type="button" data-tpl-${t.builtin ? 'copy' : 'edit'}="${esc(t.id)}">${t.builtin ? '복제해서 편집' : '편집'}</button>${t.builtin ? '' : `<button class="btn small danger" type="button" data-tpl-del="${esc(t.id)}">삭제</button>`}</div>`).join('')}</div>
      <button class="btn small" type="button" id="tpl-new">새 양식 만들기</button>
      <div id="tpl-edit"></div>`,
    gen: () => `
      ${f('data_dir', '데이터 저장 폴더', { ph: info.data_dir, wrap: (i) => `<div class="inline">${i}<button class="btn" type="button" id="pick-dir">찾아보기</button></div>`, help: `비워 두면 기본 위치를 사용합니다. 현재: ${info.data_dir}` })}
      <div class="hint">회의 1건이 폴더 1개로 저장됩니다 (audio.wav, transcript.json, minutes.md, notes.md). 녹음은 16kHz mono WAV 로 1시간에 약 115MB 입니다.<br>폴더를 바꿔도 기존 데이터는 옮겨지지 않습니다.</div>
      <div class="hint" style="margin-top:14px">MeetScribe ${esc(info.version)}</div>`,
  };
  const names = { llm: 'AI 모델 (LLM)', stt: '음성 인식 (STT)', rec: '녹음 · 실시간', tpl: '회의록 양식', gen: '일반' };
  const dlg = modal(`<div class="modal-head">설정</div>
    <div class="settings"><nav>${Object.entries(names).map(([k, v]) => `<button data-sec="${k}">${v}</button>`).join('')}</nav><div class="sec" id="sec"></div></div>
    <div class="modal-foot"><button class="btn" data-a="no">취소</button><button class="btn primary" data-a="yes">저장</button></div>`, { wide: true });
  const root = dlg.el;
  const collect = () => $$('[data-path]', root).forEach((el) => {
    const old = getPath(cfg, el.dataset.path);
    setPath(cfg, el.dataset.path, el.type === 'checkbox' ? el.checked : typeof old === 'number' ? (Number(el.value) || 0) : el.value);
  });
  const show = (sec) => {
    collect();
    section = sec;
    $$('nav button', root).forEach((b) => b.classList.toggle('on', b.dataset.sec === sec));
    $('#sec', root).innerHTML = sections[sec]();
    bind();
  };
  const fetchModels = async (kind) => {
    collect();
    const c = cfg[kind], res = $(`#${kind}-result`, root);
    res.className = 'test-result'; res.textContent = '모델 목록을 불러오는 중…';
    try {
      const ids = await invoke('list_models', { baseUrl: c.base_url, apiKey: c.api_key, insecureTls: c.insecure_tls });
      $(`#dl-${kind}`, root).innerHTML = ids.map((i) => `<option value="${esc(i)}">`).join('');
      res.className = 'test-result ok';
      res.textContent = ids.length ? `모델 ${ids.length}개: ${ids.slice(0, 8).join(', ')}${ids.length > 8 ? ' …' : ''} — 입력란에서 선택하세요` : '서버에 등록된 모델이 없습니다';
      const inp = $(`#f-${kind}-model`, root);
      if (ids.length && !ids.includes(inp.value)) { if (ids.length === 1 || !inp.value) inp.value = ids[0]; inp.focus(); }
    } catch (e) { res.className = 'test-result err'; res.textContent = String(e); }
  };
  const test = async (kind) => {
    collect();
    const res = $(`#${kind}-result`, root);
    res.className = 'test-result'; res.textContent = '연결 확인 중…';
    try {
      const out = await invoke(kind === 'llm' ? 'test_llm' : 'test_stt', { config: cfg[kind] });
      res.className = 'test-result ok'; res.textContent = kind === 'llm' ? `연결 성공 — 응답: ${out}` : out;
    } catch (e) { res.className = 'test-result err'; res.textContent = String(e); }
  };
  const editTpl = (t) => {
    const box = $('#tpl-edit', root);
    box.innerHTML = `<div class="field" style="margin-top:14px"><label>양식 이름</label><input type="text" id="te-name" value="${esc(t.name)}"></div>
      <div class="field"><label>구조 · 작성 지침 (마크다운)</label><textarea id="te-ins" class="code" style="min-height:220px" spellcheck="false">${esc(t.instructions)}</textarea>
      <small>{중괄호}와 (괄호) 안내문은 AI가 실제 내용으로 채웁니다. 섹션 제목과 표 구조는 그대로 유지됩니다.</small></div>
      <button class="btn small primary" type="button" id="te-ok">양식 저장</button>`;
    $('#te-ok', root).onclick = () => {
      const name = $('#te-name', root).value.trim(), ins = $('#te-ins', root).value.trim();
      if (!name || !ins) return toast('이름과 내용을 입력하세요', true);
      const ex = cfg.templates.find((x) => x.id === t.id);
      if (ex) { ex.name = name; ex.instructions = ins; } else cfg.templates.push({ id: t.id, name, instructions: ins });
      show('tpl');
    };
    box.scrollIntoView({ behavior: 'smooth' });
  };
  const bind = () => {
    for (const kind of ['llm', 'stt']) {
      const a = $(`#${kind}-models`, root), b = $(`#${kind}-test`, root);
      if (a) a.onclick = () => fetchModels(kind);
      if (b) b.onclick = () => test(kind);
    }
    if ($('#pick-dir', root)) $('#pick-dir', root).onclick = async () => { const d = await T.dialog.open({ directory: true }); if (d) $('#f-data_dir', root).value = d; };
    const newId = () => 'user-' + Date.now().toString(36);
    if ($('#tpl-new', root)) $('#tpl-new', root).onclick = () => editTpl({ id: newId(), name: '', instructions: '# {회의 제목}\n\n- **일시**: {일시}\n- **참석자**: {참석자}\n\n## 요약\n\n## 논의 내용\n\n## 결정 사항\n\n## 액션 아이템\n| 담당자 | 할 일 | 기한 |\n|---|---|---|\n' });
    $$('[data-tpl-copy]', root).forEach((b) => (b.onclick = () => { const t = S.templates.find((x) => x.id === b.dataset.tplCopy); editTpl({ id: newId(), name: t.name + ' (사용자)', instructions: t.instructions }); }));
    $$('[data-tpl-edit]', root).forEach((b) => (b.onclick = () => editTpl(cfg.templates.find((x) => x.id === b.dataset.tplEdit))));
    $$('[data-tpl-del]', root).forEach((b) => (b.onclick = () => { cfg.templates = cfg.templates.filter((x) => x.id !== b.dataset.tplDel); if (cfg.default_template === b.dataset.tplDel) cfg.default_template = 'standard'; show('tpl'); }));
  };
  $$('nav button', root).forEach((b) => (b.onclick = () => show(b.dataset.sec)));
  $('[data-a=no]', root).onclick = () => dlg.close();
  $('[data-a=yes]', root).onclick = async () => {
    collect();
    try {
      await invoke('save_config', { config: cfg });
      S.cfg = await invoke('get_config');
      S.templates = await invoke('list_templates');
      dlg.close();
      toast('설정을 저장했습니다');
      await refreshList();
      if (S.cur && !(await invoke('list_meetings')).some((x) => x.id === curId())) S.cur = null;
      renderMain();
    } catch (e) { fail(e); }
  };
  show(sections[section] ? section : 'llm');
}

// ---------------------------------------------------------------- events
let streamRaf = 0;
function wireEvents() {
  listen('job', async (p) => {
    const id = p.meeting_id;
    const jobs = S.jobs[id] || (S.jobs[id] = {});
    const wasRunning = jobs[p.kind] && jobs[p.kind].state === 'running';
    if (p.state === 'done' || p.state === 'cancelled') delete jobs[p.kind]; else jobs[p.kind] = p;
    if (p.state === 'error' && p.kind !== 'ask') toast(p.message, true);
    if (p.state === 'cancelled') toast('작업을 취소했습니다');
    if (id !== curId()) { if (p.state !== 'running' || !wasRunning) renderList(); return; }
    if (p.state === 'running') {
      if (!wasRunning) { renderList(); if (S.recId !== id) { updateJobBanner(); if (p.kind === 'minutes') { S.tab = 'minutes'; renderTab(); } else if (S.tab === 'transcript') renderTab(); } return; }
      const el = $(`.job[data-kind="${p.kind}"]`);
      if (el) { $('.msg', el).textContent = p.message || ''; $('.bar i', el).style.width = Math.round((p.progress || 0) * 100) + '%'; } else updateJobBanner();
    } else {
      if (p.kind === 'ask') return;
      if (p.kind === 'minutes' && p.state === 'done') S.tab = 'minutes';
      if (S.recId !== id) await reloadCur();
      renderList();
    }
  });
  listen('transcript-reset', (p) => {
    if (p.meeting_id !== curId()) return;
    S.cur.transcript = { segments: [], processed_sec: 0, complete: false };
    if (S.tab === 'transcript') renderTab();
  });
  listen('transcript', (p) => {
    if (p.meeting_id !== curId()) return;
    S.cur.transcript.segments.push(...p.segments);
    S.cur.transcript.processed_sec = p.processed_sec;
    if ((S.recId === p.meeting_id || S.tab === 'transcript') && p.segments.length) appendSegments(p.segments);
    const st = $('#live-stt-status');
    if (st) st.textContent = p.pending ? `처리 대기 ${p.pending}개` : '';
  });
  listen('minutes-delta', (p) => {
    if (p.meeting_id !== curId()) return;
    if (p.reset) S.stream = '';
    S.stream += p.delta || '';
    if (streamRaf) return;
    streamRaf = requestAnimationFrame(() => {
      streamRaf = 0;
      const el = $('#stream');
      if (!el) return;
      const sc = el.closest('.pane-body');
      const near = sc.scrollHeight - sc.scrollTop - sc.clientHeight < 120;
      el.innerHTML = md(S.stream);
      if (near) sc.scrollTop = sc.scrollHeight;
    });
  });
  listen('rec-level', (p) => {
    if (p.meeting_id !== S.recId) return;
    const t = $('#rec-timer');
    if (!t) return;
    t.textContent = fmtTime(p.elapsed);
    const w = (v) => Math.min(100, Math.max(0, (20 * Math.log10(Math.max(v, 1e-5)) + 60) / 60 * 100)) + '%';
    $('#lv-mic').style.width = w(p.mic);
    $('#lv-sys').style.width = w(p.sys);
    const st = $('#rec-state');
    st.classList.toggle('paused', !!p.paused);
    st.lastElementChild.textContent = p.paused ? '일시정지' : '녹음 중';
  });
  listen('rec-warning', (p) => { S.recWarn = p.message; toast(p.message, true); if (S.recId === curId()) renderMain(); });
  listen('live-minutes', (p) => {
    if (p.meeting_id !== S.recId) return;
    if (p.status === 'ok') { S.live.content = p.content; if (S.cur && curId() === p.meeting_id) S.cur.minutes = p.content; }
    const st = $('#live-min-status'), box = $('#live-minutes');
    if (st) st.textContent = p.status === 'updating' ? '갱신 중…' : p.status === 'ok' ? `갱신됨 ${clock(new Date().toISOString())}` : p.message || '';
    if (box && p.status === 'ok') box.innerHTML = md(p.content);
  });
  listen('meetings-changed', () => refreshListSoon());
  listen('close-requested', async () => {
    const ok = await confirmDialog({ title: '녹음 중입니다', message: '녹음을 종료하고 프로그램을 닫을까요?\n지금까지 녹음한 내용은 저장됩니다.', ok: '종료하고 닫기', danger: true });
    if (!ok) return;
    try { await invoke('stop_recording'); } catch {}
    invoke('exit_app');
  });
  listen('tauri://drag-enter', () => { if (!$('.drop-hint')) document.body.insertAdjacentHTML('beforeend', '<div class="drop-hint">녹음 파일을 놓으면 가져옵니다</div>'); });
  listen('tauri://drag-leave', () => $$('.drop-hint').forEach((e) => e.remove()));
  listen('tauri://drag-drop', (p) => {
    $$('.drop-hint').forEach((e) => e.remove());
    const paths = (p.paths || []).filter((x) => AUDIO_EXT.includes(x.split('.').pop().toLowerCase()));
    if (paths.length) importPaths(paths); else if ((p.paths || []).length) toast('지원하지 않는 파일 형식입니다', true);
  });
}

// ---------------------------------------------------------------- init
async function init() {
  $('#btn-record').onclick = startRecording;
  $('#btn-import').onclick = importFiles;
  $('#btn-settings').onclick = () => openSettings();
  $('#btn-folder').onclick = () => invoke('open_folder', { id: '' }).catch(fail);
  $('#main').addEventListener('click', (e) => {
    if (!S.cur) return;
    const c = e.target.closest('[data-cancel]'), d = e.target.closest('[data-dismiss]');
    if (c) { c.disabled = true; invoke('cancel_job', { kind: c.dataset.cancel, id: curId() }).catch(fail); }
    if (d) { delete (S.jobs[curId()] || {})[d.dataset.dismiss]; updateJobBanner(); renderList(); }
  });
  $('#list').onclick = (e) => { const b = e.target.closest('.item'); if (b) openMeeting(b.dataset.id); };
  $$('#list-tabs button').forEach((b) => (b.onclick = () => { S.listMode = b.dataset.list; $$('#list-tabs button').forEach((x) => x.classList.toggle('on', x === b)); renderList(); }));
  const doSearch = debounce(async (q) => {
    if (!q.trim()) { S.hits = null; return renderList(); }
    try { S.hits = new Map((await invoke('search_meetings', { query: q })).map((h) => [h.id, h.excerpt])); renderList(); } catch (e) { fail(e); }
  }, 220);
  $('#search').oninput = (e) => doSearch(e.target.value);
  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') { e.preventDefault(); if ($('#md-editor')) { S.dirty = true; flushMinutes(); } }
  });
  window.addEventListener('contextmenu', (e) => { if (!e.target.closest('input, textarea, [contenteditable], .md-body')) e.preventDefault(); });
  wireEvents();
  try {
    const [cfg, templates, info] = await Promise.all([invoke('get_config'), invoke('list_templates'), invoke('app_info')]);
    S.cfg = cfg; S.templates = templates;
    S.recId = info.recording_id || null;
    for (const key of info.running_jobs || []) { const [kind, id] = key.split(/:(.*)/); (S.jobs[id] || (S.jobs[id] = {}))[kind] = { state: 'running', progress: 0, message: '처리 중' }; }
    await refreshList();
    if (S.recId) await openMeeting(S.recId); else renderMain();
  } catch (e) { fail(e); renderMain(); }
}
init();
})();
