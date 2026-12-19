# qr-scanner — Rust만으로 만든 Android QR 스캐너

카메라 프리뷰를 보여 주고, 프레임에서 QR 코드를 실시간으로 인식해 결과를 표시합니다.
결과가 URL이면 **열기**, 모든 결과에 **복사** 버튼이 있고, 최근 스캔 기록을 앱 내부 저장소에 저장합니다.

**Kotlin/Java 소스는 한 줄도 없습니다.** (`AndroidManifest.xml`은 `Cargo.toml`의 메타데이터에서 `cargo-apk2`가 생성합니다.)

## 기술 스택

| 영역 | 선택 | 이유 |
|---|---|---|
| 앱 진입 | `android-activity` 0.6 (**NativeActivity**) | Java/Kotlin 서브클래스가 필요 없음. GameActivity는 시작 Activity로 쓰려면 Java 클래스를 상속해야 해서 "Rust만" 조건에 어긋남 |
| UI | `egui` + `eframe` 0.38 (glow/OpenGL ES) | android-activity 백엔드 지원. wgpu/Vulkan은 이 개발 PC 계열 드라이버에서 크래시한 전례가 있어 glow 사용 |
| 카메라 | NDK Camera2 C API (`ndk-sys`: `ACameraManager`, `AImageReader`) | YUV_420_888에서 Y(밝기) 평면만 복사해 그레이스케일로 사용 |
| QR 디코딩 | `rqrr` 0.11 (순수 Rust) | 의존성이 적고 크로스컴파일이 쉬우며 호스트에서 단위 테스트 가능. `rxing`과의 인식률 비교는 실기기 프레임이 필요해 **아직 하지 못함** |
| 권한/클립보드/URL | `jni` 0.22 | 런타임 CAMERA 권한, `ClipboardManager`, `ACTION_VIEW` Intent |
| 빌드 | `cargo-apk2` 1.6 | 원본 `cargo-apk`는 deprecated, 이 포크가 활성 유지보수 중. Cargo.toml 메타데이터로 매니페스트 생성, Java 소스 없이 APK 생성 |

## unsafe 코드 정책

`unsafe`는 **`src/native/` 모듈에만** 있습니다. 크레이트 루트에 `#![deny(unsafe_code)]`가 걸려 있고 `native`만 `#[allow]` 합니다. 즉 다른 곳에 unsafe를 쓰면 컴파일이 실패합니다.

- `native/jni_env.rs` — android-activity가 준 raw Activity 포인터를 JNI 참조로 빌리는 유일한 지점
- `native/camera.rs` — NDK 핸들(`Manager`, `Device`, `Session`, `Reader` …)마다 작은 RAII 래퍼. 필드 선언 순서가 곧 NDK 해제 순서
- `native/entry.rs` — `#[unsafe(no_mangle)] android_main` (NativeActivity 글루가 이름으로 링크)

모든 unsafe 블록에는 `SAFETY:` 주석으로 안전성 근거를 적었습니다.

## 구조

```
src/
  lib.rs          모듈 선언, #![deny(unsafe_code)]
  frame.rs        Frame (그레이스케일 프레임)            ┐
  decode.rs       rqrr 디코딩 + 백그라운드 디코더 스레드    │ 플랫폼 독립
  history.rs      스캔 기록(JSON, 원자적 저장)            │ → 호스트(Windows)에서 단위 테스트
  result.rs       http(s) URL 판별                       ┘
  ui.rs           egui 화면 (프리뷰·결과·기록·권한 안내)
  perm.rs         CAMERA 권한 확인/요청 (JNI)
  actions.rs      복사 / URL 열기 / 앱 설정 열기 (JNI)
  native/         ← unsafe는 여기에만
```

스레드: **카메라 스레드**(NDK 콜백: Y 평면 복사·회전) → 단일 슬롯 우편함(최신 프레임만 유지, 밀리면 덮어씀) → **`qr-decoder` 스레드**(rqrr) → 채널 → **UI 스레드**. UI 스레드는 디코딩을 기다리지 않습니다.

## 개발 환경 준비 (Windows)

```powershell
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-apk2

# JDK 17, Android SDK(cmdline-tools), NDK 27, build-tools 34, platform 34, platform-tools
# (Android Studio를 쓰면 SDK Manager에서 설치해도 됩니다)
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:JAVA_HOME    = "C:\Program Files\Microsoft\jdk-17.0.21.103-hotspot"
& "$env:ANDROID_HOME\cmdline-tools\latest\bin\sdkmanager.bat" --licenses
& "$env:ANDROID_HOME\cmdline-tools\latest\bin\sdkmanager.bat" "platform-tools" "platforms;android-34" "build-tools;34.0.0" "ndk;27.2.12479018"
```

## 빌드

> **중요: 빌드 산출물(target) 폴더는 ASCII 경로여야 합니다.**
> 프로젝트 경로에 한글이 있으면(`…\개인문서\문서\…`) 링크 단계에서 `ld.lld: error: cannot open …rcgu.o`로 실패합니다.
> 아래 스크립트는 기본으로 `%USERPROFILE%\qr-target`을 씁니다(사용자 폴더 이름에 한글이 있으면 `-TargetDir C:\qr-target`).

