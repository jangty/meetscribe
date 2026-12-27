# MeetScribe

Windows에서 회의를 녹음하고, **사내(온프렘) OpenAI 호환 모델**로 받아쓰기와 회의록 작성을 처리하는 데스크톱 앱입니다.
Rust(Tauri 2) 기반이며 실행 파일 하나(약 7MB)로 동작합니다. 음성·회의록 데이터는 지정한 STT/LLM 서버 외에는 어디로도 전송되지 않습니다.

> **사용 방법 · 모델 서버 연동 · 추천 모델 · 3시간급 파일 처리 · 문제 해결 → [docs/GUIDE.md](docs/GUIDE.md)**

## 주요 기능

| 구분 | 내용 |
|---|---|
| 녹음 | 마이크 + PC 소리(WASAPI loopback, 화상회의 상대방 음성)를 동시에 녹음. 일시정지, 레벨 미터, 비정상 종료 시에도 파일 보존(5초마다 WAV 헤더 갱신) |
| 긴 녹음 파일 분석 | mp3 / m4a / mp4 / wav / flac / ogg 가져오기(드래그 앤 드롭 가능) → 침묵 지점 기준 분할 → 병렬 받아쓰기 → 중단 시 **이어서 받아쓰기** |
| 모델 선택 | STT·LLM 각각 Base URL / API 키 / 모델 지정. `/v1/models` 로 모델 목록 불러오기, 연결 테스트 |
| 회의록 | 마크다운으로 생성(스트리밍 표시). 양식 6종(표준, 주간, 1:1, 고객, 브레인스토밍, 기술 리뷰) + 사용자 정의 양식 |
| 긴 회의 처리 | 대화록이 모델 컨텍스트를 넘으면 구간별 상세 노트 → 통합(map-reduce) |
| 실시간 | 녹음 중 실시간 받아쓰기(침묵 기준 청크), 주기적 실시간 회의록 갱신(증분 방식), 종료 시 최종 회의록 자동 생성 |
| 화자 구분 | ① 마이크/PC 소리 기준(나·상대방) ② STT 서버의 화자 분리 결과 사용 ③ LLM 문맥 기반 화자 추정 ④ 클릭해서 이름 변경 |
| 지난 회의록 참고 | 생성 시 저장된 회의록을 선택하거나 외부 `.md`/`.txt` 파일을 추가 → 용어·맥락 정합, 이전 액션 아이템 진행 상황 연결 |
| 편집 | 편집 / 나란히 / 미리보기, 자동 저장 + `Ctrl+S`, AI 재생성·복원 시 이전 버전 자동 보관 |
| 목록 | 회의록 목록 / 녹음 파일 목록(길이·크기·받아쓰기 상태), 제목·회의록·받아쓰기 전체 검색 |
| 기타 | 받아쓰기 구간 클릭 재생·재생 위치 하이라이트, 받아쓰기 직접 수정, 회의 중 메모(+시각 표시) 우선 반영, 회의에 질문하기, `.md`/`.txt`/`.wav` 내보내기, 용어집(STT 힌트), 라이트/다크 |

## 설치 / 실행

실행 파일은 [`release/`](release/) 폴더에 있습니다(Linux 에서 cross-compile 한 빌드, 체크섬은 `SHA256SUMS.txt`).

- **설치**: `MeetScribe_0.1.0_x64-setup.exe` (사용자 단위 설치, 관리자 권한 불필요). WebView2 Runtime 이 없으면 설치 중 내려받습니다(Windows 11 기본 포함).
- **portable**: zip 을 풀고 `meetscribe.exe` 실행. 같은 폴더의 `WebView2Loader.dll` 이 필요합니다(mingw 빌드 한정. MSVC 로 빌드하면 exe 하나로 동작).
- 코드 서명이 없어 처음 실행 시 SmartScreen 경고가 뜰 수 있습니다.
- **설치 파일로 빌드**: 아래 "빌드" 참고.

### 처음 설정 (설정 → AI 모델 / 음성 인식)

| 항목 | 예시 (각 서버의 기본 포트 기준 — 환경에 맞게 수정) |
|---|---|
| LLM Base URL | vLLM `http://<host>:8000/v1`, Ollama `http://<host>:11434/v1`, LiteLLM `http://<host>:4000/v1` |
| STT Base URL | speaches(faster-whisper-server) `http://<host>:8000/v1`, whisper.cpp server `http://<host>:8080/v1` (`--inference-path /v1/audio/transcriptions` 로 기동) |
| 컨텍스트 길이 | 서버에 실제로 설정된 값(예: vLLM `--max-model-len`). 이 값을 기준으로 분할 요약 여부를 결정합니다 |
| 추가 파라미터 | 추론(thinking) 모델은 `{"chat_template_kwargs": {"enable_thinking": false}}` 등으로 끄는 것을 권장. `<think>` 블록은 자동 제거됩니다 |

필요한 엔드포인트는 `POST /audio/transcriptions`, `POST /chat/completions`(SSE 스트리밍), `GET /models`(선택) 세 가지입니다.
STT 가 `verbose_json` 을 지원하지 않으면 자동으로 `json` 으로 전환하고, 타임스탬프는 문장 길이에 비례해 배분합니다.

### 데이터 위치

