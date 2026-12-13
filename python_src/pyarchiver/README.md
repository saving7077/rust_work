# Danzi ZIP

Windows 11용 압축 프로그램. ZIP / 7z / TAR(.tar, .tar.gz/.tgz, .tar.bz2, .tar.xz), GUI + CLI + 탐색기 우클릭 메뉴.

## 설치

```powershell
pip install py7zr pyzipper      # Python 3.10 이상 (py7zr 요구). pyzipper는 ZIP 암호(AES)용
python -m pyarchiver            # GUI
```

## 사용

```powershell
python -m pyarchiver compress --format 7z --output a.7z file1 file2
python -m pyarchiver compress --format zip --separate --level max a.txt 폴더   # 항목별 개별 압축
python -m pyarchiver extract --here a.zip b.7z c.tar.gz                       # 압축 파일 폴더에 풀기
python -m pyarchiver extract --folder --conflict skip a.zip                   # 이름 폴더에 풀기(기본)
python -m pyarchiver list a.7z
```

옵션: `--level fast|normal|max`, `--password`, `--conflict overwrite|skip|rename`.
종료 코드는 모두 성공이면 0, 하나라도 실패하면 1입니다.

## 탐색기 우클릭 메뉴

```powershell
python install_context_menu.py      # 등록 (HKCU, 관리자 권한 불필요)
python uninstall_context_menu.py    # 해제 (등록한 키만 삭제)
```

- **Windows 11에서는 기본 메뉴가 아니라 "추가 옵션 표시"(Shift+F10) 아래의 클래식 메뉴에 나타납니다.**
- 모든 파일·폴더: Danzi ZIP ▶ ZIP으로 압축 / 7z로 압축 / TAR.GZ로 압축 / 압축 프로그램 열기
- 압축 파일(.zip .7z .tar .gz .tgz .bz2 .xz): Danzi ZIP ▶ 여기에 풀기 / 폴더로 풀기 / 압축 프로그램 열기
- 하위 메뉴는 `ExtendedSubCommandsKey`로 구성합니다. (`SubCommands` 방식은 HKLM의 CommandStore가 필요해 관리자 권한이 요구됩니다.)
- `MultiSelectModel=Player`로 15개 이상 선택해도 메뉴가 사라지지 않습니다.
- 다중 선택: 탐색기는 파일마다 프로세스를 띄우므로, 먼저 뜬 프로세스가 `127.0.0.1:49731`을 0.5초간 열어 두고 나머지가 보낸 경로를 모아 하나의 작업으로 처리합니다 (`pyarchiver/ipc.py`).
- 콘솔 창이 뜨지 않도록 `pythonw.exe`(또는 `--noconsole`로 빌드한 exe)를 사용합니다. exe로 설치하려면 빌드한 exe에서 `DanziZIP.exe shell install`을 실행하세요.

### (선택) 최상위 메뉴에 노출하기 — 방법만 안내

Windows 11의 새 메뉴에 바로 나타나려면 레지스트리 방식으로는 불가능하고 `IExplorerCommand`(COM) 구현을 sparse package(또는 MSIX)에 연결해야 합니다.
1. C++/C#(WinRT)로 `IExplorerCommand`를 구현한 COM DLL을 만들고, 메뉴 선택 시 `DanziZIP.exe shell-run --action ... <경로>`를 실행하게 합니다.
2. `AppxManifest.xml`에 `windows.fileExplorerContextMenus` 확장을 선언하고 대상 형식(`*`, `Directory`, 압축 확장자)과 CLSID를 연결합니다.
3. `Add-AppxPackage -Register AppxManifest.xml -ExternalLocation <설치 폴더>`로 sparse package를 등록합니다 (서명된 패키지 또는 개발자 모드 필요).
이 확장은 구현하지 않았습니다.

## exe 빌드

```powershell
python -m PyInstaller --noconfirm --clean --onefile --noconsole --name DanziZIP --icon pyarchiver.ico --add-data "pyarchiver.ico;." --collect-submodules py7zr --collect-submodules pyzipper pyarchiver_launcher.py
```

## 안정성

- Zip Slip 차단(해제 경로가 대상 폴더 밖이면 거부), TAR은 `filter="data"`, 링크 항목은 건너뜀.
- UTF-8 플래그가 없는 ZIP 이름은 CP949로 복원.
- 형식은 파일 시그니처(매직 넘버)로 먼저 판별하고 확장자는 보조로 사용.
- 손상 파일·잘못된 암호·디스크 부족·권한 오류는 한국어 메시지로 안내, 로그는 `%LOCALAPPDATA%\DanziZIP\logs\pyarchiver.log`.
- 7z 해제는 임시 폴더에 푼 뒤 덮어쓰기/건너뛰기/이름 변경 정책을 적용하며 옮깁니다. py7zr 특성상 7z 해제는 시작 전·후에만 취소가 확인됩니다.
- ZIP 암호는 AES-256(pyzipper). 7z 암호는 파일 이름까지 암호화합니다. TAR은 암호를 지원하지 않습니다.
