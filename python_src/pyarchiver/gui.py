"""반디집 스타일 메인 창.

- 홈 화면: 파란 배경 + '압축 열기' / '새 압축' 타일
- 압축 파일을 열면: 파란 도구 모음 + 왼쪽 폴더 트리 + 오른쪽 파일 목록 + 상태 표시줄
- 실제 작업은 dialogs.ProgressDialog(스레드)에서 수행한다.
"""
import os
import shutil
import sys
import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk

from . import archiver as A
from . import jobs
from .dialogs import (ExtractDialog, NewArchiveDialog, ProgressDialog, center, fmt_size)

BLUE = "#1a78d0"
BLUE_HOVER = "#3a90e0"
NAVY = "#14305a"
ICON_FONT = "Segoe MDL2 Assets"
UI_FONT = "Malgun Gothic"
SHELL_ACTIONS = ("zip", "7z", "targz", "here", "folder")
ARCHIVE_TYPES = [("압축 파일", "*.zip *.7z *.tar *.gz *.tgz *.bz2 *.xz"), ("모든 파일", "*.*")]


def _icon_path():
    base = getattr(sys, "_MEIPASS", os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    return os.path.join(base, "pyarchiver.ico")


def _make_icons(master):
    """트리/목록에 쓰는 16x16 폴더·파일 아이콘 (PhotoImage로 직접 그림)."""
    folder = tk.PhotoImage(master=master, width=16, height=16)
    folder.put("#e0a82e", to=(1, 3, 7, 5))
    folder.put("#f7cf5b", to=(1, 5, 15, 14))
    folder.put("#e0a82e", to=(1, 13, 15, 14))
    page = tk.PhotoImage(master=master, width=16, height=16)
    page.put("#8a8a8a", to=(3, 1, 13, 15))
    page.put("#ffffff", to=(4, 2, 12, 14))
    page.put("#b8c4d6", to=(5, 5, 11, 6))
    page.put("#b8c4d6", to=(5, 8, 11, 9))
    page.put("#b8c4d6", to=(5, 11, 11, 12))
    return folder, page


class ToolButton(tk.Frame):
    """파란 도구 모음의 '아이콘 + 글자' 버튼."""

    def __init__(self, parent, glyph, text, command):
        super().__init__(parent, bg=BLUE, cursor="hand2", padx=14, pady=6)
        self.command = command
        self.glyph = tk.Label(self, text=glyph, font=(ICON_FONT, 20), fg="white", bg=BLUE)
        self.label = tk.Label(self, text=text, font=(UI_FONT, 9), fg="white", bg=BLUE)
        self.glyph.pack()
        self.label.pack()
        for w in (self, self.glyph, self.label):
            w.bind("<Button-1>", lambda e: self.command())
            w.bind("<Enter>", lambda e: self._paint(BLUE_HOVER))
            w.bind("<Leave>", lambda e: self._paint(BLUE))

    def _paint(self, color):
        for w in (self, self.glyph, self.label):
            w.config(bg=color)


class HomeView(tk.Canvas):
    """첫 화면: 그라데이션 배경 + 두 개의 큰 타일 + 하단 안내 줄."""

    def __init__(self, app):
        super().__init__(app, highlightthickness=0, bg=BLUE)
        self.tiles = []
        for glyph, text, cmd in (("", "압축 열기", app.open_dialog),
                                 ("", "새 압축", app.new_archive)):
            t = tk.Frame(self, bg="white", width=130, height=108, cursor="hand2")
            t.pack_propagate(False)
            g = tk.Label(t, text=glyph, font=(ICON_FONT, 30), bg="white", fg="#333")
            g.pack(pady=(18, 8))
            l = tk.Label(t, text=text, font=(UI_FONT, 10), bg="white")
            l.pack()
            for w in (t, g, l):
                w.bind("<Button-1>", lambda e, c=cmd: c())
                w.bind("<Enter>", lambda e, t=t, g=g, l=l: [x.config(bg="#eef5ff") for x in (t, g, l)])
                w.bind("<Leave>", lambda e, t=t, g=g, l=l: [x.config(bg="white") for x in (t, g, l)])
            self.tiles.append(t)
        self.bind("<Configure>", self._layout)

    def _layout(self, _e=None):
        w, h = self.winfo_width(), self.winfo_height()
        self.delete("bg")
        steps = 60
        for i in range(steps):  # 위(밝음) -> 아래(진함) 그라데이션
            r = int(70 + (10 - 70) * i / steps)
            g = int(150 + (100 - 150) * i / steps)
            b = int(225 + (190 - 225) * i / steps)
            self.create_rectangle(0, h * i / steps, w, h * (i + 1) / steps + 1,
                                  fill=f"#{r:02x}{g:02x}{b:02x}", width=0, tags="bg")
        bar_h = 46
        self.create_rectangle(0, h - bar_h, w, h, fill=NAVY, width=0, tags="bg")
        self.create_text(w / 2, h - bar_h / 2, text="Danzi ZIP — ZIP · 7z · TAR 압축 프로그램",
                         fill="white", font=(UI_FONT, 10), tags="bg")
        self.tag_lower("bg")
        cy = (h - bar_h) / 2 + 10
        for i, t in enumerate(self.tiles):
            self.delete(f"tile{i}")
            self.create_window(w / 2 + (-68 if i == 0 else 68), cy, window=t, tags=f"tile{i}")


class BrowseView(tk.Frame):
    """압축 파일 내용 보기: 도구 모음 + 폴더 트리 + 파일 목록 + 상태 표시줄."""

    def __init__(self, app, path, entries):
        super().__init__(app)
        self.app, self.path = app, path
        self.folder_img, self.page_img = _make_icons(app)
        self._index(entries)
        self.archive_size = os.path.getsize(path)

        bar = tk.Frame(self, bg=BLUE)
        bar.pack(fill="x")
        for glyph, text, cmd in (("", "열기", app.open_dialog),
                                 ("", "풀기", self.extract),
                                 ("", "새 압축", app.new_archive),
                                 ("", "테스트", self.test)):
            ToolButton(bar, glyph, text, cmd).pack(side="left")

        status = ttk.Frame(self)
        status.pack(side="bottom", fill="x")
        self.sel_lbl = ttk.Label(status, text="")
        self.sel_lbl.pack(side="left", padx=6, pady=2)
        ttk.Label(status, text=f"파일: {len(self.files):,}, 폴더: {len(self.dirs):,}, "
                               f"압축 파일 크기: {fmt_size(self.archive_size)}").pack(
            side="right", padx=6)

        pane = ttk.PanedWindow(self, orient="horizontal")
        pane.pack(fill="both", expand=True)
        left = ttk.Frame(pane)
        right = ttk.Frame(pane)
        pane.add(left, weight=1)
        pane.add(right, weight=4)

        self.tree = ttk.Treeview(left, show="tree", selectmode="browse")
        lsb = ttk.Scrollbar(left, orient="vertical", command=self.tree.yview)
        self.tree.configure(yscrollcommand=lsb.set)
        self.tree.pack(side="left", fill="both", expand=True)
        lsb.pack(side="left", fill="y")
        self.tree.bind("<<TreeviewSelect>>", lambda e: self._show_dir(self._cur_dir()))

        self.lst = ttk.Treeview(right, columns=("comp", "orig", "type"), show="tree headings",
                                selectmode="extended")
        self.lst.heading("#0", text="이름", anchor="w")
        self.lst.heading("comp", text="압축 크기", anchor="e")
        self.lst.heading("orig", text="원본 크기", anchor="e")
        self.lst.heading("type", text="종류", anchor="w")
        self.lst.column("#0", width=260, anchor="w")
        self.lst.column("comp", width=100, anchor="e")
        self.lst.column("orig", width=100, anchor="e")
        self.lst.column("type", width=130, anchor="w")
        rsb = ttk.Scrollbar(right, orient="vertical", command=self.lst.yview)
        self.lst.configure(yscrollcommand=rsb.set)
        self.lst.pack(side="left", fill="both", expand=True)
        rsb.pack(side="left", fill="y")
        self.lst.bind("<<TreeviewSelect>>", lambda e: self._update_status())
        self.lst.bind("<Double-1>", self._open_item)

        root = self.tree.insert("", "end", iid="d:", text=os.path.basename(path),
                                image=self.folder_img, open=True)
        self._fill_tree("", root)
        self.tree.selection_set(root)

    # -- 인덱스 --
    def _index(self, entries):
        self.dirs, self.files = set(), {}
        for name, comp, orig, is_dir in entries:
            n = name.replace("\\", "/").strip("/")
            if not n or n == ".":
                continue
            parts = n.split("/")
            for k in range(1, len(parts)):
                self.dirs.add("/".join(parts[:k]))
            if is_dir:
                self.dirs.add(n)
            else:
                self.files[n] = (comp, orig)

    @staticmethod
    def _parent(p):
        return p.rsplit("/", 1)[0] if "/" in p else ""

    def _children(self, d):
        subdirs = sorted((x for x in self.dirs if self._parent(x) == d), key=str.casefold)
        files = sorted((x for x in self.files if self._parent(x) == d), key=str.casefold)
        return subdirs, files

    def _fill_tree(self, d, node):
        for sub in self._children(d)[0]:
            n = self.tree.insert(node, "end", iid="d:" + sub, text=sub.rsplit("/", 1)[-1],
                                 image=self.folder_img)
            self._fill_tree(sub, n)

    def _cur_dir(self):
        sel = self.tree.selection()
        return sel[0][2:] if sel else ""

    @staticmethod
    def _type_of(name):
        ext = os.path.splitext(name)[1].lstrip(".").upper()
        return f"{ext} 파일" if ext else "파일"

    def _show_dir(self, d):
        self.lst.delete(*self.lst.get_children())
        subdirs, files = self._children(d)
        for s in subdirs:
            self.lst.insert("", "end", iid="d:" + s, text=s.rsplit("/", 1)[-1],
                            image=self.folder_img, values=("", "", "파일 폴더"))
        for f in files:
            comp, orig = self.files[f]
            self.lst.insert("", "end", iid="f:" + f, text=f.rsplit("/", 1)[-1],
                            image=self.page_img,
                            values=(f"{comp:,}" if comp is not None else "-", f"{orig:,}",
                                    self._type_of(f)))
        self._update_status()

    def _open_item(self, event):
        iid = self.lst.identify_row(event.y)
        if iid.startswith("d:"):  # 폴더 더블클릭 -> 트리에서 해당 폴더로 이동
            self.tree.selection_set(iid)
            self.tree.see(iid)

    def _selected_paths(self):
        return [i[2:] for i in self.lst.selection()]

    def _update_status(self):
        sel = self._selected_paths()
        if not sel:
            self.sel_lbl.config(text="")
            return
        total = sum(self.files[p][1] for p in sel if p in self.files)
        self.sel_lbl.config(text=f"{len(sel)}개 선택됨, 크기 {fmt_size(total)}")

    # -- 도구 모음 동작 --
    def extract(self):
        sel = self._selected_paths()
        ExtractDialog(self.app, self.path, sel or None, self.app.arc_pw)

    def test(self):
        self.app.start_test(self.path)


class App(tk.Tk):
    def __init__(self, paths=(), action=None):
        super().__init__()
        self.title("Danzi ZIP")
        self.geometry("540x400")
        self.minsize(520, 380)
        try:
            self.iconbitmap(_icon_path())
        except tk.TclError:
            pass
        self.option_add("*Font", (UI_FONT, 9))
        ttk.Style(self).configure(".", font=(UI_FONT, 9))
        self.arc_pw = None
        self.view = None
        self._build_menu()
        self.bind("<Control-o>", lambda e: self.open_dialog())
        self.bind("<Control-n>", lambda e: self.new_archive())
        self.show_home()

        paths = [os.path.abspath(p) for p in paths]
        if action in SHELL_ACTIONS and paths:
            self.withdraw()  # 탐색기 메뉴 실행: 메인 창 없이 진행 창만 보인다
            self.after(50, lambda: self.run_shell_action(action, paths))
        elif paths:
            self.after(100, lambda: self.open_paths(paths))

    # ---- 메뉴 / 화면 전환 ----
    def _build_menu(self):
        m = tk.Menu(self)
        f = tk.Menu(m, tearoff=0)
        f.add_command(label="압축 파일 열기...", accelerator="Ctrl+O", command=self.open_dialog)
        f.add_command(label="새 압축...", accelerator="Ctrl+N", command=self.new_archive)
        f.add_separator()
        f.add_command(label="종료", command=self.destroy)
        m.add_cascade(label="파일", menu=f)
        t = tk.Menu(m, tearoff=0)
        t.add_command(label="탐색기 우클릭 메뉴 등록", command=lambda: self._shell(True))
        t.add_command(label="탐색기 우클릭 메뉴 해제", command=lambda: self._shell(False))
        t.add_separator()
        t.add_command(label="로그 폴더 열기", command=self._open_logs)
        m.add_cascade(label="도구", menu=t)
        h = tk.Menu(m, tearoff=0)
        h.add_command(label="Danzi ZIP 정보", command=lambda: messagebox.showinfo(
            "Danzi ZIP", "ZIP · 7z · TAR 압축 프로그램\n(화면 구성은 반디집을 참고했습니다.)", parent=self))
        m.add_cascade(label="도움말", menu=h)
        self.config(menu=m)

    def _shell(self, install):
        from . import shell
        try:
            n = shell.install() if install else shell.uninstall()
            messagebox.showinfo("Danzi ZIP", f"우클릭 메뉴를 {'등록' if install else '해제'}했습니다.\n"
                                "(Windows 11에서는 '추가 옵션 표시' 아래에 나타납니다.)", parent=self)
        except Exception as ex:  # noqa: BLE001
            messagebox.showerror("Danzi ZIP", A.friendly_error(ex), parent=self)

    def _open_logs(self):
        os.makedirs(jobs.log_dir(), exist_ok=True)
        os.startfile(jobs.log_dir())

    def _swap(self, view, geometry=None):
        if self.view is not None:
            self.view.destroy()
        self.view = view
        view.pack(fill="both", expand=True)
        if geometry:
            self.geometry(geometry)

    def show_home(self):
        self.title("Danzi ZIP")
        self._swap(HomeView(self), "540x400")

    # ---- 열기 ----
    def open_dialog(self):
        p = filedialog.askopenfilename(parent=self, title="압축 파일 열기", filetypes=ARCHIVE_TYPES)
        if p:
            self.open_archive(os.path.normpath(p))

    def open_paths(self, paths):
        """압축 파일 하나면 열고, 아니면 새 압축 대화상자에 담는다."""
        if len(paths) == 1 and os.path.isfile(paths[0]):
            try:
                A.detect_format(paths[0])
                return self.open_archive(paths[0])
            except A.ArchiveError:
                pass
        NewArchiveDialog(self, paths)

    def open_archive(self, path):
        pw = None
        while True:
            try:
                entries = A.list_entries(path, pw)
                break
            except (A.PasswordRequired, A.WrongPassword) as ex:
                pw = simpledialog.askstring("암호 필요", f"{ex}\n암호를 입력하세요.", show="*",
                                            parent=self)
                if not pw:
                    return
            except Exception as ex:  # noqa: BLE001
                jobs.log.exception("열기 실패: %s", path)
                messagebox.showerror("Danzi ZIP", A.friendly_error(ex), parent=self)
                return
        self.arc_pw = pw
        self.title(f"{os.path.basename(path)} - Danzi ZIP")
        self._swap(BrowseView(self, path, entries), "820x600")

    def new_archive(self):
        NewArchiveDialog(self, [])

    # ---- 작업 실행 ----
    def run_job(self, title, work, on_finish=None):
        ProgressDialog(self, title, work, on_finish)

    def start_compress(self, sources, dest, opt, test, delete_after):
        def work(on_file, on_all, cancel, ask):
            if opt.separate:
                res = jobs.run_compress(sources, os.path.dirname(dest), opt, on_file, on_all, cancel)
            else:
                res = jobs.run_compress_to(sources, dest, opt, on_file, on_all, cancel)
            if test:  # 압축 후 테스트
                for r in res:
                    if r.ok and r.output and not cancel.is_set():
                        t = jobs.run_test(r.output, opt.password, on_file, None, cancel)[0]
                        if not t.ok:
                            r.ok, r.message = False, "압축 후 테스트 실패: " + t.message
            if (delete_after and res and not cancel.is_set()
                    and all(r.ok and r.output for r in res)):
                errors = _delete_sources(sources)
                if errors:
                    res.append(jobs.Result("원본 삭제", False, "; ".join(errors)))
            return res
        self.run_job(f"압축 중 - {os.path.basename(dest)}", work, self._after_job)

    def start_extract(self, archive, out_dir, opt, only=None):
        def work(on_file, on_all, cancel, ask):
            return jobs.run_extract([archive], opt, out_dir, on_file, on_all, cancel, ask, only)
        self.run_job(f"압축 푸는 중 - {os.path.basename(archive)}", work, self._after_job)

    def start_test(self, archive):
        def work(on_file, on_all, cancel, ask):
            return jobs.run_test(archive, self.arc_pw, on_file, on_all, cancel, ask)

        def done(results, cancelled):
            if not cancelled and all(r.ok for r in results):
                messagebox.showinfo("테스트", f"{results[0].name}: {results[0].message}", parent=self)
        self.run_job(f"테스트 중 - {os.path.basename(archive)}", work, done)

    def _after_job(self, results, cancelled):
        pass

    # ---- 탐색기 메뉴에서 호출 ----
    def run_shell_action(self, action, paths):
        if action in ("zip", "7z", "targz"):
            opt = jobs.Options(fmt={"zip": "zip", "7z": "7z", "targz": "tar.gz"}[action])
            out_dir = os.path.dirname(paths[0])

            def work(on_file, on_all, cancel, ask):
                return jobs.run_compress(paths, out_dir, opt, on_file, on_all, cancel)
            title = "압축 중"
        else:
            opt = jobs.Options(extract_here=(action == "here"))

            def work(on_file, on_all, cancel, ask):
                return jobs.run_extract(paths, opt, None, on_file, on_all, cancel, ask)
            title = "압축 푸는 중"
        self.run_job(title, work, lambda results, cancelled: self.destroy())


def _delete_sources(sources):
    """원본 삭제. 실패한 항목의 메시지 목록을 반환한다."""
    errors = []
    for p in sources:
        try:
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
        except OSError as ex:
            errors.append(f"{os.path.basename(p)}: {ex.strerror or ex}")
    return errors
