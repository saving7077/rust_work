; Danzi ZIP 설치 프로그램 (Inno Setup 6). installer\build.ps1 에서 호출한다.
#ifndef SrcDir
  #define SrcDir "..\target\release"
#endif
#ifndef BuildDir
  #define BuildDir "build"
#endif
#ifndef AppVer
  #define AppVer "0.1.0"
#endif

[Setup]
AppId={{B3E6B0B4-6C1F-4C0B-9E55-5D1B7A2D9A10}
AppName=Danzi ZIP
AppVersion={#AppVer}
UninstallDisplayName=Danzi-ZIP {#AppVer}
AppPublisher=Danzi
DefaultDirName={autopf}\Danzi-zip
DefaultGroupName=Danzi ZIP
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
PrivilegesRequired=admin
OutputDir={#BuildDir}
OutputBaseFilename=Danzi-zip-Setup
SetupIconFile=..\crates\danzi-zip\danzi.ico
UninstallDisplayIcon={app}\danzi-zip-gui.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=force

[Languages]
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[Tasks]
Name: "desktopicon"; Description: "바탕 화면에 바로 가기 만들기"; Flags: unchecked
Name: "blockzip"; Description: "Windows 11 기본 'ZIP 파일로 압축' 메뉴 숨기기 (Danzi ZIP 메뉴만 사용)"

[Files]
Source: "{#SrcDir}\danzi-zip.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\danzi-zip-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\danzi_shellext.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\danzi-menu.ico"; DestDir: "{app}"; DestName: "danzi.ico"; Flags: ignoreversion
Source: "{#BuildDir}\danzi.msix"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\danzi.cer"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
; Windows 11 탐색기 자체 압축 메뉴(zipfldr)를 차단한다. 제거 시 값이 삭제되어 원래대로 돌아간다.
Root: HKLM; Subkey: "SOFTWARE\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked"; ValueType: string; ValueName: "{{b8cdcb65-b1bf-4b42-9428-1dfdb7ee92af}"; ValueData: "Compressed (zipped) Folder Menu"; Flags: uninsdeletevalue; Tasks: blockzip

[Icons]
Name: "{group}\Danzi ZIP"; Filename: "{app}\danzi-zip-gui.exe"
Name: "{group}\Danzi ZIP 제거"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Danzi ZIP"; Filename: "{app}\danzi-zip-gui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\danzi-zip-gui.exe"; Description: "Danzi ZIP 실행"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
const
  PS = '{sys}\WindowsPowerShell\v1.0\powershell.exe';

function RunPS(const Cmd: String; AsUser: Boolean): Integer;
var
  Args: String;
  Code: Integer;
  Ok: Boolean;
begin
  Args := '-NoProfile -ExecutionPolicy Bypass -Command "' + Cmd + '"';
  if AsUser then
    Ok := ExecAsOriginalUser(ExpandConstant(PS), Args, '', SW_HIDE, ewWaitUntilTerminated, Code)
  else
    Ok := Exec(ExpandConstant(PS), Args, '', SW_HIDE, ewWaitUntilTerminated, Code);
  if not Ok then Code := -1;
  Result := Code;
end;

procedure RegisterMenu;
var
  App: String;
  Code: Integer;
begin
  App := ExpandConstant('{app}');
  { 1) 자체 서명 인증서를 신뢰(Trusted People)에 등록 -> sparse 패키지 설치 가능 }
  Exec(ExpandConstant('{sys}\certutil.exe'), '-addstore -f TrustedPeople "' + App + '\danzi.cer"', '',
       SW_HIDE, ewWaitUntilTerminated, Code);
  { 2) Windows 11 새 우클릭 메뉴 (sparse MSIX, 외부 위치 = 설치 폴더). 실패 원인은 %TEMP%\danzi-setup.log }
  { 같은 버전이 이미 있으면 내용이 달라도 덮어쓸 수 없으므로 먼저 제거 }
  Code := RunPS('try { Get-AppxPackage -Name DanziZip | Remove-AppxPackage -ErrorAction SilentlyContinue; Add-AppxPackage -Path '''+ App + '\danzi.msix'' -ExternalLocation ''' + App + ''' -ErrorAction Stop } ' +
                'catch { $_ | Out-File -FilePath (Join-Path $env:TEMP ''danzi-setup.log'') -Encoding utf8; exit 1 }; ' +
                'if (Get-AppxPackage -Name DanziZip) { exit 0 } else { exit 2 }', True);
  if Code = 0 then
  begin
    { 새 메뉴 등록 성공 -> 클래식 메뉴에 중복 항목을 만들지 않도록 이전 등록만 정리 }
    Exec(App + '\danzi-zip.exe', 'shell uninstall', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end
  else
  begin
    Log('Add-AppxPackage failed: ' + IntToStr(Code));
    { 3) 대체: 클래식("추가 옵션 표시") 메뉴 레지스트리 항목 (원래 사용자 계정 HKCU) }
    ExecAsOriginalUser(App + '\danzi-zip.exe', 'shell install', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    { 탐색기는 재시작하지 않는다 (화면 깜박임/작업 표시줄 사라짐 방지). }
    RegisterMenu;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    { 제거 단계에서는 ExecAsOriginalUser 를 쓸 수 없다 -> 관리자 권한으로 직접 실행한다. }
    { 모든 사용자(-AllUsers)와 현재 사용자 양쪽에서 sparse 패키지를 제거한다. }
    RunPS('Get-AppxPackage -AllUsers -Name DanziZip | Remove-AppxPackage -AllUsers -ErrorAction SilentlyContinue; ' +
          'Get-AppxPackage -Name DanziZip | Remove-AppxPackage -ErrorAction SilentlyContinue; exit 0', False);
    { 클래식 메뉴 레지스트리: 로드된 모든 사용자 hive 에서 제거 }
    Exec(ExpandConstant('{app}\danzi-zip.exe'), 'shell uninstall-all', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Exec(ExpandConstant('{sys}\certutil.exe'), '-delstore TrustedPeople DanziZip', '', SW_HIDE,
         ewWaitUntilTerminated, Code);
    { 탐색기는 종료하지 않는다: 제거 단계(관리자 권한)에서 kill 하면 셸이 복구되지 않을 수 있다.
      메뉴는 패키지 제거 후 탐색기가 다시 시작되거나 재로그인하면 사라진다. }
  end;
end;