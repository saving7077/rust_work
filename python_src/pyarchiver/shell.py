"""탐색기 우클릭 메뉴 등록/해제 (HKCU\\Software\\Classes → 관리자 권한 불필요).

구조 (계층형 하위 메뉴는 ExtendedSubCommandsKey 방식; SubCommands 방식은 HKLM CommandStore가 필요해 관리자 권한이 요구된다):

  *\\shell\\DanziZIP                      → DanziZIP.Menu.Compress  (모든 파일)
  Directory\\shell\\DanziZIP              → DanziZIP.Menu.Compress  (폴더)
  SystemFileAssociations\\<압축확장자>\\shell\\DanziZIP → DanziZIP.Menu.Archive (압축 파일)
  DanziZIP.Menu.Compress\\shell\\01_zip ...  /  DanziZIP.Menu.Archive\\shell\\01_here ...

압축 파일의 확장자별 키는 '*' 키와 같은 이름(DanziZIP)이라 더 구체적인 쪽이 우선되어 해제 메뉴만 보인다.
Windows 11 새 메뉴에서는 "추가 옵션 표시"(Shift+F10) 아래의 클래식 메뉴에 나타난다.
"""
import os
import sys

try:
    import winreg
except ImportError:  # 비Windows
    winreg = None

ROOT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LAUNCHER = os.path.join(ROOT_DIR, "pyarchiver_launcher.py")
ICON = os.path.join(ROOT_DIR, "pyarchiver.ico")
ARCHIVE_EXTS = [".zip", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz"]

TOP = "DanziZIP"
MENU_COMPRESS = "DanziZIP.Menu.Compress"
MENU_ARCHIVE = "DanziZIP.Menu.Archive"
CLASSES = r"Software\Classes"

# (키 이름, 메뉴 문구, 동작)
COMPRESS_ITEMS = [
    ("01_zip", "ZIP으로 압축", "zip"),
    ("02_7z", "7z로 압축", "7z"),
    ("03_targz", "TAR.GZ로 압축", "targz"),
    ("04_open", "압축 프로그램 열기", "open"),
]
ARCHIVE_ITEMS = [
    ("01_here", "여기에 풀기", "here"),
    ("02_folder", "폴더로 풀기", "folder"),
    ("03_open", "압축 프로그램 열기", "open"),
]
# 이전 이름(PyArchiver)으로 등록했던 키 (설치/해제 시 함께 정리)
LEGACY = (
    [rf"{CLASSES}\SystemFileAssociations\{e}\shell\PyArchiverExtract" for e in ARCHIVE_EXTS]
    + [rf"{CLASSES}\SystemFileAssociations\{e}\shell\PyArchiver" for e in ARCHIVE_EXTS]
    + [rf"{CLASSES}\*\shell\PyArchiver", rf"{CLASSES}\Directory\shell\PyArchiver",
       rf"{CLASSES}\PyArchiver.Menu.Compress", rf"{CLASSES}\PyArchiver.Menu.Archive"]
)


def _top_keys():
    """(최상위 메뉴 키 경로, 연결할 하위 메뉴 키 이름)"""
    keys = [(rf"{CLASSES}\*\shell\{TOP}", MENU_COMPRESS),
            (rf"{CLASSES}\Directory\shell\{TOP}", MENU_COMPRESS)]
    keys += [(rf"{CLASSES}\SystemFileAssociations\{e}\shell\{TOP}", MENU_ARCHIVE)
             for e in ARCHIVE_EXTS]
    return keys


def _all_roots():
    return ([p for p, _ in _top_keys()] + [rf"{CLASSES}\{MENU_COMPRESS}",
            rf"{CLASSES}\{MENU_ARCHIVE}"] + LEGACY)


def _base_command() -> str:
    """빌드된 exe면 그 exe, 아니면 콘솔 창이 없는 pythonw + 런처."""
    if getattr(sys, "frozen", False):
        return f'"{sys.executable}"'
    py = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    if not os.path.exists(py):
        py = sys.executable
    return f'"{py}" "{LAUNCHER}"'


def _icon() -> str:
    return f"{sys.executable},0" if getattr(sys, "frozen", False) else ICON


def _set(path, **values):
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, path) as k:
        for name, val in values.items():
            winreg.SetValueEx(k, "" if name == "default" else name, 0, winreg.REG_SZ, val)


def install() -> int:
    """등록한 키 개수를 반환한다."""
    if winreg is None:
        raise RuntimeError("Windows에서만 사용할 수 있습니다.")
    uninstall()  # 이전 등록을 먼저 깨끗이 지운다
    count = 0
    for path, menu in _top_keys():
        # MultiSelectModel=Player: 15개 이상 선택해도 메뉴가 사라지지 않게 한다.
        _set(path, MUIVerb="Danzi ZIP", Icon=_icon(), MultiSelectModel="Player",
             ExtendedSubCommandsKey=menu)
        count += 1
    base = _base_command()
    for menu, items in ((MENU_COMPRESS, COMPRESS_ITEMS), (MENU_ARCHIVE, ARCHIVE_ITEMS)):
        for key, label, action in items:
            p = rf"{CLASSES}\{menu}\shell\{key}"
            _set(p, MUIVerb=label, Icon=_icon(), MultiSelectModel="Player")
            # "%1"을 따옴표로 감싸 공백이 있는 경로도 한 인자로 전달된다.
            _set(p + r"\command", default=f'{base} shell-run --action {action} "%1"')
            count += 1
    return count


def _delete_tree(path: str):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path, 0, winreg.KEY_ALL_ACCESS) as k:
            while True:
                try:
                    sub = winreg.EnumKey(k, 0)
                except OSError:
                    break
                _delete_tree(path + "\\" + sub)
        winreg.DeleteKey(winreg.HKEY_CURRENT_USER, path)
    except FileNotFoundError:
        pass


def uninstall() -> int:
    """등록했던 키만 정확히 삭제한다 (다른 프로그램의 메뉴는 건드리지 않음)."""
    if winreg is None:
        raise RuntimeError("Windows에서만 사용할 수 있습니다.")
    roots = _all_roots()
    for path in roots:
        _delete_tree(path)
    return len(roots)
