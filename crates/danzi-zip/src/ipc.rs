//! 단일 인스턴스 + 경로 모으기.
//!
//! 탐색기는 다중 선택 시 파일마다 프로세스를 따로 실행한다. 먼저 뜬 프로세스가 로컬 소켓(127.0.0.1)을
//! 잠깐 열어 두고, 나중에 뜬 프로세스는 자기 경로를 거기로 보낸 뒤 바로 종료한다.
//! 마지막 수신 후 WINDOW 동안 새 경로가 없으면 모인 경로를 하나의 작업으로 넘긴다.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const PORT: u16 = 49731;
pub const HOST: &str = "127.0.0.1";
pub const WINDOW: Duration = Duration::from_millis(500);

fn bind() -> Option<TcpListener> {
    let l = TcpListener::bind((HOST, PORT)).ok()?;
    l.set_nonblocking(true).ok()?;
    Some(l)
}

/// (주 인스턴스 여부, 모인 경로). 주 인스턴스가 아니면 경로를 전달했으므로 호출자는 종료해야 한다.
pub fn collect(paths: Vec<PathBuf>) -> (bool, Vec<PathBuf>) {
    for _ in 0..5 {
        if let Some(srv) = bind() {
            return (true, gather(srv, paths, WINDOW));
        }
        if let Ok(mut c) = TcpStream::connect_timeout(&addr(), Duration::from_secs(1)) {
            let body = paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
            if c.write_all(body.as_bytes()).is_ok() {
                return (false, vec![]);
            }
        }
        std::thread::sleep(Duration::from_millis(50)); // 서버가 막 닫힌 경우 -> 다시 시도
    }
    (true, paths)
}

fn addr() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], PORT))
}

fn gather(srv: TcpListener, paths: Vec<PathBuf>, window: Duration) -> Vec<PathBuf> {
    let mut got: Vec<PathBuf> = paths;
    let mut last = Instant::now();
    while last.elapsed() < window {
        match srv.accept() {
            Ok((mut conn, _)) => {
                let _ = conn.set_nonblocking(false);
                let _ = conn.set_read_timeout(Some(Duration::from_secs(1)));
                let mut s = String::new();
                if conn.read_to_string(&mut s).is_ok() {
                    got.extend(s.lines().filter(|l| !l.is_empty()).map(PathBuf::from));
                }
                last = Instant::now();
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    // 탐색기 실행 순서는 일정하지 않으므로 정렬하고 중복 제거
    got.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
}
