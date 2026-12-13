"""Gemini 로 영어/일본어 자막을 한국어로 번역한다.

MaKTaiL/gemini-srt-translator 의 구조를 단순화해 재구현했다.
  - batch 단위 [{"index","text"}] JSON 전송 + response_schema 구조화 출력
  - 직전 batch 의 원문/번역을 컨텍스트로 전달
  - 응답 검증(개수/index/빈 번역), 실패 시 batch 축소 후 재시도
  - API 키 여러 개: 한도 초과(quota/429)나 키 오류가 나면 중단하지 않고 즉시 다음 키(#1→#2→#3)로
    넘어가 같은 batch 를 다시 번역한다. 모든 키가 연달아 실패하면 60초 대기 후 다시 순회한다.
  - 매 batch 후 부분 결과 + .progress 저장 -> 중단 후 이어서 번역
"""
from __future__ import annotations

import json
import re
import threading
from pathlib import Path

from .srt import Entry, format_srt, parse_srt, read_text

DEFAULT_MODEL = "gemini-3.8-flash"
MAX_KEY_ROUNDS = 3  # 모든 키가 실패한 뒤 60초 대기하며 다시 순회하는 최대 횟수

SYSTEM_PROMPT = """\
You are a professional subtitle translator. Translate subtitles into natural, \
fluent Korean (한국어).

Rules:
- The source language is English or Japanese; detect it automatically. EVERY line must \
be translated into Korean — never copy the English/Japanese original as the output \
(only proper nouns, brand names or sound-only text like "Mm-hmm" may stay as is). \
Translate sound cues such as [music] or (laughs) too.
- Input is a JSON array of {{"index": int, "text": str}}. Return a JSON array with \
exactly the same number of items and the same "index" values, each "text" translated.
- Keep line breaks (\\n) where the original has them; do not merge or split entries.
- Keep HTML-like tags (<i>, <b>, <font ...>), {{\\an8}}-style position codes and music \
symbols (♪) as they are.
- Translate for spoken, subtitle-length Korean; keep tone, register and speaker \
intent. For Japanese, resolve omitted subjects from context and render honorific \
levels naturally.
- Do not add explanations, notes, or romanization. Never leave a non-empty line empty.
- Use the previous context (if provided) only for consistency of names and terms; \
do not translate it again.
{description}"""


class TranslateError(Exception):
    pass


_HANGUL_RE = re.compile(r"[가-힣]")
_WORD_RE = re.compile(r"[A-Za-z]{3,}|[぀-ヿ一-鿿]{2,}")


def _needs_translation(text: str) -> bool:
    """태그/기호를 제외하고 번역 대상 단어(영문 3자 이상 또는 일본어 2자 이상)가 있는지."""
    plain = re.sub(r"<[^>]+>|\{[^}]*\}", "", text)
    return bool(_WORD_RE.search(plain))


class Cancelled(TranslateError):
    pass


def classify_error(exc: Exception) -> str:
    """'quota'(한도 초과) | 'badkey'(키 오류) | 'server'(일시적 서버 오류) | 'other'."""
    code = getattr(exc, "code", None)
    msg = str(exc).lower()
    if code == 429 or any(k in msg for k in ("resource_exhausted", "quota", "429", "rate limit")):
        return "quota"
    if code in (400, 401, 403) and any(k in msg for k in ("api key", "api_key", "permission", "unauthenticated")) \
            or any(k in msg for k in ("api_key_invalid", "api key not valid", "permission_denied", "unauthenticated")):
        return "badkey"
    if code in (500, 503) or any(k in msg for k in ("500", "503", "unavailable", "overloaded")):
        return "server"
    return "other"


