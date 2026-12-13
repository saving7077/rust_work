//! YouTube 다운로더 (Python `YouTube_Downloader_v5_2.py` 의 Rust 포팅).
//!
//! Python 판은 `yt_dlp` 라이브러리를 직접 import 했지만 Rust 에는 같은 라이브러리가 없으므로
//! `yt-dlp` 실행 파일을 자식 프로세스로 실행하고 출력(진행률 템플릿)을 파싱한다.
pub mod util;
pub mod ytdlp;