```powershell
# 저장소 루트에서
.\crates\qr-scanner\build-apk.ps1                  # 빌드만
.\crates\qr-scanner\build-apk.ps1 -Install         # 빌드 + adb install -r
.\crates\qr-scanner\build-apk.ps1 -Install -Launch # 빌드 + 설치 + 실행
```

결과물: `%USERPROFILE%\qr-target\debug\apk\qr-scanner.apk` (디버그 키로 서명, arm64-v8a + x86_64 포함. 디버그 심볼 때문에 400MB대이며 정상입니다)

수동으로 하려면:

```powershell
$env:CARGO_TARGET_DIR = "$env:USERPROFILE\qr-target"
$env:ANDROID_NDK_ROOT = "$env:ANDROID_HOME\ndk\27.2.12479018"
cargo apk2 build -p qr-scanner
```

> 디버그 빌드도 QR 디코딩 경로가 느려지지 않도록 workspace 루트 `Cargo.toml`에서 `rqrr`, `qr-scanner`, `epaint`만 `opt-level = 3`으로 지정했습니다. (최적화 없이는 1280×720 프레임 하나 디코딩에 데스크톱에서도 약 1초 걸립니다.)

## 설치 · 실행 (`adb`)

휴대폰: 설정 → 개발자 옵션 → **USB 디버깅** 켜기 → USB 연결 → 휴대폰의 "USB 디버깅 허용" 승인.

```powershell
$adb = "$env:ANDROID_HOME\platform-tools\adb.exe"
& $adb devices                                   # 기기가 "device"로 보이는지 확인
& $adb install -r "$env:USERPROFILE\qr-target\debug\apk\qr-scanner.apk"
& $adb shell am start -n dev.rustwork.qrscanner/android.app.NativeActivity   # 실행 (런처 아이콘으로도 가능)
& $adb logcat -v time | Select-String "qr_scanner|QR_LATENCY|camera|AndroidRuntime|DEBUG"   # 로그
& $adb uninstall dev.rustwork.qrscanner          # 제거
```

권한 시나리오 테스트용:

```powershell
& $adb shell pm revoke dev.rustwork.qrscanner android.permission.CAMERA   # 권한 회수 (앱이 종료될 수 있음 → 다시 실행)
& $adb shell pm grant  dev.rustwork.qrscanner android.permission.CAMERA   # 권한 부여
& $adb shell pm clear  dev.rustwork.qrscanner                              # 앱 데이터(스캔 기록, 권한) 초기화
```

에뮬레이터(x86_64 빌드가 APK에 포함됨): Android Studio의 Device Manager에서 AVD를 만들고(이 PC에는 emulator 패키지가 아직 설치돼 있지 않습니다: `sdkmanager "emulator" "system-images;android-34;google_apis;x86_64"`), AVD 설정의 Camera를 `Webcam0`으로 지정한 뒤 PC 웹캠 앞에 QR을 비추면 됩니다. 에뮬레이터는 카메라 성능·방향이 실기기와 달라서 최종 확인은 실기기에서 하세요.

## 호스트 테스트 (기기 불필요)

```powershell
cargo test -p qr-scanner --lib                                              # 12개
cargo test -p qr-scanner --lib --release timing_720p -- --ignored --nocapture   # 디코딩 시간 측정 (참고용)
```

QR 디코딩(URL·한글·이모지), 빈 프레임/짧은 버퍼, 디코더 스레드 종료, URL 판별(`file:`·`intent:`·`javascript:` 거부), 기록 저장/중복/100개 제한/삭제/손상 파일 복구를 검증합니다. 카메라·JNI·UI는 실기기에서만 확인할 수 있습니다.

참고(데스크톱, 1280×720): debug 1.36 s / **release 0.08 s**. 휴대폰 CPU는 더 느리므로 위 `opt-level` 설정이 필요합니다.

## 기기에서 확인할 체크리스트 (자동 테스트 불가 — 직접 확인 필요)

빌드와 호스트 단위 테스트까지만 자동으로 검증했습니다. 아래는 **실제 기기에서만** 확인되는 항목입니다. 문제가 있으면 `adb logcat` 출력을 함께 알려 주세요.

### A. 설치·실행
- [ ] `adb install -r …\qr-scanner.apk`가 `Success`로 끝난다
- [ ] 런처에 "QR Scanner"가 보이고 실행하면 화면이 뜬다 (바로 종료되지 않는다)
- [ ] 화면이 세로로 고정된다

### B. 권한
- [ ] 첫 실행에서 카메라 권한 팝업이 뜬다
- [ ] **허용** → 팝업 직후 프리뷰가 시작된다 (앱 재시작 불필요)
- [ ] **거부** → 앱이 종료되지 않고 "카메라 권한이 허용되지 않았습니다" 안내 + `권한 다시 요청`/`앱 설정 열기` 버튼이 보인다
- [ ] `앱 설정 열기` → 이 앱의 설정 화면이 열리고, 거기서 카메라를 허용한 뒤 앱으로 돌아오면 프리뷰가 시작된다
- [ ] "다시 묻지 않음" 선택 후에도 크래시 없이 같은 안내가 보인다
- [ ] 권한이 없어도 하단 **스캔 기록**은 볼 수 있다

