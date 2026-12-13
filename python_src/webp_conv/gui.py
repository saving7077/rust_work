"""WEBP → PNG/JPEG 변환기 GUI (레이아웃: ref/convert.png).

스레딩: 변환은 데몬 스레드에서 하고 Tk 는 건드리지 않는다. 스레드는 (kind, payload)
튜플을 App.events 에 넣고, App.poll_events 가 100ms 마다 UI 스레드에서 처리한다.
"""
import os
import queue
import sys
import sys
import threading
import time
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox, ttk

from . import sound
from .converter import FORMATS, collect_webp, convert_one

BG = "white"
ACCENT = "#7b6cf6"
ACCENT_ACTIVE = "#6556e0"
FONT = ("Malgun Gothic", 9)


def default_out(fmt):
    """~/Downloads/png_1 처럼 아직 없는 폴더 이름을 고른다."""
    base = Path.home() / "Downloads"
    n = 1
    while (base / f"{fmt.lower()}_{n}").exists():
        n += 1
    return str(base / f"{fmt.lower()}_{n}")


def _btn(parent, text, command, **kw):
    return tk.Button(
        parent, text=text, command=command, bg=ACCENT, fg="white",
        activebackground=ACCENT_ACTIVE, activeforeground="white",
        relief="flat", bd=0, cursor="hand2", font=FONT, **kw,
    )


