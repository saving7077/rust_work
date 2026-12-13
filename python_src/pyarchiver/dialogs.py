"""반디집 스타일 대화상자: 새 압축 / 압축 풀기 / 진행률 / 암호 설정.

모든 작업은 데몬 스레드에서 실행하고 Tk는 UI 스레드에서만 만진다 (워커 -> 큐 -> after 폴링).
"""
import os
import queue
import threading
import time
import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk

from . import archiver as A
from . import jobs

LEVELS_UI = [("1-빠른 압축", "fast"), ("2-일반 압축", "normal"), ("3-최대 압축", "max")]
CONFLICT_UI = [("덮어쓰기", "overwrite"), ("건너뛰기", "skip"), ("이름 변경", "rename")]
BOLD = ("Malgun Gothic", 9, "bold")


def fmt_size(n):
    """바이트 수를 '27.0 KB' 형태로. None이면 빈 문자열."""
    if n is None:
        return ""
    if n < 1024:
        return f"{n:,} B"
    n = float(n)
    for unit in ("KB", "MB", "GB", "TB"):
        n /= 1024
        if n < 1024 or unit == "TB":
            return f"{n:.1f} {unit}"


def fmt_time(sec):
    sec = int(sec)
    return f"{sec // 3600:02d}:{sec % 3600 // 60:02d}:{sec % 60:02d}"


def center(win, parent):
    win.update_idletasks()
    w, h = win.winfo_reqwidth(), win.winfo_reqheight()
    if parent is not None and parent.winfo_viewable():
        x = parent.winfo_rootx() + (parent.winfo_width() - w) // 2
        y = parent.winfo_rooty() + (parent.winfo_height() - h) // 2
    else:
        x = (win.winfo_screenwidth() - w) // 2
        y = (win.winfo_screenheight() - h) // 2
    win.geometry(f"+{max(x, 0)}+{max(y, 0)}")


def _modal(win, parent):
    """부모가 보이는 상태일 때만 transient 처리 (숨겨진 부모에 붙이면 창도 숨겨진다)."""
    if parent is not None and parent.winfo_viewable():
        win.transient(parent)
    center(win, parent)
    win.grab_set()


def folder_size(path):
    """파일이면 크기, 폴더면 하위 합계."""
    if os.path.isfile(path):
        try:
            return os.path.getsize(path)
        except OSError:
            return 0
    total = 0
    for cur, _d, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(cur, f))
            except OSError:
                pass
    return total


def ask_new_password(parent):
    """암호 + 확인 입력. 취소는 None, 비우고 확인하면 ''(암호 해제)."""
    win = tk.Toplevel(parent)
    win.title("암호 설정")
    win.resizable(False, False)
    out = {"v": None}
    f = ttk.Frame(win, padding=12)
    f.pack()
    p1, p2 = tk.StringVar(), tk.StringVar()
    show = tk.BooleanVar(value=False)
    ttk.Label(f, text="암호").grid(row=0, column=0, sticky="w", pady=3)
    e1 = ttk.Entry(f, textvariable=p1, show="*", width=28)
    e1.grid(row=0, column=1, padx=6)
    ttk.Label(f, text="암호 확인").grid(row=1, column=0, sticky="w", pady=3)
    e2 = ttk.Entry(f, textvariable=p2, show="*", width=28)
    e2.grid(row=1, column=1, padx=6)

    def toggle():
        e1.config(show="" if show.get() else "*")
        e2.config(show="" if show.get() else "*")
    ttk.Checkbutton(f, text="암호 표시", variable=show, command=toggle).grid(
        row=2, column=1, sticky="w")

    def ok():
        if p1.get() != p2.get():
            messagebox.showwarning("암호 설정", "암호가 서로 다릅니다.", parent=win)
            return
        out["v"] = p1.get()
        win.destroy()
    row = ttk.Frame(f)
    row.grid(row=3, column=0, columnspan=2, sticky="e", pady=(10, 0))
    ttk.Button(row, text="확인", width=9, command=ok).pack(side="left", padx=4)
    ttk.Button(row, text="취소", width=9, command=win.destroy).pack(side="left")
    win.bind("<Return>", lambda e: ok())
    win.bind("<Escape>", lambda e: win.destroy())
    _modal(win, parent)
    e1.focus_set()
    parent.wait_window(win)
    return out["v"]