### C. 카메라·프리뷰
- [ ] 프리뷰(흑백)가 보이고 **위쪽이 위**로 바르게 보인다 (90°/180° 돌아가 있지 않다) — 후면 카메라 기준
- [ ] 프리뷰가 부드럽게 갱신된다 (멈추거나 깜빡이지 않는다)
- [ ] 홈 버튼으로 나갔다가 돌아오면 프리뷰가 다시 나온다 (검은 화면으로 멈추지 않는다)
- [ ] 다른 앱(카메라 앱)을 쓰고 돌아와도 복구된다
- [ ] 화면을 껐다 켜도 복구된다

### D. QR 인식 (완료 기준: 1초 이내)
- [ ] QR을 비추면 **1초 이내**에 "인식 결과"에 텍스트가 나온다 (체감 + 로그 확인)
  - 로그: `adb logcat | Select-String QR_LATENCY` → `total=… ms (capture->decoded)`가 **1000 미만**이어야 합니다. (카메라 노출·UI 표시 지연은 포함되지 않으므로 체감 시간과 함께 보세요)
- [ ] 근거리(10 cm)·중거리(30 cm)·약간 기울어진/어두운 환경에서도 인식된다
- [ ] 한글/이모지가 들어간 QR, 여러 줄 텍스트 QR이 깨지지 않고 표시된다
- [ ] 같은 QR을 계속 비춰도 기록에 중복으로 쌓이지 않는다
- [ ] 인식이 잘 안 되면 어떤 조건(거리/밝기/크기)인지 메모 → `rxing`과 비교 검토 대상

### E. 결과 동작
- [ ] **복사** → "복사했습니다" 표시, 다른 앱에 붙여넣기하면 같은 텍스트가 나온다
- [ ] URL QR(`http(s)://…`) → 인식 즉시(약 0.15초 애니메이션 후) 브라우저가 **자동으로 열린다** (열기 버튼 없음)
- [ ] 브라우저를 닫고 돌아왔을 때 같은 QR이 계속 화면에 있으면 **URL이 다시 열리지 않는다**. QR에서 카메라를 1초 이상 치웠다가 다시 비추면 같은 QR도 다시 스캔된다 (카메라가 다시 열리는 데 1~2초 걸릴 수 있음)
- [ ] URL이 아닌 텍스트 QR → 결과 화면이 열리고 복사할 수 있다. 결과 화면에서 뒤로 가면 같은 QR이 화면에 있어도 다시 열리지 않는다 (1초 이상 사라지면 다시 스캔)
- [ ] `file://`·`intent://`·`javascript:` 같은 QR은 브라우저로 열리지 않고 텍스트로만 표시된다

### F. 스캔 기록
- [ ] 스캔할 때마다 최신 항목이 맨 위에 쌓이고 "방금 전/5분 전"으로 표시된다
- [ ] 기록 항목을 탭하면 결과 영역에 불러와져 복사/열기가 가능하다
- [ ] `삭제`(개별)와 `전체 삭제`가 동작한다
- [ ] 앱을 완전히 종료(최근 앱에서 밀어내기)하고 다시 열어도 기록이 남아 있다

### G. 안정성
- [ ] 5분 이상 켜 둬도 느려지거나 발열이 심하지 않다 (디코더가 항상 도는 구조라 배터리 영향 확인)
- [ ] `adb logcat`에 `AndroidRuntime: FATAL`이나 `Fatal signal`이 없다

## 알려진 한계

- **기기에서 실행해 보지 못했습니다.** 카메라 FFI(`native/camera.rs`)와 JNI 호출은 컴파일·링크·심볼 확인까지만 검증했습니다.
- 카메라는 항상 최대 1280 폭 이하의 YUV 크기를 고르고, 화면 회전은 세로 고정 + 센서 방향 보정만 합니다 (전면 카메라 거울상 처리 없음, 후면 카메라 우선).
- 디버그 키로만 서명합니다. 배포용 릴리스 서명은 설정하지 않았습니다.
- `android-activity` 0.6.2(2026-12-18 릴리스)와 `eframe` 0.38.1은 변경 내역을 확인하지 못해 올리지 않았습니다. 현재 lock은 0.6.1 / 0.38.0입니다.

## 버전 (2026-12-19 `cargo info`/docs.rs 기준으로 확인)

`android-activity` 0.6.1 (최신 0.6.2), `eframe` 0.38.0 (최신 0.38.1), `jni` 0.22.5, `ndk-sys` 0.6.0, `rqrr` 0.11.0, `qrcode` 0.15.0 (dev), `serde` 1.0.230, `serde_json` 1.0.157, `android_logger` 0.15.1, `cargo-apk2` 1.6.0