- 설정: `%APPDATA%\com.meetscribe.app\config.json` (API 키가 평문으로 저장됩니다)
- 회의: `문서\MeetScribe\meetings\<id>\` — `audio.wav`(16kHz mono, 1시간 ≈ 115MB), `transcript.json`, `minutes.md`, `notes.md`, `history/`

## 화자 구분에 대해

음성 특징 기반 화자 분리(diarization) 모델은 내장하지 않았습니다(앱을 가볍게 유지하고 온프렘 서버에 위임).

- 화상회의: 마이크=나, PC 소리=상대방으로 자동 구분됩니다. 스피커 사용 시 마이크에 상대방 소리가 섞이는 것을 감안해 PC 소리 쪽에 가중치를 둡니다.
- 대면 회의(마이크 하나): 화자 분리를 지원하는 STT 서버(응답 segment 에 `speaker` 필드)를 쓰고 화자 구분 방식을 "STT 서버 결과 사용"으로 바꾸거나, 받아쓰기 후 **AI 화자 추정**을 실행하세요. 후자는 문맥 추정이라 틀릴 수 있습니다.
- STT 화자 라벨은 청크 단위로 부여되므로, 서버가 긴 파일을 한 번에 처리할 수 있으면 "파일 분할 길이"를 크게(최대 1500초) 잡는 것이 좋습니다.

## 벤치마크한 기능

| 참고 제품 | 가져온 것 |
|---|---|
| Granola, Otter/tl;dv 데스크톱 앱 | 회의 봇 없이 기기 오디오(시스템 소리)를 직접 캡처, 양식(템플릿), 회의 중 메모를 AI 회의록에 반영 |
| Otter | 실시간 받아쓰기, 회의 내용에 질문하기(AI Chat), 화자 라벨 |
| 클로바노트 | 화자 구분, 주제별 요약·할 일, 메모/구간 표시, 기록 내 검색, 구간 재생 |
| Meetily | 로컬 우선, 사용자 지정 OpenAI 호환 엔드포인트 |

구현하지 않은 것: 캘린더 연동/회의 자동 감지, 음성 지문 기반 화자 자동 식별, 팀 공유·CRM 연동.

## 빌드

요구 사항: Rust stable, (설치 파일을 만들려면) Node.js + `@tauri-apps/cli@2`.

```powershell
# Windows (권장: MSVC toolchain)
cargo build -p meetscribe --release --features custom-protocol   # target\release\meetscribe.exe
# 설치 파일(NSIS)
npm i -g @tauri-apps/cli@2
tauri build                                                       # target\release\bundle\nsis\*.exe
```

```bash
# Linux 에서 Windows 용 cross-compile (mingw-w64 필요)
rustup target add x86_64-pc-windows-gnu
cargo build -p meetscribe --release --features custom-protocol --target x86_64-pc-windows-gnu
```

`.github/workflows/build-windows.yml` 은 windows-latest 에서 MSVC 빌드와 NSIS 설치 파일을 만듭니다.

## 테스트

```bash
cargo test -p meetscribe-core                         # 단위 테스트 (리샘플러, WAV, 청크 분할, 응답 파싱, 프롬프트 등)
python3 tools/mock_openai.py 18080 &                   # 가짜 OpenAI 호환 서버 (STT + Chat)
cargo run -p meetscribe-core --example cli -- <작업폴더> run <오디오파일> [참고회의록.md]
```

`<작업폴더>/config.json` 을 설정으로 사용합니다. UI 는 `ui/index.html` 을 브라우저로 열면 가짜 백엔드(`dev-mock.js`)로 동작합니다.

## 구조

```
crates/core   녹음(cpal/WASAPI), 디코딩(symphonia), STT·LLM 클라이언트, 회의록 생성, 저장소 — UI 비의존
src-tauri     Tauri 2 셸: IPC 명령, 이벤트 전달, 재생용 로컬 HTTP 서버(127.0.0.1, 토큰, Range)
ui            HTML/CSS/JS (번들러 없음). marked + DOMPurify 만 vendoring
tools         mock 서버, 아이콘 생성 스크립트
```

## 검증 범위

- 확인함: 단위 테스트 20건, mock 서버 E2E(11분·**3시간 3분** 파일, 중단 후 재개, `json` fallback), Linux 에서 실제 앱 구동(녹음·실시간·재생), Windows 용 cross-compile 및 NSIS 설치 파일 생성.
- 확인하지 못함: 실제 Windows 에서의 실행(WASAPI loopback, WebView2), 실제 STT/LLM 모델의 인식·요약 품질, GitHub Actions workflow.

## 제한 사항

- Windows 전용 기능: PC 소리 캡처(WASAPI loopback). 그 외 OS 에서는 마이크만 녹음됩니다.
- 녹음은 무압축 WAV 로 저장합니다(1시간 ≈ 115MB). 용량이 부담되면 회의록 작성 후 "녹음 파일만 삭제"를 사용하세요.
- 실시간 받아쓰기는 청크 단위(기본 12~24초) 요청이므로 그만큼 지연이 있습니다.
- 서드파티: [marked](https://github.com/markedjs/marked) (MIT), [DOMPurify](https://github.com/cure53/DOMPurify) (MPL-2.0 OR Apache-2.0)