class Translator:
    def __init__(self, api_keys, model: str = DEFAULT_MODEL, batch_size: int = 100,
                 context_size: int = 20, description: str = "", temperature: float = 0.3,
                 batch_error_step: int = 30, log=print):
        from google import genai
        from google.genai import types

        self._genai = genai
        keys = [api_keys] if isinstance(api_keys, str) else list(api_keys)
        self.keys = [k for k in keys if k]
        if not self.keys:
            raise TranslateError("API 키가 없습니다.")
        self.key_pos = 0              # 현재 사용 중인 키 (self.keys 의 위치)
        self.dead: set[int] = set()   # 인증 오류로 제외된 키
        self._clients: dict[int, object] = {}
        self.cancel = threading.Event()  # set() 하면 다음 batch 전에 중단
        self.model = model
        self.batch_size = batch_size
        self.context_size = context_size
        self.batch_error_step = batch_error_step
        self.log = log
        self._orig: dict[int, str] = {}
        desc = f"\nAdditional context from the user (terminology, tone):\n{description}" if description else ""
        self.config = types.GenerateContentConfig(
            system_instruction=SYSTEM_PROMPT.format(description=desc),
            temperature=temperature,
            automatic_function_calling=types.AutomaticFunctionCallingConfig(disable=True),
            response_mime_type="application/json",
            response_schema={
                "type": "ARRAY",
                "items": {
                    "type": "OBJECT",
                    "properties": {"index": {"type": "INTEGER"}, "text": {"type": "STRING"}},
                    "required": ["index", "text"],
                },
            },
        )

    # ---------------------------------------------------------------- API 키
    @property
    def key_no(self) -> int:
        """현재 키 번호 (1부터)."""
        return self.key_pos + 1

    def _client(self):
        if self.key_pos not in self._clients:
            self._clients[self.key_pos] = self._genai.Client(api_key=self.keys[self.key_pos])
        return self._clients[self.key_pos]

    def _live_keys(self) -> list[int]:
        return [i for i in range(len(self.keys)) if i not in self.dead]

    def _switch_key(self) -> None:
        """다음으로 사용 가능한 키로 순환 이동."""
        live = self._live_keys()
        nxt = next((i for i in live if i > self.key_pos), live[0])
        if nxt != self.key_pos:
            self.log(f"  → API 키 #{self.key_pos + 1} 에서 #{nxt + 1} 로 전환")
        self.key_pos = nxt

    # ------------------------------------------------------------------ 요청
    def _request(self, batch: list[dict], ctx_src: list[dict], ctx_dst: list[dict]) -> list[dict]:
        prompt = ""
        if ctx_src:
            prompt += ("Previous context (already translated, for reference only)\n"
                       f"original: {json.dumps(ctx_src, ensure_ascii=False)}\n"
                       f"translated: {json.dumps(ctx_dst, ensure_ascii=False)}\n\n")
        prompt += "Translate these subtitles:\n" + json.dumps(batch, ensure_ascii=False)
        resp = self._client().models.generate_content(model=self.model, contents=prompt, config=self.config)
        if not resp.text:
            raise TranslateError("빈 응답 (안전 필터에 차단되었을 수 있음)")
        try:
            data = json.loads(resp.text)
        except json.JSONDecodeError:
            data = self._repair(resp.text)
        return self._validate(batch, data)

    @staticmethod
    def _repair(text: str):
        text = re.sub(r"^```(?:json)?\s*|\s*```$", "", text.strip())
        try:
            return json.loads(text)
        except json.JSONDecodeError:
            pass
        try:  # 선택 의존성: 있으면 사용
            import json_repair
            return json_repair.loads(text)
        except Exception as e:
            raise TranslateError(f"JSON 파싱 실패: {e}")

    @staticmethod
    def _validate(batch: list[dict], data) -> list[dict]:
        if isinstance(data, dict):  # {"translations": [...]} 형태 방어
            data = next((v for v in data.values() if isinstance(v, list)), None)
        if not isinstance(data, list):
            raise TranslateError("응답이 배열이 아님")
        if len(data) != len(batch):
            raise TranslateError(f"줄 수 불일치: 요청 {len(batch)}, 응답 {len(data)}")
        by_index = {}
        for item in data:
            if not isinstance(item, dict) or "index" not in item or "text" not in item:
                raise TranslateError("index/text 누락")
            by_index[int(item["index"])] = str(item["text"])
        for src in batch:
            got = by_index.get(src["index"])
            if got is None:
                raise TranslateError(f"index {src['index']} 누락")
            if src["text"].strip() and not got.strip():
                raise TranslateError(f"index {src['index']} 번역이 비어 있음")
        # 영어 자막에서 모델이 번역하지 않고 원문을 그대로 돌려주는 경우 감지
        need = [s for s in batch if _needs_translation(s["text"])]
        if need:
            untranslated = sum(1 for s in need if not _HANGUL_RE.search(by_index[s["index"]]))
            if untranslated / len(need) > 0.3:
                raise TranslateError(f"번역되지 않은 줄이 많음 ({untranslated}/{len(need)}) — 원문 그대로 반환됨")
        return [{"index": s["index"], "text": by_index[s["index"]]} for s in batch]

    def set_originals(self, entries: list[Entry]) -> None:
        """컨텍스트용 원문 보관 (translate 가 entry.text 를 번역문으로 덮어쓰므로)."""
        self._orig = {e.index: e.text for e in entries}

    # ------------------------------------------------------------------ 번역
    def translate(self, entries: list[Entry], on_batch=None, start: int = 0) -> None:
        """entries[start:] 를 제자리에서 번역한다. 각 batch 후 on_batch(done_count) 호출."""
        pos, total = start, len(entries)
        size = min(self.batch_size, total) or 1
        errors = 0       # 일반 오류 연속 횟수 (3회면 중단)
        key_streak = 0   # 한도 초과로 연달아 실패한 키 수
        rounds = 0       # 모든 키가 실패해 60초 대기한 횟수
        while pos < total:
            if self.cancel.is_set():
                raise Cancelled("취소됨")
            chunk = entries[pos:pos + size]
            batch = [{"index": e.index, "text": e.text} for e in chunk]
            prev = entries[max(0, pos - self.context_size):pos]  # 이미 번역된 직전 줄들
            ctx_src = [{"index": e.index, "text": self._orig.get(e.index, e.text)} for e in prev]
            ctx_dst = [{"index": e.index, "text": e.text} for e in prev]
            try:
                result = self._request(batch, ctx_src, ctx_dst)
            except Exception as e:  # noqa: BLE001
                kind = classify_error(e)
                if getattr(e, "code", None) == 404 or "not_found" in str(e).lower():
                    # 모델이 없거나 더 이상 제공되지 않음 -> 재시도해도 소용없으므로 즉시 중단
                    raise TranslateError(
                        f"모델 '{self.model}' 을(를) 사용할 수 없습니다. 다른 모델을 선택하세요 "
                        f"(예: {DEFAULT_MODEL}).\n{str(e)[:200]}") from e
                # 서버 과부하(503/500)도 키가 여러 개면 즉시 다음 키로 전환 (한도 초과로 503 이 오는 경우 대응)
                if kind in ("quota", "badkey") or (kind == "server" and len(self._live_keys()) > 1):
                    # 중단하지 않고 즉시 다음 키로 넘어가 같은 batch 를 다시 번역
                    why = {"quota": "한도 초과", "badkey": "키 오류", "server": "서버 오류"}[kind]
                    self.log(f"  ! API 키 #{self.key_no} {why}: {str(e)[:120]}")
                    if kind == "badkey":
                        self.dead.add(self.key_pos)
                    else:
                        key_streak += 1
                    if not self._live_keys():
                        raise TranslateError("사용 가능한 API 키가 없습니다.") from e
                    self._switch_key()
                    if kind != "badkey" and key_streak >= len(self._live_keys()):
                        rounds += 1
                        key_streak = 0
                        if rounds >= MAX_KEY_ROUNDS:
                            what = ("한도가 소진되었습니다" if kind == "quota"
                                    else "서버 오류(과부하)로 실패했습니다")
                            raise TranslateError(
                                f"모든 API 키의 {what}. 잠시 후 다시 실행하면 이어서 번역합니다.") from e
                        self.log(f"  모든 API 키 실패 — 60초 대기 후 다시 시도 ({rounds}/{MAX_KEY_ROUNDS})")
                        self.cancel.wait(60)
                    continue

                errors += 1
                self.log(f"  ! 오류({errors}/3): {e}")
                if errors >= 3:
                    raise TranslateError("연속 3회 실패로 중단합니다. (.progress 로 이어서 가능)") from e
                self.cancel.wait(60 if kind == "server" else 5)
                size = max(min(10, size), size - self.batch_error_step * errors)
                continue
            for e, r in zip(chunk, result):
                e.text = r["text"]
            pos += len(chunk)
            errors = key_streak = rounds = 0
            size = min(self.batch_size, total)  # 성공하면 원래 크기로 복원
            if on_batch:
                on_batch(pos)