class GreenBar(tk.Canvas):
    """반디집 진행률 표시줄처럼 초록색으로 채워지는 막대."""

    def __init__(self, parent):
        super().__init__(parent, height=24, bg="#e6e6e6", highlightthickness=1,
                         highlightbackground="#bcbcbc")
        self.frac = 0.0
        self.bind("<Configure>", lambda e: self._draw())

    def set(self, frac):
        self.frac = max(0.0, min(1.0, frac))
        self._draw()

    def _draw(self):
        self.delete("all")
        self.create_rectangle(0, 0, self.winfo_width() * self.frac, 24, fill="#06b025", width=0)


class ProgressDialog(tk.Toplevel):
    """작업 진행 창. work(on_file, on_all, cancel, ask_password) -> list[Result]를 스레드에서 실행."""

    def __init__(self, app, title, work, on_finish=None):
        super().__init__(app)
        self.app, self.work, self.on_finish = app, work, on_finish
        self.title(title)
        self.resizable(False, False)
        self.q = queue.Queue()
        self.cancel_ev = threading.Event()
        self.pause_ev = threading.Event()
        self.pw_reply = queue.Queue()
        self.all_i, self.all_n, self.file_frac = 0, 1, 0.0
        self.t0 = time.monotonic()
        self.done = False

        body = ttk.Frame(self, padding=12)
        body.pack(fill="both", expand=True)
        top = ttk.Frame(body)
        top.pack(fill="x")
        self.pct_all = ttk.Label(top, text="0%")
        self.pct_all.pack(side="left")
        self.time_lbl = ttk.Label(top, text="00:00:00 / 00:00:00")
        self.time_lbl.pack(side="right")
        self.bar_all = GreenBar(body)
        self.bar_all.pack(fill="x", pady=(2, 8), ipadx=200)
        self.pct_file = ttk.Label(body, text="0%")
        self.pct_file.pack(anchor="w")
        self.bar_file = GreenBar(body)
        self.bar_file.pack(fill="x", pady=(2, 4))
        self.name_lbl = ttk.Label(body, text=" ", width=70)
        self.name_lbl.pack(anchor="w", pady=(0, 8))

        row = ttk.Frame(body)
        row.pack(fill="x")
        self.open_folder = tk.BooleanVar(value=False)
        ttk.Checkbutton(row, text="완료 후 폴더 열기", variable=self.open_folder).pack(side="left")
        self.btn_stop = ttk.Button(row, text="중지", width=10, command=self.stop)
        self.btn_stop.pack(side="right")
        self.btn_pause = ttk.Button(row, text="일시 정지", width=10, command=self.toggle_pause)
        self.btn_pause.pack(side="right", padx=6)

        self.protocol("WM_DELETE_WINDOW", self.stop)
        _modal(self, app)
        threading.Thread(target=self._run, daemon=True).start()
        self.after(100, self._poll)

    # -- 워커 스레드 --
    def _run(self):
        try:
            results = self.work(self._on_file, self._on_all, self.cancel_ev, self._ask_password)
        except Exception as ex:  # noqa: BLE001
            jobs.log.exception("작업 오류")
            results = [jobs.Result(self.title(), False, A.friendly_error(ex))]
        self.q.put(("finish", results))

    def _on_file(self, done, total, name):
        while self.pause_ev.is_set() and not self.cancel_ev.is_set():
            time.sleep(0.1)  # 일시 정지: 다음 항목 처리 전에 대기
        self.q.put(("file", (done, total, name)))

    def _on_all(self, done, total, name):
        self.q.put(("all", (done, total, name)))

    def _ask_password(self, name, wrong):
        self.q.put(("password", (name, wrong)))
        return self.pw_reply.get()

    # -- UI 스레드 --
    def stop(self):
        self.cancel_ev.set()
        self.pause_ev.clear()

    def toggle_pause(self):
        if self.pause_ev.is_set():
            self.pause_ev.clear()
            self.btn_pause.config(text="일시 정지")
        else:
            self.pause_ev.set()
            self.btn_pause.config(text="계속")

    def _poll(self):
        if self.done:
            return
        try:
            while True:
                kind, p = self.q.get_nowait()
                if kind == "file":
                    d, t, name = p
                    self.file_frac = d / t if t else 0.0
                    if name:
                        self.name_lbl.config(text=name)
                elif kind == "all":
                    d, t, name = p
                    self.all_i, self.all_n, self.file_frac = d, max(t, 1), 0.0
                elif kind == "password":
                    name, wrong = p
                    msg = f"'{name}'의 암호를 입력하세요."
                    if wrong:
                        msg = "암호가 올바르지 않습니다.\n" + msg
                    self.pw_reply.put(simpledialog.askstring("암호 필요", msg, show="*",
                                                             parent=self) or None)
                elif kind == "finish":
                    self._finish(p)
                    return
        except queue.Empty:
            pass
        overall = min(1.0, (self.all_i + self.file_frac) / self.all_n)
        el = time.monotonic() - self.t0
        est = el / overall if overall > 0.02 else 0
        self.bar_all.set(overall)
        self.bar_file.set(self.file_frac)
        self.pct_all.config(text=f"{int(overall * 100)}%")
        self.pct_file.config(text=f"{int(self.file_frac * 100)}%")
        self.time_lbl.config(text=f"{fmt_time(el)} / {fmt_time(est)}")
        self.after(100, self._poll)

    def _finish(self, results):
        self.done = True
        ok = all(r.ok for r in results)
        cancelled = self.cancel_ev.is_set()
        if ok and self.open_folder.get():
            for r in results:
                target = r.output
                if target:
                    try:
                        os.startfile(os.path.dirname(target) if os.path.isfile(target) else target)
                    except OSError:
                        pass
                    break
        if not ok and not cancelled:
            messagebox.showwarning("Danzi ZIP", jobs.summarize(results), parent=self)
        self.grab_release()
        self.destroy()
        if self.on_finish:
            self.on_finish(results, cancelled)


