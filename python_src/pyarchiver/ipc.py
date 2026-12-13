"""단일 인스턴스 + 경로 모으기.

탐색기는 다중 선택 시 파일마다 프로세스를 따로 실행한다. 먼저 뜬 프로세스가 로컬 소켓(127.0.0.1)을
잠깐 열어 두고, 나중에 뜬 프로세스는 자기 경로를 거기로 보낸 뒤 바로 종료한다.
마지막 수신 후 WINDOW초 동안 새 경로가 없으면 모인 경로를 하나의 작업으로 넘긴다.
"""
import json
import socket
import time
from typing import List, Tuple

PORT = 49731
HOST = "127.0.0.1"
WINDOW = 0.5  # 초 (요구사항: 약 300~500ms)


def _bind():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    if hasattr(socket, "SO_EXCLUSIVEADDRUSE"):  # Windows: 같은 포트 중복 바인딩 방지
        s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
    try:
        s.bind((HOST, PORT))
    except OSError:
        s.close()
        return None
    s.listen(64)
    return s


def collect(paths: List[str], window: float = WINDOW) -> Tuple[bool, List[str]]:
    """(주 인스턴스 여부, 모인 경로). 주 인스턴스가 아니면 경로를 전달했으므로 호출자는 종료해야 한다."""
    for _ in range(5):
        srv = _bind()
        if srv is not None:
            return True, _gather(srv, paths, window)
        try:
            with socket.create_connection((HOST, PORT), timeout=1) as c:
                c.sendall((json.dumps({"paths": paths}) + "\n").encode("utf-8"))
            return False, []
        except OSError:
            time.sleep(0.05)  # 서버가 막 닫힌 경우 -> 다시 시도(내가 주 인스턴스가 될 수 있음)
    return True, list(paths)


def _gather(srv: socket.socket, paths: List[str], window: float) -> List[str]:
    got = list(paths)
    try:
        while True:
            srv.settimeout(window)
            try:
                conn, _ = srv.accept()
            except socket.timeout:
                break
            with conn:
                conn.settimeout(1)
                buf = b""
                try:
                    while not buf.endswith(b"\n"):
                        chunk = conn.recv(65536)
                        if not chunk:
                            break
                        buf += chunk
                    got.extend(json.loads(buf.decode("utf-8")).get("paths", []))
                except (OSError, ValueError):
                    pass
    finally:
        srv.close()
    seen, out = set(), []
    for p in sorted(got):  # 탐색기 실행 순서는 일정하지 않으므로 정렬하고 중복 제거
        if p not in seen:
            seen.add(p)
            out.append(p)
    return out
