//! '변환완료' 알림음: 차임(도-미-솔-높은도)을 WAV 로 합성해 재생한다.

const RATE: u32 = 44100;
/// (주파수 Hz, 길이 초) — 상승 아르페지오 후 마지막 음은 길게 울린다.
const NOTES: [(f64, f64); 4] = [(523.25, 0.14), (659.25, 0.14), (783.99, 0.14), (1046.50, 0.60)];

/// 16bit 모노 PCM WAV 바이트.
pub fn chime_wav() -> Vec<u8> {
    use std::f64::consts::PI;
    let mut pcm: Vec<u8> = Vec::new();
    for (freq, dur) in NOTES {
        let n = (RATE as f64 * dur) as usize;
        for i in 0..n {
            let t = i as f64 / RATE as f64;
            let env = (i as f64 / (RATE as f64 * 0.005)).min(1.0) * (-3.5 * t / dur).exp(); // 어택 + 감쇠
            let s = (2.0 * PI * freq * t).sin() + 0.3 * (2.0 * PI * freq * 2.0 * t).sin();
            let v = (12000.0 * env * s / 1.3) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // 모노
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    w
}

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(psz: *const u8, hmod: *mut std::ffi::c_void, flags: u32) -> i32;
}

/// 별도 스레드에서 재생 (UI 를 막지 않음).
pub fn play_done() {
    #[cfg(windows)]
    std::thread::spawn(|| {
        const SND_MEMORY: u32 = 0x0004;
        let data = chime_wav();
        // SAFETY: data 는 재생(동기)이 끝날 때까지 이 스레드가 소유한다.
        unsafe { PlaySoundW(data.as_ptr(), std::ptr::null_mut(), SND_MEMORY) };
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn wav_header_is_consistent() {
        let w = super::chime_wav();
        assert_eq!(&w[..4], b"RIFF");
        let riff = u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff + 8, w.len());
    }
}
