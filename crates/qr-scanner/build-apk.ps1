<#
.SYNOPSIS
  Builds the debug APK of qr-scanner (and optionally installs it with adb).

.EXAMPLE
  .\crates\qr-scanner\build-apk.ps1            # build only
  .\crates\qr-scanner\build-apk.ps1 -Install   # build, then `adb install -r`
  .\crates\qr-scanner\build-apk.ps1 -Install -Launch

.NOTES
  The cargo target directory MUST be an ASCII-only path: the Android linker (ld.lld) cannot open
  object files below a path with Korean characters ("cannot open ...rcgu.o: unspecified
  system_category error"). Default: %USERPROFILE%\qr-target.
#>
param(
    [switch]$Install,
    [switch]$Launch,
    [string]$TargetDir = (Join-Path $env:USERPROFILE 'qr-target')
)
$ErrorActionPreference = 'Stop'

if ($TargetDir -notmatch '^[\x20-\x7E]+$') {
    throw "TargetDir '$TargetDir' contains non-ASCII characters; pass an ASCII path, e.g. -TargetDir C:\qr-target"
}

# --- locate the Android SDK / NDK / JDK (environment variables win) ---
$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
if (-not (Test-Path $sdk)) { throw "Android SDK not found at '$sdk'. Set ANDROID_HOME (see README)." }
$ndk = if ($env:ANDROID_NDK_ROOT) { $env:ANDROID_NDK_ROOT } else {
    $latest = Get-ChildItem (Join-Path $sdk 'ndk') -Directory -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -Last 1
    if (-not $latest) { throw "No NDK under '$sdk\ndk'. Install one with sdkmanager (see README)." }
    $latest.FullName
}
$jdk = $env:JAVA_HOME
if (-not $jdk) {
    $found = Get-ChildItem 'C:\Program Files\Microsoft', 'C:\Program Files\Eclipse Adoptium', 'C:\Program Files\Java' -Directory -Filter 'jdk-17*' -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $found) { throw 'JDK 17 not found. Set JAVA_HOME (see README).' }
    $jdk = $found.FullName
}
$env:ANDROID_HOME = $sdk
$env:ANDROID_NDK_ROOT = $ndk
$env:JAVA_HOME = $jdk
$env:CARGO_TARGET_DIR = $TargetDir
Write-Host "SDK=$sdk`nNDK=$ndk`nJDK=$jdk`nTARGET=$TargetDir"

# --- build ---
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..')
Push-Location $repo
try {
    cargo apk2 build -p qr-scanner
    if ($LASTEXITCODE -ne 0) { throw "cargo apk2 build failed (exit $LASTEXITCODE)" }
} finally { Pop-Location }

$apk = Join-Path $TargetDir 'debug\apk\qr-scanner.apk'
if (-not (Test-Path $apk)) { throw "APK not found: $apk" }
Write-Host ("APK: {0} ({1:N0} MB)" -f $apk, ((Get-Item $apk).Length / 1MB))

# --- optional install / launch ---
if ($Install -or $Launch) {
    $adb = Join-Path $sdk 'platform-tools\adb.exe'
    if (-not (Test-Path $adb)) { throw "adb not found at '$adb'" }
    & $adb devices
    & $adb install -r $apk
    if ($LASTEXITCODE -ne 0) { throw 'adb install failed' }
    if ($Launch) {
        & $adb shell am start -n 'dev.rustwork.qrscanner/android.app.NativeActivity'
    }
}