class App(tk.Tk):
    def __init__(self):
        super().__init__()
        self.title("WebP Image Converter")
        # PyInstaller 번들은 sys._MEIPASS, 소스 실행은 프로젝트 루트에서 webp_conv.ico 를 찾는다.
        base = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent.parent))
        try:
            self.iconbitmap(default=str(base / "webp_conv.ico"))
        except tk.TclError:
            pass
        self.configure(bg=BG)
        self.geometry("1000x630")
        self.minsize(800, 400)

        self.files = []          # 변환 대기 파일 (Path)
        self.events = queue.Queue()
        self.running = False
        self.done = False
        self.out_auto = True     # 저장 경로를 사용자가 바꾸지 않았으면 형식에 따라 갱신
        self.v_fmt = tk.StringVar(value="PNG")
        self.v_out = tk.StringVar(value=default_out("PNG"))
        self.v_quality = tk.IntVar(value=100)
        self.v_auto_open = tk.BooleanVar(value=True)

        self._build()
        self.after(100, self.poll_events)

    # ---------- UI ----------
    def _build(self):
        top = tk.Frame(self, bg=BG)
        top.pack(fill="x", padx=24, pady=(14, 8))

        self.b_convert = tk.Button(
            top, text="⧉ CONVERT", command=self.start, bg=ACCENT, fg="white",
            activebackground=ACCENT_ACTIVE, activeforeground="white", relief="flat",
            bd=0, cursor="hand2", font=("Malgun Gothic", 12, "bold"), width=11, height=2,
        )
        self.b_convert.pack(side="left")
        self.b_image = _btn(top, "Add Image", self.pick_files, width=10, height=2)
        self.b_folder = _btn(top, "Add Folder", self.pick_folder, width=10, height=2)
        self.b_clear = _btn(top, "Clear List", self.reset, width=10, height=2)
        self.b_image.pack(side="left", padx=(8, 0))
        self.b_folder.pack(side="left", padx=(4, 0))
        self.b_clear.pack(side="left", padx=(4, 0))

        tk.Label(top, text="Convert Format", bg=BG, font=FONT).pack(side="left", padx=(28, 6))
        self.cb_fmt = ttk.Combobox(
            top, textvariable=self.v_fmt, values=list(FORMATS), state="readonly", width=7
        )
        self.cb_fmt.pack(side="left")
        self.cb_fmt.bind("<<ComboboxSelected>>", self._on_fmt)

        tk.Label(top, text="Image Quality", bg=BG, font=FONT).pack(side="left", padx=(28, 6))
        q = tk.Frame(top, bg=BG)
        q.pack(side="left")
        self.lbl_q = tk.Label(q, text="100", bg=BG, font=FONT)
        self.lbl_q.pack()
        self.scale = tk.Scale(
            q, from_=1, to=100, orient="horizontal", variable=self.v_quality, showvalue=False,
            length=120, sliderlength=18, width=14, bg=BG, highlightthickness=0,
            command=lambda v: self.lbl_q.configure(text=str(int(float(v)))),
        )
        self.scale.pack()

        # 변환 전 → 변환 후 목록 (진행 상황이 행마다 실시간으로 갱신됨)
        mid = tk.Frame(self, bg=BG)
        mid.pack(fill="both", expand=True, padx=20, pady=4)
        style = ttk.Style(self)
        style.configure("Treeview.Heading", font=("Malgun Gothic", 10, "bold"))
        style.configure("Treeview", font=FONT, rowheight=24)
        self.tree = ttk.Treeview(mid, columns=("before", "arrow", "after"), show="headings")
        self.tree.heading("before", text="Before image conversion")
        self.tree.heading("arrow", text="➔")
        self.tree.heading("after", text="After image conversion")
        self.tree.column("before", width=430, anchor="w")
        self.tree.column("arrow", width=40, anchor="center", stretch=False)
        self.tree.column("after", width=430, anchor="w")
        self.tree.tag_configure("run", foreground="#d98200")
        self.tree.tag_configure("ok", foreground="#1f8a3b")
        self.tree.tag_configure("fail", foreground="#c62828")
        sb = ttk.Scrollbar(mid, command=self.tree.yview)
        self.tree.configure(yscrollcommand=sb.set)
        self.tree.pack(side="left", fill="both", expand=True)
        sb.pack(side="left", fill="y")

        bot = tk.Frame(self, bg=BG)
        bot.pack(fill="x", padx=24, pady=(8, 14))
        tk.Label(bot, text="Output Path:", bg=BG, font=FONT).pack(side="left")
        self.ent_out = tk.Entry(bot, textvariable=self.v_out, relief="solid", bd=1)
        self.ent_out.pack(side="left", fill="x", expand=True, padx=8, ipady=2)
        self.ent_out.bind("<Key>", lambda e: setattr(self, "out_auto", False))
        self.b_out = _btn(bot, "Change", self.pick_out, width=9)
        self.b_open = _btn(bot, "Open", self.open_out, width=7)
        self.b_out.pack(side="left", padx=(0, 4))
        self.b_open.pack(side="left")
        tk.Checkbutton(
            bot, text="Automatically open folder after conversion",
            variable=self.v_auto_open, bg=BG, activebackground=BG, font=FONT,
        ).pack(side="left", padx=(8, 0))

    def _on_fmt(self, _e=None):
        if self.out_auto:
            self.v_out.set(default_out(self.v_fmt.get()))

    # ---------- 선택 ----------
    def _add_files(self, files):
        have = set(self.files)
        for p in files:
            if p in have:
                continue
            self.files.append(p)
            self.tree.insert("", "end", values=(str(p), "➔", ""))
        self.done = False
        self.b_convert.configure(state="normal")

    def pick_folder(self):
        d = filedialog.askdirectory(title="Select folder with WebP files")
        if not d:
            return
        files = collect_webp(d)
        if not files:
            messagebox.showinfo("알림", "선택한 폴더에 webp 파일이 없습니다.")
            return
        self._add_files(files)

    def pick_files(self):
        fs = filedialog.askopenfilenames(title="Select WebP images", filetypes=[("WEBP", "*.webp")])
        if fs:
            self._add_files([Path(f) for f in fs])

    def pick_out(self):
        init = self.v_out.get().strip()
        d = filedialog.askdirectory(
            title="Output folder",
            initialdir=init if init and Path(init).is_dir() else None,
        )
        if d:
            self.out_auto = False
            self.v_out.set(os.path.normpath(d))

    def open_out(self):
        out = self.v_out.get().strip()
        if out and Path(out).is_dir():
            os.startfile(out)
        else:
            messagebox.showinfo("알림", "저장 폴더가 아직 없습니다. 변환하면 만들어집니다.")

    # ---------- 변환 ----------
    def _lock(self, locked):
        state = "disabled" if locked else "normal"
        for b in (self.b_image, self.b_folder, self.b_out, self.b_clear, self.b_convert):
            b.configure(state=state)
        self.cb_fmt.configure(state="disabled" if locked else "readonly")

    def start(self):
        if self.running or self.done:
            return
        if not self.files:
            messagebox.showinfo("알림", "먼저 폴더 또는 파일을 추가하세요.")
            return
        out = self.v_out.get().strip()
        if not out:
            messagebox.showinfo("알림", "저장 폴더를 지정하세요.")
            return
        self.running = True
        self._lock(True)
        for iid in self.tree.get_children():
            self.tree.set(iid, "after", "")
            self.tree.item(iid, tags=())
        threading.Thread(
            target=self._worker,
            args=(list(self.files), out, self.v_fmt.get(), self.v_quality.get()),
            daemon=True,
        ).start()

    def _worker(self, files, out, fmt, quality):
        ok = fail = 0
        for i, src in enumerate(files):
            self.events.put(("start", (i, src)))
            time.sleep(0.15)  # 진행 상황이 눈에 보이도록 잠깐 대기
            try:
                dst = convert_one(src, out, fmt, quality)
                self.events.put(("done", (i, src, dst)))
                ok += 1
            except Exception as e:  # noqa: BLE001 - 한 파일 실패가 전체를 막지 않게
                self.events.put(("fail", (i, src, str(e))))
                fail += 1
        self.events.put(("finish", (ok, fail)))

    def _set_row(self, i, text, tag):
        iid = self.tree.get_children()[i]
        self.tree.set(iid, "after", text)
        self.tree.item(iid, tags=(tag,))
        self.tree.see(iid)

    def poll_events(self):
        try:
            while True:
                kind, p = self.events.get_nowait()
                if kind == "start":
                    i, src = p
                    self._set_row(i, "Converting...", "run")
                    self.title(f"WebP Image Converter - {i + 1}/{len(self.files)}")
                elif kind == "done":
                    i, src, dst = p
                    self._set_row(i, str(dst), "ok")
                elif kind == "fail":
                    i, src, msg = p
                    self._set_row(i, f"Failed ({msg})", "fail")
                elif kind == "finish":
                    ok, fail = p
                    self.running = False
                    self.done = True
                    self._lock(False)
                    self.b_convert.configure(state="disabled")  # Clear List 후 다시 시작
                    self.title(f"WebP Image Converter - done: {ok} ok, {fail} failed")
                    sound.play_done()
                    if self.v_auto_open.get() and ok:
                        self.open_out()
        except queue.Empty:
            pass
        self.after(100, self.poll_events)

    def reset(self):
        if self.running:
            return
        self.files = []
        self.done = False
        self.tree.delete(*self.tree.get_children())
        self.title("WebP Image Converter")
        self.b_convert.configure(state="normal")
