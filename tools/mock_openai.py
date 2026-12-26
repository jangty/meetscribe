#!/usr/bin/env python3
"""테스트용 OpenAI 호환 mock 서버 (STT + Chat). 실제 모델 없이 파이프라인을 검증한다.

  python3 tools/mock_openai.py [port]
환경변수:
  MOCK_STT_MODE=verbose|plain   plain 이면 verbose_json 요청을 400 으로 거절 (fallback 검증)
  MOCK_STT_FAIL_AT=N            N 번째 STT 요청부터 500 반환 (이어받기 검증). MOCK_STT_FAIL_AT=0 이면 끔
  MOCK_LOG=path                 요청 요약을 JSONL 로 기록
"""
import json, os, re, sys, time, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG = os.environ.get("MOCK_LOG")
STT_MODE = os.environ.get("MOCK_STT_MODE", "verbose")
FAIL_AT = int(os.environ.get("MOCK_STT_FAIL_AT", "0"))
state = {"stt": 0}
lock = threading.Lock()

def log(obj):
    if LOG:
        with lock, open(LOG, "a", encoding="utf-8") as f:
            f.write(json.dumps(obj, ensure_ascii=False) + "\n")

def parse_multipart(body, ctype):
    boundary = re.search(r"boundary=(.+)", ctype).group(1).strip('"').encode()
    fields, file_len = {}, 0
    for part in body.split(b"--" + boundary):
        if b"\r\n\r\n" not in part:
            continue
        head, data = part.split(b"\r\n\r\n", 1)
        data = data.rstrip(b"\r\n")
        name = re.search(rb'name="([^"]+)"', head)
        if not name:
            continue
        if b"filename=" in head:
            file_len = len(data)
        else:
            fields[name.group(1).decode()] = data.decode("utf-8", "replace")
    return fields, file_len

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a):
        pass
    def _json(self, code, obj):
        b = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)
    def do_GET(self):
        if self.path.rstrip("/").endswith("/models"):
            return self._json(200, {"object": "list", "data": [{"id": "mock-llm"}, {"id": "mock-whisper"}]})
        self._json(404, {"error": "not found"})
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path.endswith("/audio/transcriptions"):
            fields, n = parse_multipart(body, self.headers["Content-Type"])
            with lock:
                state["stt"] += 1
                idx = state["stt"]
            dur = max(0.0, (n - 44) / 32000.0)
            log({"kind": "stt", "n": idx, "dur": round(dur, 2), "fields": fields})
            if FAIL_AT and idx >= FAIL_AT:
                return self._json(500, {"error": "mock failure"})
            fmt = fields.get("response_format", "json")
            if STT_MODE == "plain" and fmt == "verbose_json":
                return self._json(400, {"error": "response_format verbose_json not supported"})
            time.sleep(0.05)
            segs, t, k = [], 0.5, 0
            while t + 4 < dur:
                k += 1
                segs.append({"id": k, "start": t, "end": t + 4, "text": f" 요청{idx} 길이{dur:.0f}초 문장{k} 쿠버네티스 업그레이드 일정을 논의합니다.", "no_speech_prob": 0.01})
                t += 9
            text = "".join(s["text"] for s in segs).strip()
            if fmt == "verbose_json":
                return self._json(200, {"task": "transcribe", "language": "ko", "duration": dur, "text": text, "segments": segs})
            return self._json(200, {"text": text})
        if self.path.endswith("/chat/completions"):
            req = json.loads(body)
            user = req["messages"][-1]["content"]
            log({"kind": "chat", "chars": sum(len(m["content"]) for m in req["messages"]), "stream": req.get("stream"),
                 "max_tokens": req.get("max_tokens"), "extra": {k: v for k, v in req.items() if k not in ("model", "messages", "temperature", "stream", "max_tokens")},
                 "has_ref": "지난_회의록" in user, "is_map": "번째 구간입니다" in user, "is_live": "회의가 진행 중입니다" in user, "head": user[:80]})
            if "번째 구간입니다" in user:
                m = re.search(r"(\d+)/(\d+) 번째 구간", user)
                out = f"- 구간 {m.group(1)}/{m.group(2)} 노트: 업그레이드 일정 논의 [00:10]\n- 결정: 1월 13일 반영"
            elif "JSON object 하나만" in user:
                ids = re.findall(r"^(\d+)\|", user, re.M)
                out = json.dumps({i: f"화자 {int(i) % 2 + 1}" for i in ids}, ensure_ascii=False)
            elif "연결 테스트" in user:
                out = "OK"
            else:
                ref = "\n\n## 지난 회의 대비 진행 상황\n- 지난 액션 아이템 확인됨" if "지난_회의록" in user else ""
                out = "# 테스트 회의록\n\n## 요약\nmock 서버가 생성한 회의록입니다.\n\n## 액션 아이템\n| 담당자 | 할 일 | 기한 |\n|---|---|---|\n| 이대리 | PDB 수정 | 1/8 |" + ref
            out = "<think>\n생각하는 중...\n</think>\n\n" + out
            if not req.get("stream"):
                return self._json(200, {"choices": [{"message": {"role": "assistant", "content": out}}]})
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            for i in range(0, len(out), 7):
                chunk = {"choices": [{"index": 0, "delta": {"content": out[i:i + 7]}}]}
                self.wfile.write(f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n".encode())
                self.wfile.flush()
                time.sleep(0.002)
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
            self.close_connection = True
            return
        self._json(404, {"error": "not found"})

if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18080
    print(f"mock OpenAI server on http://127.0.0.1:{port}/v1", flush=True)
    ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
