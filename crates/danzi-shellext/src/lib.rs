//! Danzi ZIP — Windows 11 새 우클릭 메뉴(IExplorerCommand) COM 서버.
//!
//! sparse MSIX 패키지(`installer/AppxManifest.xml`)가 이 DLL의 클래스들을 탐색기에 등록한다.
//! 메뉴 하나(여기에 풀기 등)마다 CLSID 하나이며, 선택한 경로는 한 번에
//! `danzi-zip-gui.exe shell-run --action <동작> <경로>...` 로 넘긴다.

#![allow(linker_messages)]

pub mod logic;

#[cfg(windows)]
mod com;
