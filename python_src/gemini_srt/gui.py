"""영어/일본어 SRT -> 한국어 SRT 번역 GUI (Gemini).

스레드 구조: 번역은 daemon 스레드에서 돌고 Tk 를 직접 건드리지 않는다.
             (kind, payload) 튜플을 queue 에 넣으면 UI 스레드가 100ms 마다 처리한다.
"""
from __future__ import annotations

import os
import queue
import sys
import threading
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox, ttk

from . import store
from .models import FALLBACK, fetch_models
from .srt import default_output
from .translator import Cancelled, Translator, run


class App(tk.Tk):
    def __init__(self) -> None:
        super().__init__()
        self.title("Gemini SRT 한국어 번역기")
        # PyInstaller 번들은 sys._MEIPASS, 소스 실행은 프로젝트 루트에서 gemini.ico 를 찾는다.
        base = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent.parent))
        try:
            self.iconbitmap(default=str(base / "gemini.ico"))
        except tk.TclError:
            pass
        self.geometry("780x700")
        self.minsize(660, 600)
        self.events: queue.Queue = queue.Queue()
        self.files: list[Path] = []
        self.translator: Translator | None = None
        self.worker: threading.Thread | None = None

        cfg = store.load()
        self.v_keys = [tk.StringVar(value=k) for k in cfg["api_keys"]]
        self.v_show = tk.BooleanVar(value=False)
        self.v_model = tk.StringVar(value=cfg["model"])
        self.v_batch = tk.IntVar(value=cfg["batch"])
        self.v_ctx = tk.IntVar(value=cfg["context"])
        self.v_temp = tk.DoubleVar(value=cfg["temperature"])
        self.v_outdir = tk.StringVar(value=cfg["outdir"])
        self.v_resume = tk.BooleanVar(value=True)
        self.v_status = tk.StringVar(value="대기 중")
        self._desc0 = cfg["description"]

        self._build()
        self.protocol("WM_DELETE_WINDOW", self._on_close)
        self.after(100, self._poll)
        if self._keys():
            self.after(300, lambda: self._refresh_models(quiet=True))  # 저장된 키가 있으면 자동 조회

    # ------------------------------------------------------------------ UI
    def _build(self) -> None:
        pad = {"padx": 8, "pady": 4}
        root = ttk.Frame(self)
        root.pack(fill="both", expand=True, padx=6, pady=6)

        # API 키 3개 + 모델
        f = ttk.LabelFrame(root, text="Gemini API 키 (한도 초과 시 #1 → #2 → #3 순서로 자동 전환)")
        f.pack(fill="x", **pad)
        self.key_entries = []
        for i, var in enumerate(self.v_keys):
            ttk.Label(f, text=f"키 #{i + 1}").grid(row=i, column=0, sticky="w", **pad)
            e = ttk.Entry(f, textvariable=var, show="•")
            e.grid(row=i, column=1, sticky="ew", **pad)
            self.key_entries.append(e)
        bf = ttk.Frame(f)
        bf.grid(row=0, column=2, rowspan=3, sticky="n", **pad)
        ttk.Checkbutton(bf, text="키 보이기", variable=self.v_show, command=self._toggle_keys).pack(anchor="w")
        ttk.Button(bf, text="키 저장", command=self._save_keys).pack(fill="x", pady=(4, 0))
        ttk.Label(f, text="모델").grid(row=3, column=0, sticky="w", **pad)
        self.cmb_model = ttk.Combobox(f, textvariable=self.v_model, values=self._model_values(FALLBACK),
                                      height=20)
        self.cmb_model.grid(row=3, column=1, sticky="ew", **pad)
        self.btn_models = ttk.Button(f, text="모델 목록 새로고침", command=self._refresh_models)
        self.btn_models.grid(row=3, column=2, sticky="ew", **pad)
        ttk.Label(f, text="※ 키는 ~/.gemini_srt/config.json 에 평문으로 저장됩니다.",
                  foreground="gray").grid(row=4, column=0, columnspan=3, sticky="w", padx=8)
        f.columnconfigure(1, weight=1)

        # 파일 목록
        f = ttk.LabelFrame(root, text="번역할 SRT 파일 (영어/일본어)")
        f.pack(fill="both", **pad)
        self.listbox = tk.Listbox(f, height=5, selectmode="extended")
        sb = ttk.Scrollbar(f, command=self.listbox.yview)
        self.listbox.config(yscrollcommand=sb.set)
        self.listbox.grid(row=0, column=0, rowspan=3, sticky="nsew", **pad)
        sb.grid(row=0, column=1, rowspan=3, sticky="ns", pady=4)
        ttk.Button(f, text="추가...", command=self._add_files).grid(row=0, column=2, sticky="ew", **pad)
        ttk.Button(f, text="선택 삭제", command=self._remove_files).grid(row=1, column=2, sticky="ew", **pad)
        ttk.Button(f, text="모두 삭제", command=self._clear_files).grid(row=2, column=2, sticky="ew", **pad)
        f.columnconfigure(0, weight=1)

        # 출력 폴더
        f = ttk.Frame(root)
        f.pack(fill="x", **pad)
        ttk.Label(f, text="저장 폴더").pack(side="left")
        ttk.Entry(f, textvariable=self.v_outdir).pack(side="left", fill="x", expand=True, padx=6)
        ttk.Button(f, text="찾아보기...", command=self._pick_outdir).pack(side="left")
        ttk.Label(root, text="비워두면 원본과 같은 폴더에 <이름>.ko.srt 로 저장합니다.",
                  foreground="gray").pack(anchor="w", padx=10)

        # 옵션
        f = ttk.LabelFrame(root, text="옵션")
        f.pack(fill="x", **pad)
        ttk.Label(f, text="Batch 크기").grid(row=0, column=0, **pad)
        ttk.Spinbox(f, from_=10, to=1000, increment=10, textvariable=self.v_batch, width=7).grid(row=0, column=1, **pad)
        ttk.Label(f, text="컨텍스트 줄 수").grid(row=0, column=2, **pad)
        ttk.Spinbox(f, from_=0, to=100, textvariable=self.v_ctx, width=7).grid(row=0, column=3, **pad)
        ttk.Label(f, text="Temperature").grid(row=0, column=4, **pad)
        ttk.Spinbox(f, from_=0.0, to=2.0, increment=0.1, textvariable=self.v_temp, width=7).grid(row=0, column=5, **pad)
        ttk.Checkbutton(f, text="이전 진행분 이어서 번역", variable=self.v_resume).grid(
            row=1, column=0, columnspan=6, sticky="w", **pad)
        ttk.Label(f, text="작품 설명\n(용어·말투)").grid(row=2, column=0, sticky="nw", **pad)
        self.txt_desc = tk.Text(f, height=3, wrap="word")
        self.txt_desc.grid(row=2, column=1, columnspan=5, sticky="ew", **pad)
        self.txt_desc.insert("1.0", self._desc0)
        for c in range(1, 6):
            f.columnconfigure(c, weight=1)

        # 실행
        f = ttk.Frame(root)
        f.pack(fill="x", **pad)
        self.btn_start = ttk.Button(f, text="번역 시작", command=self._start)
        self.btn_start.pack(side="left")
        self.btn_cancel = ttk.Button(f, text="취소", command=self._cancel, state="disabled")
        self.btn_cancel.pack(side="left", padx=6)
        ttk.Button(f, text="저장 폴더 열기", command=self._open_out).pack(side="right")

        self.bar_file = ttk.Progressbar(root, maximum=100)
        self.bar_file.pack(fill="x", **pad)
        self.bar_all = ttk.Progressbar(root, maximum=100)
        self.bar_all.pack(fill="x", padx=8, pady=0)
        ttk.Label(root, textvariable=self.v_status).pack(anchor="w", padx=10, pady=2)

        f = ttk.Frame(root)
        f.pack(fill="both", expand=True, **pad)
        self.log = tk.Text(f, height=8, state="disabled", wrap="word")
        sb = ttk.Scrollbar(f, command=self.log.yview)
        self.log.config(yscrollcommand=sb.set)
        self.log.pack(side="left", fill="both", expand=True)
        sb.pack(side="right", fill="y")

    def _model_values(self, names) -> list[str]:
        """목록(낮은 버전 → 최신) 에 현재 선택된 모델이 없으면 맨 앞에 추가."""
        names = list(names)
        cur = self.v_model.get().strip()
        return names if not cur or cur in names else [cur] + names

    def _refresh_models(self, quiet: bool = False) -> None:
        """첫 번째 키로 사용 가능한 모델 목록을 조회한다 (백그라운드)."""
        keys = self._keys()
        if not keys:
            if not quiet:
                messagebox.showwarning("API 키", "모델 목록을 조회하려면 API 키를 입력하세요.")
            return
        self.btn_models.config(state="disabled")
        self.v_status.set("모델 목록 조회 중...")

        def job() -> None:
            err = None
            for k in keys:  # 앞 키가 안 되면 다음 키로 시도
                try:
                    self.events.put(("models", (fetch_models(k), None)))
                    return
                except Exception as e:  # noqa: BLE001
                    err = e
            self.events.put(("models", (None, err)))

        threading.Thread(target=job, daemon=True).start()

    def _toggle_keys(self) -> None:
        for e in self.key_entries:
            e.config(show="" if self.v_show.get() else "•")

    # ------------------------------------------------------------ 파일 관리
    def _add_files(self) -> None:
        paths = filedialog.askopenfilenames(title="SRT 선택", filetypes=[("SRT 자막", "*.srt"), ("모든 파일", "*.*")])
        for p in map(Path, paths):
            if p not in self.files:
                self.files.append(p)
                self.listbox.insert("end", str(p))

    def _remove_files(self) -> None:
        if self._busy():
            return
        for i in reversed(self.listbox.curselection()):
            self.listbox.delete(i)
            del self.files[i]

    def _clear_files(self) -> None:
        if self._busy():
            return
        self.listbox.delete(0, "end")
        self.files.clear()

    def _pick_outdir(self) -> None:
        d = filedialog.askdirectory(title="저장 폴더")
        if d:
            self.v_outdir.set(d)

    def _dst_for(self, src: Path) -> Path:
        out = default_output(src)
        d = self.v_outdir.get().strip()
        return Path(d) / out.name if d else out

    def _open_out(self) -> None:
        d = self.v_outdir.get().strip() or (str(self.files[0].parent) if self.files else "")
        if d and Path(d).is_dir():
            os.startfile(d)

    # ------------------------------------------------------------- 실행 제어
    def _busy(self) -> bool:
        return self.worker is not None and self.worker.is_alive()

    def _keys(self) -> list[str]:
        return store.clean_keys(v.get() for v in self.v_keys)

    def _settings(self) -> dict:
        cfg = store.load()
        keys = self._keys()
        try:
            cfg.update(batch=self.v_batch.get(), context=self.v_ctx.get(), temperature=self.v_temp.get())
        except tk.TclError:
            pass  # 잘못된 숫자는 이전 값을 유지
        cfg.update(api_keys=keys + [""] * (store.KEY_SLOTS - len(keys)), model=self.v_model.get(),
                   outdir=self.v_outdir.get(), description=self.txt_desc.get("1.0", "end").strip())
        return cfg

    def _save_keys(self) -> None:
        try:
            store.save(self._settings())
        except OSError as e:
            messagebox.showerror("저장 실패", str(e))
            return
        self.v_status.set(f"API 키 {len(self._keys())}개 저장됨")

    def _start(self) -> None:
        if self._busy():
            return
        keys = self._keys()
        if not keys:
            messagebox.showwarning("API 키", "Gemini API 키를 하나 이상 입력하세요.")
            return
        if not self.files:
            messagebox.showwarning("파일", "번역할 SRT 파일을 추가하세요.")
            return
        try:
            batch, ctx, temp = self.v_batch.get(), self.v_ctx.get(), self.v_temp.get()
        except tk.TclError:
            messagebox.showwarning("옵션", "Batch/컨텍스트/Temperature 값이 올바르지 않습니다.")
            return
        outdir = self.v_outdir.get().strip()
        if outdir:
            Path(outdir).mkdir(parents=True, exist_ok=True)
        try:
            store.save(self._settings())
        except OSError:
            pass
        try:
            self.translator = Translator(
                keys, self.v_model.get().strip(), max(1, batch), max(0, ctx),
                self.txt_desc.get("1.0", "end").strip(), temp, log=lambda m: self.events.put(("log", m)))
        except ImportError:
            messagebox.showerror("패키지 없음", "pip install google-genai 를 먼저 실행하세요.")
            return
        except Exception as e:  # noqa: BLE001
            messagebox.showerror("초기화 실패", str(e))
            return

        self.btn_start.config(state="disabled")
        self.btn_cancel.config(state="normal")
        self.bar_all.config(value=0)
        jobs = [(f, self._dst_for(f)) for f in self.files]
        self.worker = threading.Thread(target=self._work, args=(jobs, self.v_resume.get()), daemon=True)
        self.worker.start()

    def _cancel(self) -> None:
        if self.translator:
            self.translator.cancel.set()
            self.v_status.set("취소하는 중... (진행 중인 요청이 끝나면 멈춥니다)")
            self.btn_cancel.config(state="disabled")

    def _work(self, jobs: list[tuple[Path, Path]], resume: bool) -> None:
        tr = self.translator
        ok = 0
        put = self.events.put
        for n, (src, dst) in enumerate(jobs):
            put(("file", (n, len(jobs), src.name)))
            try:
                run(src, dst, tr, resume=resume, log=lambda m: put(("log", m)),
                    on_progress=lambda d, t, n=n: put(("progress", (n, len(jobs), d, t, tr.key_no))))
                ok += 1
                put(("log", f"✔ 완료: {dst}"))
            except Cancelled:
                put(("log", "■ 취소됨 (같은 파일을 다시 시작하면 이어서 번역합니다)"))
                break
            except Exception as e:  # noqa: BLE001
                put(("log", f"✘ 실패 [{src.name}]: {e}"))
        put(("finished", (ok, len(jobs))))

    # -------------------------------------------------------- 이벤트 처리
    def _poll(self) -> None:
        try:
            while True:
                kind, p = self.events.get_nowait()
                if kind == "log":
                    self._log(p)
                elif kind == "models":
                    names, err = p
                    self.btn_models.config(state="normal")
                    if names:
                        self.cmb_model.config(values=self._model_values(names))
                        self.v_status.set(f"모델 {len(names)}개 조회됨 (낮은 버전 → 최신)")
                    else:
                        self.v_status.set("모델 목록 조회 실패 — 기본 목록 사용")
                        self._log(f"모델 목록 조회 실패: {err}")
                elif kind == "file":
                    n, total, name = p
                    self._cur = f"[{n + 1}/{total}] {name}"
                    self.v_status.set(f"{self._cur} 번역 중")
                    self.bar_file.config(value=0)
                elif kind == "progress":
                    n, total, d, t, key_no = p
                    frac = d / t if t else 0
                    self.bar_file.config(value=frac * 100)
                    self.bar_all.config(value=(n + frac) / total * 100)
                    self.v_status.set(f"{self._cur} 번역 중 — {d}/{t}줄 (API 키 #{key_no})")
                elif kind == "finished":
                    ok, total = p
                    self.btn_start.config(state="normal")
                    self.btn_cancel.config(state="disabled")
                    self.v_status.set(f"끝 — {ok}/{total} 파일 완료")
                    if ok == total:
                        self.bar_all.config(value=100)
        except queue.Empty:
            pass
        self.after(100, self._poll)

    _cur = ""

    def _log(self, msg: str) -> None:
        self.log.config(state="normal")
        self.log.insert("end", msg + "\n")
        self.log.see("end")
        self.log.config(state="disabled")

    def _on_close(self) -> None:
        if self._busy():
            if not messagebox.askyesno("종료", "번역 중입니다. 종료할까요?\n(진행분은 저장되어 이어서 번역할 수 있습니다)"):
                return
            if self.translator:
                self.translator.cancel.set()
        self.destroy()


def main() -> None:
    App().mainloop()


if __name__ == "__main__":
    main()
