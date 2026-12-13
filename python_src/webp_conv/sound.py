"""'변환완료' 알림음: 단순 비프 대신 차임(도-미-솔-높은도)을 WAV 로 합성해 재생한다."""
import io
import math
import struct
import threading
import wave

try:
    import winsound
except ImportError:  # Windows 외
    winsound = None

RATE = 44100
# (주파수 Hz, 길이 초) — 상승 아르페지오 후 마지막 음은 길게 울린다.
NOTES = [(523.25, 0.14), (659.25, 0.14), (783.99, 0.14), (1046.50, 0.60)]


def _chime_wav():
    frames = bytearray()
    for freq, dur in NOTES:
        n = int(RATE * dur)
        for i in range(n):
            t = i / RATE
            env = min(1.0, i / (RATE * 0.005)) * math.exp(-3.5 * t / dur)  # 어택 + 감쇠
            s = math.sin(2 * math.pi * freq * t) + 0.3 * math.sin(2 * math.pi * freq * 2 * t)
            frames += struct.pack("<h", int(12000 * env * s / 1.3))
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(bytes(frames))
    return buf.getvalue()


_DATA = None


def play_done():
    """비동기로 재생 (UI 를 막지 않음)."""
    global _DATA
    if winsound is None:
        return
    if _DATA is None:
        _DATA = _chime_wav()
    # SND_MEMORY 는 SND_ASYNC 와 함께 쓸 수 없으므로 스레드에서 동기 재생한다.
    threading.Thread(
        target=winsound.PlaySound, args=(_DATA, winsound.SND_MEMORY), daemon=True
    ).start()
