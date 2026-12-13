"""Tkinter GUI for the TVer downloader."""
import os
import queue
import subprocess
import sys
import threading
import tkinter as tk
import urllib.request
from pathlib import Path
from tkinter import filedialog, messagebox, simpledialog, ttk

from . import store
from .downloader import DownloadCancelled, download
from .urls import parse_episode_id

PLACEHOLDER = "TVer 영상 URL 붙여넣기"
FONT = ("Malgun Gothic", 9)
FONT_B = ("Malgun Gothic", 10, "bold")
BG = "#f4f6fa"
ACCENT = "#0a6fd8"

# state -> (label, side-bar color)
STATES = {
    "queued": ("대기 중", "#9aa5b8"),
    "running": ("다운로드 중", ACCENT),
    "done": ("완료", "#a99bd0"),
    "failed": ("실패", "#d04040"),
    "cancelled": ("취소됨", "#a03040"),
}
FINISHED = ("done", "failed", "cancelled")


class Item:
    """One row in the download list plus its worker state."""

    def __init__(self, app, url):
        self.app, self.url = app, url
        self.title, self.duration, self.path = "제목 로딩 중...", "", None
        self.state, self.percent = "queued", 0.0
        self.selected = False
        self.cancel = threading.Event()

        self.frame = tk.Frame(app.list_inner, bg="white", highlightthickness=1, highlightbackground="#dde2ec")
        self.bar = tk.Frame(self.frame, width=4)
        self.bar.pack(side="left", fill="y")
        tk.Frame(self.frame, width=160, height=70, bg="#f1f3f7").pack(side="left", padx=12, pady=10)  # thumbnail slot
        body = tk.Frame(self.frame, bg="white")
        body.pack(side="left", fill="both", expand=True, padx=(0, 12), pady=10)

        top = tk.Frame(body, bg="white")
        top.pack(fill="x")
        self.pct_lbl = tk.Label(top, text="0%", bg="white", font=("Consolas", 9))
        self.pct_lbl.pack(side="right")
        self.title_lbl = tk.Label(top, text=self.title, bg="white", font=FONT_B, anchor="w")
        self.title_lbl.pack(side="left", fill="x", expand=True)
        self.progress = ttk.Progressbar(body, maximum=100, style="Item.Horizontal.TProgressbar")
        self.progress.pack(fill="x", pady=6)

        bottom = tk.Frame(body, bg="white")
        bottom.pack(fill="x")
        self.state_lbl = tk.Label(bottom, bg="white", font=FONT, fg="#555")
        self.state_lbl.pack(side="left")
        self.open_btn = tk.Button(bottom, text="📂", relief="flat", bg="white", command=self.open_folder)
        self.open_btn.pack(side="right")
        self.play_btn = tk.Button(bottom, text="▶", relief="flat", bg="white", command=self.play)
        self.play_btn.pack(side="right")
        self.dur_lbl = tk.Label(bottom, bg="white", font=FONT, fg="#555")
        self.dur_lbl.pack(side="right", padx=8)

        for w in self._walk(self.frame):
            w.bind("<Button-1>", lambda e: self.toggle_select(), add="+")
            w.bind("<Button-3>", self.menu)
        self.frame.pack(fill="x", padx=8, pady=5)
        self.refresh()

    @staticmethod
    def _walk(w):
        yield w
        for c in w.winfo_children():
            yield from Item._walk(c)

    def refresh(self):
        label, color = STATES[self.state]
        self.bar.config(bg=color)
        self.state_lbl.config(text=label)
        self.title_lbl.config(text=self.title)
        self.dur_lbl.config(text=self.duration)
        self.progress["value"] = self.percent
        self.pct_lbl.config(text=f"{self.percent:.0f}%")
        bg = "#e4e0ee" if self.selected else "white"
        for w in self._walk(self.frame):
            if isinstance(w, (tk.Frame, tk.Label, tk.Button)) and w is not self.bar and w.cget("bg") in ("white", "#e4e0ee"):
                w.config(bg=bg)

    def toggle_select(self):
        self.selected = not self.selected
        self.refresh()

    def menu(self, event):
        m = tk.Menu(self.frame, tearoff=0)
        m.add_command(label="즐겨찾기에 추가", command=lambda: self.app.add_favorite(self))
        m.add_command(label="URL 복사", command=lambda: (self.app.clipboard_clear(), self.app.clipboard_append(self.url)))
        m.tk_popup(event.x_root, event.y_root)

    def play(self):
        if self.path and Path(self.path).exists():
            os.startfile(self.path)

    def open_folder(self):
        if self.path and Path(self.path).exists():
            subprocess.Popen(["explorer", "/select,", str(Path(self.path))])
        else:
            os.startfile(self.app.data["settings"]["folder"])