def run(src: Path, dst: Path, translator: Translator, resume: bool = True, log=print,
        on_progress=None) -> None:
    """src(.srt) 를 번역해 dst 에 저장. on_progress(done, total) 은 시작 시와 batch 마다 호출."""
    entries = parse_srt(read_text(src))
    if not entries:
        raise TranslateError("SRT 에서 자막을 찾지 못했습니다.")
    translator.set_originals(entries)

    progress = dst.with_suffix(dst.suffix + ".progress")
    start = 0
    if resume and progress.exists() and dst.exists():
        try:
            p = json.loads(progress.read_text(encoding="utf-8"))
            partial = parse_srt(read_text(dst))
            if p.get("input") == str(src.resolve()) and p.get("total") == len(entries):
                start = min(int(p["done"]), len(partial))
                for e, d in zip(entries[:start], partial[:start]):
                    e.text = d.text
                log(f"이어서 번역: {start}/{len(entries)} 줄 완료됨")
        except Exception:  # noqa: BLE001
            start = 0

    def save(done: int) -> None:
        # 번역 안 된 뒷부분은 원문 그대로 두고, 진행 위치만 .progress 에 기록
        tmp = dst.with_suffix(dst.suffix + ".tmp")
        tmp.write_text(format_srt(entries), encoding="utf-8")
        tmp.replace(dst)
        progress.write_text(json.dumps({"input": str(src.resolve()), "done": done,
                                        "total": len(entries)}), encoding="utf-8")
        log(f"  [{done}/{len(entries)}] 저장됨")
        if on_progress:
            on_progress(done, len(entries))

    if on_progress:
        on_progress(start, len(entries))
    translator.translate(entries, on_batch=save, start=start)
    progress.unlink(missing_ok=True)
    log(f"완료: {dst}")