class NewArchiveDialog(tk.Toplevel):
    """'새 압축' 대화상자 (반디집 'New Archive' 구성)."""

    def __init__(self, app, sources=()):
        super().__init__(app)
        self.app = app
        self.title("새 압축")
        self.resizable(False, False)
        self.sources, self.sizes = [], {}
        self.size_q = queue.Queue()
        self.name_edited = False
        self.password = None

        f = ttk.Frame(self, padding=(12, 10))
        f.pack(fill="both", expand=True)
        ttk.Label(f, text="압축할 파일 추가", font=BOLD).pack(anchor="w", pady=(0, 6))

        box = ttk.Frame(f)
        box.pack(fill="both", expand=True)
        self.tree = ttk.Treeview(box, columns=("name", "size", "path"), show="headings",
                                 height=9, selectmode="extended")
        for col, text, w, anchor in (("name", "이름", 220, "w"), ("size", "크기", 90, "e"),
                                     ("path", "폴더 경로", 330, "w")):
            self.tree.heading(col, text=text, anchor="w" if anchor == "w" else "e")
            self.tree.column(col, width=w, anchor=anchor)
        sb = ttk.Scrollbar(box, orient="vertical", command=self.tree.yview)
        self.tree.configure(yscrollcommand=sb.set)
        self.tree.pack(side="left", fill="both", expand=True)
        sb.pack(side="left", fill="y")
        self.tree.bind("<<TreeviewSelect>>", lambda e: self._sync_buttons())

        row = ttk.Frame(f)
        row.pack(fill="x", pady=6)
        self.total_lbl = ttk.Label(row, text="총 크기: 0 B")
        self.total_lbl.pack(side="left")
        self.btn_del = ttk.Button(row, text="삭제", width=10, command=self.remove_selected,
                                  state="disabled")
        self.btn_del.pack(side="right")
        self.btn_add = ttk.Button(row, text="추가...", width=10, command=self._add_menu)
        self.btn_add.pack(side="right", padx=6)
        self.add_menu = tk.Menu(self, tearoff=0)
        self.add_menu.add_command(label="파일 추가...", command=self.add_files)
        self.add_menu.add_command(label="폴더 추가...", command=self.add_folder)

        ttk.Separator(f).pack(fill="x", pady=6)
        ttk.Label(f, text="압축 설정", font=BOLD).pack(anchor="w", pady=(0, 6))
        g = ttk.Frame(f)
        g.pack(fill="x")
        g.columnconfigure(1, weight=1)

        ttk.Label(g, text="파일 이름").grid(row=0, column=0, sticky="w", pady=4)
        self.name_var = tk.StringVar()
        ent = ttk.Entry(g, textvariable=self.name_var)
        ent.grid(row=0, column=1, columnspan=2, sticky="ew", padx=(10, 8))
        ent.bind("<Key>", lambda e: setattr(self, "name_edited", True))
        ttk.Button(g, text="찾아보기...", width=11, command=self.browse).grid(row=0, column=3)

        ttk.Label(g, text="압축 형식").grid(row=1, column=0, sticky="w", pady=4)
        self.fmt = tk.StringVar(value="zip")
        cb = ttk.Combobox(g, textvariable=self.fmt, values=list(A.FORMATS), width=14,
                          state="readonly")
        cb.grid(row=1, column=1, sticky="w", padx=10)
        cb.bind("<<ComboboxSelected>>", lambda e: self._on_format())
        self.btn_pw = ttk.Button(g, text="암호 설정...", command=self.set_password)
        self.btn_pw.grid(row=1, column=2, sticky="w")

        ttk.Label(g, text="압축 수준").grid(row=2, column=0, sticky="w", pady=4)
        self.level = tk.StringVar(value=LEVELS_UI[1][0])
        ttk.Combobox(g, textvariable=self.level, values=[l for l, _ in LEVELS_UI], width=14,
                     state="readonly").grid(row=2, column=1, sticky="w", padx=10)

        # 추가 옵션 (토글)
        self.more = ttk.Frame(f)
        m = self.more
        self.test = tk.BooleanVar(value=False)
        self.delete_after = tk.BooleanVar(value=False)
        self.separate = tk.BooleanVar(value=False)
        ttk.Checkbutton(m, text="압축 후 테스트", variable=self.test).pack(side="left")
        ttk.Checkbutton(m, text="압축 후 원본 삭제", variable=self.delete_after).pack(
            side="left", padx=10)
        ttk.Checkbutton(m, text="각 파일/폴더 이름으로 압축", variable=self.separate).pack(
            side="left")
        self.more2 = ttk.Frame(f)
        ttk.Label(self.more2, text="같은 이름이 있을 때").pack(side="left")
        self.conflict = tk.StringVar(value=CONFLICT_UI[2][0])
        ttk.Combobox(self.more2, textvariable=self.conflict, values=[c for c, _ in CONFLICT_UI],
                     width=10, state="readonly").pack(side="left", padx=8)

        self.more.pack(fill="x", pady=(8, 2))
        self.more2.pack(fill="x", pady=(2, 2))
        ttk.Separator(f).pack(fill="x", pady=8)
        bottom = ttk.Frame(f)
        bottom.pack(fill="x")
        self.show_more = tk.BooleanVar(value=True)
        ttk.Checkbutton(bottom, text="추가 옵션", variable=self.show_more,
                        command=self._toggle_more).pack(side="left")
        ttk.Button(bottom, text="취소", width=10, command=self.destroy).pack(side="right")
        ttk.Button(bottom, text="시작", width=10, command=self.start).pack(side="right", padx=6)

        self.bind("<Escape>", lambda e: self.destroy())
        self.add_paths(sources)
        _modal(self, app)
        self.after(150, self._poll_sizes)

    # -- 목록 --
    def _add_menu(self):
        self.add_menu.tk_popup(self.btn_add.winfo_rootx(),
                               self.btn_add.winfo_rooty() + self.btn_add.winfo_height())

    def add_files(self):
        self.add_paths(filedialog.askopenfilenames(parent=self, title="파일 선택"))

    def add_folder(self):
        d = filedialog.askdirectory(parent=self, title="폴더 선택")
        if d:
            self.add_paths([d])

    def add_paths(self, paths):
        new = []
        for p in paths:
            p = os.path.abspath(p)
            if p not in self.sources:
                self.sources.append(p)
                new.append(p)
                self.tree.insert("", "end", iid=p, values=(os.path.basename(p) or p, "계산 중...",
                                                           p if os.path.isdir(p) else
                                                           os.path.dirname(p)))
        if new:
            threading.Thread(target=self._calc, args=(new,), daemon=True).start()
            if not self.name_edited:
                self._default_name()

    def _calc(self, paths):
        for p in paths:
            self.size_q.put((p, folder_size(p)))

    def _poll_sizes(self):
        try:
            while True:
                p, n = self.size_q.get_nowait()
                if p in self.sources:
                    self.sizes[p] = n
                    self.tree.set(p, "size", fmt_size(n))
        except queue.Empty:
            pass
        self.total_lbl.config(text=f"총 크기: {fmt_size(sum(self.sizes.values()))}")
        self.after(150, self._poll_sizes)

    def remove_selected(self):
        for iid in self.tree.selection():
            self.tree.delete(iid)
            self.sources.remove(iid)
            self.sizes.pop(iid, None)
        self._sync_buttons()

    def _sync_buttons(self):
        self.btn_del.config(state="normal" if self.tree.selection() else "disabled")

    # -- 설정 --
    def _strip_ext(self, name):
        low = name.lower()
        for ext in sorted(A.FORMATS.values(), key=len, reverse=True):
            if low.endswith(ext):
                return name[: -len(ext)]
        return name

    def _default_name(self):
        if not self.sources:
            return
        first = self.sources[0]
        base = os.path.basename(first.rstrip("\\/"))
        stem = base if os.path.isdir(first) else (os.path.splitext(base)[0] or base)
        if len(self.sources) > 1:
            stem = f"{stem} 외 {len(self.sources) - 1}개"
        self.name_var.set(os.path.join(os.path.dirname(first), stem + A.FORMATS[self.fmt.get()]))

    def _on_format(self):
        fmt = self.fmt.get()
        cur = self.name_var.get()
        if cur:
            self.name_var.set(self._strip_ext(cur) + A.FORMATS[fmt])
        can_pw = fmt in ("zip", "7z")
        self.btn_pw.config(state="normal" if can_pw else "disabled")
        if not can_pw:
            self.password = None
            self.btn_pw.config(text="암호 설정...")

    def set_password(self):
        pw = ask_new_password(self)
        if pw is None:
            return
        self.password = pw or None
        self.btn_pw.config(text="암호 설정됨 ✔" if self.password else "암호 설정...")

    def browse(self):
        fmt = self.fmt.get()
        path = filedialog.asksaveasfilename(
            parent=self, title="저장할 압축 파일", initialfile=os.path.basename(self.name_var.get()),
            initialdir=os.path.dirname(self.name_var.get()) or None,
            defaultextension=A.FORMATS[fmt], filetypes=[(f"{fmt} 파일", "*" + A.FORMATS[fmt])],
            confirmoverwrite=False)
        if path:
            self.name_edited = True
            self.name_var.set(os.path.normpath(path))

    def _toggle_more(self):
        for w in (self.more, self.more2):
            if self.show_more.get():
                w.pack(fill="x", pady=(2, 2), before=self._sep_before())
            else:
                w.pack_forget()

    def _sep_before(self):
        # 시작/취소 구분선 위에 다시 끼워 넣기 위한 기준 위젯
        return [w for w in self.winfo_children()[0].winfo_children()
                if isinstance(w, ttk.Separator)][-1]

    def start(self):
        if not self.sources:
            messagebox.showinfo("새 압축", "압축할 파일이나 폴더를 추가하세요.", parent=self)
            return
        dest = self.name_var.get().strip()
        if not dest:
            messagebox.showinfo("새 압축", "파일 이름을 입력하세요.", parent=self)
            return
        if not os.path.dirname(dest):
            dest = os.path.join(os.path.dirname(self.sources[0]), dest)
        if self.delete_after.get() and not messagebox.askyesno(
                "새 압축", "압축이 끝나면 원본 파일/폴더가 삭제됩니다.\n계속하시겠습니까?",
                icon="warning", parent=self):
            return
        opt = jobs.Options(
            fmt=self.fmt.get(), level=dict(LEVELS_UI)[self.level.get()],
            password=self.password, conflict=dict(CONFLICT_UI)[self.conflict.get()],
            separate=self.separate.get())
        sources = list(self.sources)
        self.destroy()
        self.app.start_compress(sources, os.path.abspath(dest), opt, self.test.get(),
                                self.delete_after.get())