class App(tk.Tk):
    def __init__(self):
        super().__init__()
        self.title("티버 다운로더")
        self.geometry("1120x720")
        self.minsize(900, 560)
        self.configure(bg="white")
        self.data = store.load()
        self.items: list[Item] = []
        self.events: queue.Queue = queue.Queue()
        self.last_clip = ""
        self.topmost = False

        style = ttk.Style(self)
        style.theme_use("clam")
        style.configure("Item.Horizontal.TProgressbar", troughcolor="#e8e8ee", background="#a99bd0", thickness=5, borderwidth=0)
        style.configure("Accent.TButton", background=ACCENT, foreground="white", font=FONT_B)
        style.map("Accent.TButton", background=[("active", "#085cb5")])
        style.configure("TButton", font=FONT)
        style.configure("TNotebook.Tab", font=FONT, padding=(18, 6))

        self._build_header()
        self._build_input()
        self._build_tabs()
        self.log("환경 설정 완료.")
        self.check_ip()
        self.after(100, self.poll_events)
        self.after(1000, self.poll_clipboard)
        self.protocol("WM_DELETE_WINDOW", self.on_close)

    # ---- layout -----------------------------------------------------
    def _build_header(self):
        h = tk.Frame(self, bg="white")
        h.pack(fill="x", padx=16, pady=(10, 4))
        tk.Label(h, text="티버", fg="#13a5c9", bg="white", font=("Malgun Gothic", 14, "bold")).pack(side="left")
        tk.Label(h, text=" 다운로더", bg="white", font=("Malgun Gothic", 14, "bold")).pack(side="left")
        for text, cmd in (("ⓘ", self.show_info), ("📌", self.toggle_topmost), ("⚙", self.open_settings)):
            tk.Button(h, text=text, relief="flat", bg="white", font=("Segoe UI Symbol", 12), command=cmd).pack(side="right", padx=2)

    def _build_input(self):
        row = tk.Frame(self, bg="white")
        row.pack(fill="x", padx=16, pady=6)
        self.url_var = tk.StringVar()
        self.entry = tk.Entry(row, textvariable=self.url_var, font=("Malgun Gothic", 10), relief="solid", bd=1, fg="#999")
        self.entry.insert(0, PLACEHOLDER)
        self.entry.bind("<FocusIn>", self._clear_placeholder)
        self.entry.bind("<FocusOut>", self._restore_placeholder)
        self.entry.bind("<Return>", lambda e: self.add_from_entry())
        self.entry.pack(side="left", fill="x", expand=True, ipady=8)
        ttk.Button(row, text="⊞ 다중 추가", command=self.multi_add).pack(side="left", padx=(10, 6), ipady=6)
        ttk.Button(row, text="⭳ 다운로드", style="Accent.TButton", command=self.add_from_entry).pack(side="left", ipady=6)

    def _build_tabs(self):
        self.nb = ttk.Notebook(self)
        self.nb.pack(fill="both", expand=True, padx=16, pady=(6, 14))

        # download tab: list on the left, log on the right
        tab = tk.Frame(self.nb, bg="white")
        self.nb.add(tab, text="⭳ 다운로드")
        bar = tk.Frame(tab, bg="white")
        bar.pack(fill="x", pady=8)
        tk.Label(bar, text="다운로드 목록", bg="white", font=FONT_B).pack(side="left")
        self.count_lbl = tk.Label(bar, bg="white", fg="#666", font=FONT)
        self.count_lbl.pack(side="left", padx=8)
        ttk.Button(bar, text="완료 항목 삭제", command=self.remove_finished).pack(side="right", padx=4)
        ttk.Button(bar, text="선택 항목 취소", command=self.cancel_selected).pack(side="right", padx=4)

        panes = ttk.PanedWindow(tab, orient="horizontal")
        panes.pack(fill="both", expand=True)

        left = tk.Frame(panes, bg=BG, highlightthickness=1, highlightbackground="#dde2ec")
        canvas = tk.Canvas(left, bg=BG, highlightthickness=0)
        sb = ttk.Scrollbar(left, orient="vertical", command=canvas.yview)
        canvas.configure(yscrollcommand=sb.set)
        sb.pack(side="right", fill="y")
        canvas.pack(side="left", fill="both", expand=True)
        self.list_inner = tk.Frame(canvas, bg=BG)
        win = canvas.create_window((0, 0), window=self.list_inner, anchor="nw")
        self.list_inner.bind("<Configure>", lambda e: canvas.configure(scrollregion=canvas.bbox("all")))
        canvas.bind("<Configure>", lambda e: canvas.itemconfig(win, width=e.width))
        canvas.bind_all("<MouseWheel>", lambda e: canvas.yview_scroll(-int(e.delta / 120), "units"))
        panes.add(left, weight=3)

        right = tk.Frame(panes, bg=BG, highlightthickness=1, highlightbackground="#dde2ec")
        lbar = tk.Frame(right, bg=BG)
        lbar.pack(fill="x", padx=8, pady=6)
        tk.Label(lbar, text="로그", bg=BG, font=FONT_B).pack(side="left")
        ttk.Button(lbar, text="지우기", command=lambda: self.log_box.config(state="normal") or self.log_box.delete("1.0", "end") or self.log_box.config(state="disabled")).pack(side="right", padx=2)
        ttk.Button(lbar, text="도구 업데이트", command=self.update_tool).pack(side="right", padx=2)
        self.log_box = tk.Text(right, bg=BG, relief="flat", wrap="word", font=FONT, state="disabled", width=44)
        self.log_box.pack(fill="both", expand=True, padx=8, pady=(0, 8))
        panes.add(right, weight=2)

        # history tab
        self.hist_tree = self._make_tree(("title", "path"), ("제목", "저장 위치"), "기록")
        self.hist_tree.bind("<Double-1>", self._open_history)
        # favorites tab
        self.fav_tree = self._make_tree(("title", "url"), ("제목", "URL"), "☆ 즐겨찾기")
        self.fav_tree.bind("<Double-1>", self._queue_favorite)
        fav_menu = tk.Menu(self, tearoff=0)
        fav_menu.add_command(label="삭제", command=self.remove_favorite)
        self.fav_tree.bind("<Button-3>", lambda e: fav_menu.tk_popup(e.x_root, e.y_root))
        self.reload_trees()

    def _make_tree(self, cols, heads, tab_text):
        tab = tk.Frame(self.nb, bg="white")
        self.nb.add(tab, text=tab_text)
        tree = ttk.Treeview(tab, columns=cols, show="headings")
        for c, h in zip(cols, heads):
            tree.heading(c, text=h)
            tree.column(c, width=300)
        tree.pack(fill="both", expand=True, pady=8)
        return tree

    def reload_trees(self):
        self.hist_tree.delete(*self.hist_tree.get_children())
        for h in reversed(self.data["history"]):
            self.hist_tree.insert("", "end", values=(h["title"], h["path"]))
        self.fav_tree.delete(*self.fav_tree.get_children())
        for f in self.data["favorites"]:
            self.fav_tree.insert("", "end", values=(f["title"], f["url"]))

    # ---- input handling ---------------------------------------------
    def _clear_placeholder(self, _=None):
        if self.entry.get() == PLACEHOLDER:
            self.entry.delete(0, "end")
            self.entry.config(fg="black")

    def _restore_placeholder(self, _=None):
        if not self.entry.get():
            self.entry.insert(0, PLACEHOLDER)
            self.entry.config(fg="#999")

    def add_from_entry(self):
        text = self.entry.get().strip()
        if text and text != PLACEHOLDER:
            self.add_urls([text])
            self.entry.delete(0, "end")
            self._restore_placeholder()

    def multi_add(self):
        dlg = tk.Toplevel(self)
        dlg.title("다중 추가")
        dlg.geometry("560x340")
        dlg.transient(self)
        tk.Label(dlg, text="URL을 한 줄에 하나씩 입력하세요", font=FONT).pack(anchor="w", padx=12, pady=8)
        box = tk.Text(dlg, font=FONT)
        box.pack(fill="both", expand=True, padx=12)
        try:
            box.insert("1.0", self.clipboard_get())
        except tk.TclError:
            pass

        def ok():
            self.add_urls(box.get("1.0", "end").split())
            dlg.destroy()
        ttk.Button(dlg, text="추가", style="Accent.TButton", command=ok).pack(pady=10)

    def add_urls(self, urls):
        for url in urls:
            try:
                parse_episode_id(url)
            except ValueError:
                self.log(f"[오류] TVer 에피소드 URL이 아닙니다: {url}")
                continue
            if any(i.url == url and i.state in ("queued", "running") for i in self.items):
                self.log(f"[대기열] 이미 추가된 주소입니다: {url}")
                continue
            self.items.append(Item(self, url))
            self.log(f"[대기열] 추가됨: {url}")
        self.pump()

    # ---- queue / workers --------------------------------------------
    def pump(self):
        running = sum(i.state == "running" for i in self.items)
        limit = int(self.data["settings"]["max_concurrent"])
        for item in self.items:
            if running >= limit:
                break
            if item.state == "queued":
                item.state = "running"
                item.refresh()
                running += 1
                self.log(f"──── 다운로드 시작 ────\n{item.url}")
                threading.Thread(target=self.worker, args=(item,), daemon=True).start()
        self.update_count()

    def worker(self, item: Item):
        post = self.events.put
        try:
            path = download(
                item.url,
                Path(self.data["settings"]["folder"]),
                self.data["settings"]["quality"],
                on_info=lambda info: post(("info", item, info)),
                on_progress=lambda p: post(("progress", item, p)),
                cancel=item.cancel,
                on_message=lambda m: post(("log", item, m)),
            )
            post(("done", item, str(path)))
        except DownloadCancelled:
            post(("cancelled", item, None))
        except Exception as e:
            post(("failed", item, str(e)))

    def poll_events(self):
        try:
            while True:
                kind, item, payload = self.events.get_nowait()
                if kind == "info":
                    item.title = payload.get("title") or item.title
                    secs = payload.get("duration")
                    item.duration = f"{round(secs / 60)}분" if secs else ""
                elif kind == "progress":
                    item.percent = payload
                elif kind == "log":
                    self.log(f"[자막] {payload}")
                elif kind == "done":
                    item.state, item.percent, item.path = "done", 100.0, payload
                    self.data["history"].append({"title": item.title, "url": item.url, "path": payload})
                    store.save(self.data)
                    self.reload_trees()
                    self.log(f"[성공] 다운로드 완료: {payload}")
                elif kind == "cancelled":
                    item.state = "cancelled"
                    self.log(f"[취소] {item.url}")
                elif kind == "failed":
                    item.state = "failed"
                    self.log(f"[실패] {item.url}\n{payload}")
                if kind != "progress":
                    item.refresh()
                    self.pump()
                else:
                    item.refresh()
        except queue.Empty:
            pass
        self.after(100, self.poll_events)

    def cancel_selected(self):
        for i in self.items:
            if i.selected and i.state in ("queued", "running"):
                i.cancel.set()
                if i.state == "queued":
                    i.state = "cancelled"
                    i.refresh()
        self.update_count()

    def remove_finished(self):
        for i in [i for i in self.items if i.state in FINISHED]:
            i.frame.destroy()
            self.items.remove(i)
        self.update_count()

    def update_count(self):
        q = sum(i.state == "queued" for i in self.items)
        r = sum(i.state == "running" for i in self.items)
        self.count_lbl.config(text=f"{q} 대기 / {r} 진행")

    # ---- favorites / history ----------------------------------------
    def add_favorite(self, item: Item):
        if not any(f["url"] == item.url for f in self.data["favorites"]):
            self.data["favorites"].append({"title": item.title, "url": item.url})
            store.save(self.data)
            self.reload_trees()
            self.log(f"[즐겨찾기] 추가됨: {item.title}")

    def remove_favorite(self):
        for sel in self.fav_tree.selection():
            url = self.fav_tree.item(sel, "values")[1]
            self.data["favorites"] = [f for f in self.data["favorites"] if f["url"] != url]
        store.save(self.data)
        self.reload_trees()

    def _queue_favorite(self, _):
        sel = self.fav_tree.selection()
        if sel:
            self.add_urls([self.fav_tree.item(sel[0], "values")[1]])
            self.nb.select(0)

    def _open_history(self, _):
        sel = self.hist_tree.selection()
        if sel:
            path = Path(self.hist_tree.item(sel[0], "values")[1])
            if path.exists():
                subprocess.Popen(["explorer", "/select,", str(path)])

    # ---- misc -------------------------------------------------------
    def log(self, msg):
        self.log_box.config(state="normal")
        self.log_box.insert("end", msg + "\n")
        self.log_box.see("end")
        self.log_box.config(state="disabled")

    def poll_clipboard(self):
        try:
            clip = self.clipboard_get().strip()
        except tk.TclError:
            clip = ""
        if clip != self.last_clip:
            self.last_clip = clip
            try:
                parse_episode_id(clip)
            except ValueError:
                pass
            else:
                if self.focus_get() is not self.entry:
                    self.entry.delete(0, "end")
                    self.entry.insert(0, clip)
                    self.entry.config(fg="black")
                    self.log(f"[클립보드] 주소를 입력창에 넣었습니다: {clip}")
        self.after(1000, self.poll_clipboard)

    def check_ip(self):
        def run():
            try:
                with urllib.request.urlopen("https://ipapi.co/country/", timeout=5) as r:
                    country = r.read().decode().strip()
                msg = ("──── 안내 ────\n현재 일본 IP 입니다. 원활한 다운로드가 가능합니다." if country == "JP"
                       else f"──── 안내 ────\n현재 IP 국가: {country}. 일본 IP가 아니면 다운로드가 실패할 수 있습니다.")
            except Exception:
                msg = "[안내] IP 국가를 확인하지 못했습니다."
            self.after(0, self.log, msg)
        threading.Thread(target=run, daemon=True).start()

    def update_tool(self):
        def run():
            self.after(0, self.log, "[도구] yt-dlp 업데이트 중...")
            r = subprocess.run([sys.executable, "-m", "pip", "install", "-U", "yt-dlp"], capture_output=True, text=True)
            self.after(0, self.log, "[도구] 업데이트 완료" if r.returncode == 0 else f"[도구] 실패\n{r.stderr[-400:]}")
        threading.Thread(target=run, daemon=True).start()

    def open_settings(self):
        s = self.data["settings"]
        folder = filedialog.askdirectory(title="다운로드 폴더", initialdir=s["folder"])
        if folder:
            s["folder"] = folder
            self.log(f"다운로드 폴더가 '{folder}'(으)로 설정되었습니다.")
        n = simpledialog.askinteger("설정", "동시 다운로드 수 (1-10)", initialvalue=s["max_concurrent"], minvalue=1, maxvalue=10, parent=self)
        if n:
            s["max_concurrent"] = n
            self.log(f"동시 다운로드 최대 {n}개로 진행합니다.")
        store.save(self.data)
        self.pump()

    def toggle_topmost(self):
        self.topmost = not self.topmost
        self.attributes("-topmost", self.topmost)

    def show_info(self):
        messagebox.showinfo("티버 다운로더", "TVer 에피소드 다운로더\n스트림 추출: yt-dlp")

    def on_close(self):
        for i in self.items:
            i.cancel.set()
        self.destroy()


def main():
    App().mainloop()
