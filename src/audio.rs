use anyhow::{Result, ensure};
use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};

pub const RATE: usize = 16_000;

pub fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE as u32,
        nAvgBytesPerSec: (RATE * 2) as u32,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

pub fn wave(samples: &[i16]) -> Result<Vec<u8>> {
    let size = u32::try_from(std::mem::size_of_val(samples))?;
    ensure!(size < u32::MAX - 36, "Audio block is too large for WAV");
    let mut bytes = Vec::with_capacity(44 + size as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend((RATE as u32).to_le_bytes());
    bytes.extend((2 * RATE as u32).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for s in samples {
        bytes.extend(s.to_le_bytes());
    }
    Ok(bytes)
}

pub struct Converter {
    rate: u32,
    width: usize,
    frame: usize,
    float: bool,
    phase: u32,
    sum: f64,
}

impl Converter {
    pub fn new(rate: u32, channels: u32, bits: u32, float: bool, alignment: u32) -> Result<Self> {
        ensure!(
            (8_000..=384_000).contains(&rate),
            "Unsupported sample rate: {rate} Hz"
        );
        ensure!(
            (1..=32).contains(&channels),
            "Unsupported channel count: {channels}"
        );
        ensure!(
            matches!(bits, 8 | 16 | 24 | 32)
                && (!float || bits == 32)
                && channels * (bits / 8) == alignment,
            "Unsupported audio format. Try 16-bit PCM or 32-bit float."
        );
        Ok(Self {
            rate,
            width: (bits / 8) as usize,
            frame: alignment as usize,
            float,
            phase: 0,
            sum: 0.,
        })
    }

    fn sample(&self, bytes: &[u8]) -> f64 {
        match bytes {
            [a] => (*a as f64 - 128.) * 256.,
            [a, b] => i16::from_le_bytes([*a, *b]) as f64,
            [a, b, c] => i32::from_le_bytes([0, *a, *b, *c]) as f64 / 65536.,
            [a, b, c, d] if self.float => {
                let n = f32::from_le_bytes([*a, *b, *c, *d]);
                if n.is_finite() {
                    n.clamp(-1., 1.) as f64 * 32768.
                } else {
                    0.
                }
            }
            [a, b, c, d] => i32::from_le_bytes([*a, *b, *c, *d]) as f64 / 65536.,
            _ => unreachable!(),
        }
    }

    pub fn convert(&mut self, input: &[u8], out: &mut Vec<i16>) -> Result<()> {
        ensure!(
            input.len().is_multiple_of(self.frame),
            "Truncated audio frame"
        );
        // Integrate each source sample over the destination sample periods. The
        // fractional phase must survive packet boundaries, especially at 44.1 kHz.
        for frame in input.chunks_exact(self.frame) {
            let value = frame
                .chunks_exact(self.width)
                .map(|s| self.sample(s))
                .sum::<f64>()
                / (self.frame / self.width) as f64;
            let mut remaining = RATE as u32;
            while remaining > 0 {
                let used = remaining.min(self.rate - self.phase);
                self.sum += value * used as f64;
                self.phase += used;
                remaining -= used;
                if self.phase == self.rate {
                    out.push((self.sum / self.rate as f64).round() as i16);
                    self.phase = 0;
                    self.sum = 0.;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_resampling_keeps_time_and_downmixes_across_packets() -> Result<()> {
        let frame = [0.75f32.to_le_bytes(), (-0.25f32).to_le_bytes()].concat();
        let input = frame.repeat(44_100);
        let mut pcm = Vec::new();
        let mut converter = Converter::new(44_100, 2, 32, true, 8)?;
        for packet in input.chunks(8 * 137) {
            converter.convert(packet, &mut pcm)?;
        }
        assert_eq!(pcm, vec![8192; RATE]);
        assert!(converter.convert(&[1], &mut pcm).is_err());
        Ok(())
    }

    #[test]
    fn sign_extension_and_wave_container_round_trip() -> Result<()> {
        let mut pcm = Vec::new();
        Converter::new(8_000, 1, 24, false, 3)?
            .convert(&[0, 0, 128, 255, 255, 127, 0, 0, 0], &mut pcm)?;
        assert_eq!(pcm, [-32768, -32768, 32767, 32767, 0, 0]);
        let encoded = wave(&pcm)?;
        let mut decoded = Vec::new();
        Converter::new(16_000, 1, 16, false, 2)?.convert(&encoded[44..], &mut decoded)?;
        assert_eq!(decoded, pcm);
        Ok(())
    }
}