class ExtractDialog(tk.Toplevel):
    """'압축 풀기' 대화상자: 풀 위치, 같은 이름 처리, 암호, 선택 항목만 풀기."""

    def __init__(self, app, archive, selected=None, password=None):
        super().__init__(app)
        self.app, self.archive, self.selected = app, archive, selected
        self.title("압축 풀기")
        self.resizable(False, False)
        f = ttk.Frame(self, padding=12)
        f.pack(fill="both", expand=True)
        ttk.Label(f, text=os.path.basename(archive), font=BOLD).pack(anchor="w")
        ttk.Label(f, text="풀 위치").pack(anchor="w", pady=(10, 2))
        row = ttk.Frame(f)
        row.pack(fill="x")
        self.path_var = tk.StringVar()
        self.ent = ttk.Entry(row, textvariable=self.path_var, width=58)
        self.ent.pack(side="left", fill="x", expand=True)
        self.ent.bind("<Key>", lambda e: self.where.set("custom"))
        ttk.Button(row, text="찾아보기...", command=self.browse).pack(side="left", padx=(8, 0))

        self.where = tk.StringVar(value="folder")
        for text, val in (("압축 파일 이름의 폴더에 풀기", "folder"),
                          ("현재 폴더(압축 파일이 있는 곳)에 풀기", "here"),
                          ("지정한 폴더에 풀기", "custom")):
            ttk.Radiobutton(f, text=text, variable=self.where, value=val,
                            command=self._sync_path).pack(anchor="w", pady=1)
        self._sync_path()

        g = ttk.Frame(f)
        g.pack(fill="x", pady=(10, 0))
        ttk.Label(g, text="같은 이름이 있을 때").grid(row=0, column=0, sticky="w", pady=3)
        self.conflict = tk.StringVar(value=CONFLICT_UI[2][0])
        ttk.Combobox(g, textvariable=self.conflict, values=[c for c, _ in CONFLICT_UI],
                     width=10, state="readonly").grid(row=0, column=1, padx=8, sticky="w")
        ttk.Label(g, text="암호(필요한 경우)").grid(row=1, column=0, sticky="w", pady=3)
        self.pw = tk.StringVar(value=password or "")
        ttk.Entry(g, textvariable=self.pw, show="*", width=22).grid(row=1, column=1, padx=8,
                                                                    sticky="w")
        self.only = tk.BooleanVar(value=bool(selected))
        if selected:
            ttk.Checkbutton(f, text=f"선택한 항목만 풀기 ({len(selected)}개)",
                            variable=self.only).pack(anchor="w", pady=(8, 0))

        btn = ttk.Frame(f)
        btn.pack(fill="x", pady=(12, 0))
        ttk.Button(btn, text="취소", width=10, command=self.destroy).pack(side="right")
        ttk.Button(btn, text="확인", width=10, command=self.start).pack(side="right", padx=6)
        self.bind("<Return>", lambda e: self.start())
        self.bind("<Escape>", lambda e: self.destroy())
        _modal(self, app)

    def _sync_path(self):
        w = self.where.get()
        if w == "folder":
            self.path_var.set(A.archive_stem(self.archive))
        elif w == "here":
            self.path_var.set(os.path.dirname(os.path.abspath(self.archive)))

    def browse(self):
        d = filedialog.askdirectory(parent=self, title="풀 위치 선택",
                                    initialdir=os.path.dirname(self.archive))
        if d:
            self.where.set("custom")
            self.path_var.set(os.path.normpath(d))

    def start(self):
        w = self.where.get()
        out = self.path_var.get().strip()
        if not out:
            messagebox.showinfo("압축 풀기", "풀 위치를 입력하세요.", parent=self)
            return
        opt = jobs.Options(password=self.pw.get() or None,
                           conflict=dict(CONFLICT_UI)[self.conflict.get()])
        only = list(self.selected) if self.selected and self.only.get() else None
        self.destroy()
        self.app.start_extract(self.archive, out, opt, only)
