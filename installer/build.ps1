# Danzi ZIP 설치 프로그램 빌드: powershell -ExecutionPolicy Bypass -File installer\build.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$out  = Join-Path $PSScriptRoot 'build'
$sdk  = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64'
$iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { $iscc = 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' }
$subject = 'CN=DanziZip'
New-Item -ItemType Directory -Force $out | Out-Null

Push-Location $root
cargo build --release -p danzi-zip -p danzi-shellext
if ($LASTEXITCODE) { throw 'cargo build failed' }
Pop-Location
$rel = Join-Path $root 'target\release'

# --- 로고 PNG (sparse 패키지 매니페스트가 요구) ---
Add-Type -AssemblyName System.Drawing
$ico = Join-Path $root 'crates\danzi-zip\danzi.ico'
$pkg = Join-Path $out 'pkg'
Remove-Item $pkg -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$pkg\Assets" | Out-Null
$ib = [IO.File]::ReadAllBytes($ico); $n = [BitConverter]::ToUInt16($ib,4); $e = 6 + 16*($n-1)
$len = [BitConverter]::ToUInt32($ib,$e+8); $off = [BitConverter]::ToUInt32($ib,$e+12)
$img = [System.Drawing.Image]::FromStream((New-Object IO.MemoryStream (,($ib[$off..($off+$len-1)]))))
foreach ($s in @(@('Square44x44Logo.png',44), @('Square150x150Logo.png',150), @('StoreLogo.png',50))) {
  $bmp = New-Object System.Drawing.Bitmap $s[1], $s[1]
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.InterpolationMode = 'HighQualityBicubic'
  $g.DrawImage($img, 0, 0, $s[1], $s[1]); $g.Dispose()
  $bmp.Save("$pkg\Assets\$($s[0])", [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
}
# --- 우클릭 메뉴용 아이콘: 탐색기가 확실히 읽도록 PNG 압축이 아닌 BMP(DIB) 방식 ICO 로 생성 ---
$sizes = 16, 24, 32, 48, 64, 256
$frames = @()
foreach ($s in $sizes) {
  $bmp = New-Object System.Drawing.Bitmap $s, $s, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.InterpolationMode = 'HighQualityBicubic'; $g.Clear([System.Drawing.Color]::Transparent)
  $g.DrawImage($img, 0, 0, $s, $s); $g.Dispose()
  $rect = New-Object System.Drawing.Rectangle 0, 0, $s, $s
  $bd = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $raw = New-Object byte[] ($s * $s * 4)
  [Runtime.InteropServices.Marshal]::Copy($bd.Scan0, $raw, 0, $raw.Length)
  $bmp.UnlockBits($bd); $bmp.Dispose()
  $ms = New-Object IO.MemoryStream
  $w = New-Object IO.BinaryWriter $ms
  $w.Write([uint32]40); $w.Write([int32]$s); $w.Write([int32]($s * 2)); $w.Write([uint16]1); $w.Write([uint16]32)
  $w.Write([uint32]0); $w.Write([uint32]($s * $s * 4)); $w.Write([int32]0); $w.Write([int32]0); $w.Write([uint32]0); $w.Write([uint32]0)
  for ($y = $s - 1; $y -ge 0; $y--) { $w.Write($raw, $y * $s * 4, $s * 4) }   # 아래에서 위로
  $maskBytes = [int]([math]::Ceiling($s / 32.0)) * 4 * $s    # AND 마스크 (알파 사용 -> 전부 0)
  $w.Write((New-Object byte[] $maskBytes))
  $w.Flush(); $frames += , $ms.ToArray(); $ms.Dispose()
}
$ims = New-Object IO.MemoryStream
$iw = New-Object IO.BinaryWriter $ims
$iw.Write([uint16]0); $iw.Write([uint16]1); $iw.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
  $s = $sizes[$i]; $dim = if ($s -ge 256) { 0 } else { $s }
  $iw.Write([byte]$dim); $iw.Write([byte]$dim); $iw.Write([byte]0); $iw.Write([byte]0)
  $iw.Write([uint16]1); $iw.Write([uint16]32); $iw.Write([uint32]$frames[$i].Length); $iw.Write([uint32]$offset)
  $offset += $frames[$i].Length
}
foreach ($f in $frames) { $iw.Write($f) }
$iw.Flush()
[IO.File]::WriteAllBytes((Join-Path $out 'danzi-menu.ico'), $ims.ToArray())
$img.Dispose()

# --- 매니페스트 ---
$cls = @{
  here='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A01'; smart='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A02'
  folder='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A03'; test='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A04'
  zip='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A05'; z7='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A06'
  new='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A07'
  menu='7A1C0E10-5D2B-4F63-9B6A-3C1D4E5F6A08'   # 최상위 "Danzi ZIP" (하위 메뉴 포함, danzi-shellext logic.rs PARENT_CLSID)
}
# verb 를 여러 개 등록하면 Windows 가 아이콘 없는 부모 항목으로 묶는다 -> 부모 하나만 등록하고 하위 메뉴는 DLL 이 만든다.
$arcExts = 'zip','7z','tar','gz','tgz','bz2','tbz2','xz','txz','rar','egg','alz'
$menuVerb = "          <desktop5:Verb Id=`"DanziMenu`" Clsid=`"$($cls['menu'])`" />"
$items = (($arcExts + '*' + 'Directory') | % { $t = if ($_ -cmatch '^[a-z0-9]+$') { ".$_" } else { $_ }
  "        <desktop5:ItemType Type=`"$t`">`r`n$menuVerb`r`n        </desktop5:ItemType>" }) -join "`r`n"
$classes = ($cls.Keys | sort | % { "          <com:Class Id=`"$($cls[$_])`" Path=`"danzi_shellext.dll`" ThreadingModel=`"STA`" />" }) -join "`r`n"
$ver = (Select-String -Path (Join-Path $root 'crates\danzi-zip\Cargo.toml') -Pattern '^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"').Matches[0].Groups
$pv = "$($ver[1].Value).$($ver[2].Value).$($ver[3].Value).0"
$manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10"
  xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
  xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5"
  xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap10 desktop4 desktop5 com rescap">
  <Identity Name="DanziZip" Publisher="$subject" Version="$pv" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>Danzi ZIP</DisplayName>
    <PublisherDisplayName>Danzi</PublisherDisplayName>
    <Logo>Assets\StoreLogo.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources><Resource Language="ko-kr" /></Resources>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
    <rescap:Capability Name="unvirtualizedResources" />
  </Capabilities>
  <Applications>
    <Application Id="DanziZip" Executable="danzi-zip-gui.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="Danzi ZIP" Description="Danzi ZIP" BackgroundColor="transparent"
        Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" />
      <Extensions>
        <desktop4:Extension Category="windows.fileExplorerContextMenus">
          <desktop4:FileExplorerContextMenus>
$items
          </desktop4:FileExplorerContextMenus>
        </desktop4:Extension>
        <com:Extension Category="windows.comServer">
          <com:ComServer>
            <com:SurrogateServer DisplayName="Danzi ZIP Shell Extension">
$classes
            </com:SurrogateServer>
          </com:ComServer>
        </com:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"@
[IO.File]::WriteAllText("$pkg\AppxManifest.xml", $manifest, (New-Object System.Text.UTF8Encoding($false)))

# --- 서명 인증서 (한 번 만들어 재사용; pfx 는 설치 프로그램에 넣지 않는다) ---
$pfx = Join-Path $out 'danzi-sign.pfx'
$cer = Join-Path $out 'danzi.cer'
$pw  = 'danzi-build'
if (-not (Test-Path $pfx)) {
  $c = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyUsage DigitalSignature -FriendlyName 'Danzi ZIP' `
    -CertStoreLocation 'Cert:\CurrentUser\My' -KeyExportPolicy Exportable `
    -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3','2.5.29.19={text}') -NotAfter (Get-Date).AddYears(10)
  Export-PfxCertificate -Cert $c -FilePath $pfx -Password (ConvertTo-SecureString $pw -AsPlainText -Force) | Out-Null
  Export-Certificate -Cert $c -FilePath $cer | Out-Null
  Remove-Item "Cert:\CurrentUser\My\$($c.Thumbprint)"
}

# --- MSIX 패키징 + 서명 ---
$msix = Join-Path $out 'danzi.msix'
Remove-Item $msix -ErrorAction SilentlyContinue
& "$sdk\makeappx.exe" pack /d $pkg /p $msix /nv /o
if ($LASTEXITCODE) { throw 'makeappx failed' }
& "$sdk\signtool.exe" sign /fd SHA256 /f $pfx /p $pw $msix
if ($LASTEXITCODE) { throw 'signtool failed' }

# --- 설치 프로그램 ---
& $iscc "/DSrcDir=$rel" "/DBuildDir=$out" "/DAppVer=$($ver[1].Value).$($ver[2].Value).$($ver[3].Value)" (Join-Path $PSScriptRoot 'danzi-zip.iss')
if ($LASTEXITCODE) { throw 'ISCC failed' }
Write-Host "완료: $out\Danzi-zip-Setup.exe"