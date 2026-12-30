use crate::{
    audio::{Converter, RATE},
    files, sapi,
};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::StructuredStorage::{PropVariantClear, PropVariantToUInt64},
    },
    core::HSTRING,
};

pub const EXTENSIONS: &[&str] = &[
    "wav", "mp3", "m4a", "aac", "flac", "wma", "mp4", "mov", "m4v", "wmv", "avi", "mkv", "webm",
    "ogg", "opus", "3gp", "mpg", "mpeg", "mts", "m2ts",
];
const STREAM: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const MAX_SAMPLES: usize = 4 * 3600 * RATE;
pub const PEAK_MS: u64 = 40;

pub struct Media {
    pub path: PathBuf,
    pub pcm: Arc<Vec<i16>>,
    pub peaks: Vec<f32>,
}

impl Media {
    pub fn duration(&self) -> u64 {
        (self.pcm.len() as u64).div_ceil(16)
    }

    pub fn open(
        path: &Path,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Self> {
        ensure!(
            EXTENSIONS.contains(&files::extension(path).as_str()),
            "Choose a local audio or video file, not a playlist"
        );
        files::local_file(path)?;
        let samples = foundation(|| {
            let stream = unsafe {
                MFCreateFile(
                    MF_ACCESSMODE_READ,
                    MF_OPENMODE_FAIL_IF_NOT_EXIST,
                    MF_FILEFLAGS_NONE,
                    &HSTRING::from(path),
                )
            }
            .context("Cannot open this local file")?;
            decode(&stream, cancel, progress)
        })?;
        let peaks = waveform(&samples);
        Ok(Self {
            path: path.to_owned(),
            pcm: Arc::new(samples),
            peaks,
        })
    }
}

fn waveform(samples: &[i16]) -> Vec<f32> {
    samples
        .chunks(PEAK_MS as usize * 16)
        .map(|window| {
            window
                .iter()
                .map(|sample| sample.unsigned_abs())
                .max()
                .unwrap_or(0) as f32
                / 32768.
        })
        .collect()
}

fn foundation<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    sapi::apartment(|| {
        struct MediaRuntime;
        impl Drop for MediaRuntime {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation is not available")?;
        }
        let _runtime = MediaRuntime;
        work()
    })
}

fn converter(reader: &IMFSourceReader) -> Result<Converter> {
    unsafe {
        let mt = reader.GetCurrentMediaType(STREAM)?;
        let subtype = mt.GetGUID(&MF_MT_SUBTYPE)?;
        ensure!(
            subtype == MFAudioFormat_PCM || subtype == MFAudioFormat_Float,
            "Windows did not return uncompressed audio"
        );
        Converter::new(
            mt.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
            mt.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?,
            mt.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?,
            subtype == MFAudioFormat_Float,
            mt.GetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT)?,
        )
    }
}

fn duration(reader: &IMFSourceReader) -> Option<u64> {
    unsafe {
        let mut prop = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()?;
        let time = PropVariantToUInt64(&prop).ok();
        let _ = PropVariantClear(&mut prop);
        time.map(|ticks| ticks / 10_000).filter(|ms| *ms > 0)
    }
}

fn convert(sample: IMFSample, converter: &mut Converter, output: &mut Vec<i16>) -> Result<()> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut size) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut size))?;
        let result = if size == 0 {
            Ok(())
        } else if data.is_null() || size > 16 * 1_048_576 {
            Err(anyhow::anyhow!("Invalid audio packet"))
        } else {
            converter.convert(std::slice::from_raw_parts(data, size as usize), output)
        };
        buffer.Unlock()?;
        result
    }
}

fn append(samples: &mut Vec<i16>, block: &[i16], timestamp: i64) -> Result<()> {
    // MF times are in 100 ns units. Keep audio aligned to video across a
    // delayed track start or an edit-list discontinuity, not packet jitter.
    let at = timestamp / 625;
    let delta = at - samples.len() as i64;
    let gap = if delta > 400 { delta as usize } else { 0 };
    let trim = if delta < -400 { (-delta) as usize } else { 0 };
    let added = &block[trim.min(block.len())..];
    ensure!(
        samples.len() + gap + added.len() <= MAX_SAMPLES,
        "Audio exceeds the four-hour limit. Choose a shorter clip."
    );
    samples
        .try_reserve(gap + added.len())
        .context("Not enough memory for decoded audio")?;
    samples.resize(samples.len() + gap, 0);
    samples.extend_from_slice(added);
    Ok(())
}

fn decode(
    stream: &IMFByteStream,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<i16>> {
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    let reader = unsafe { MFCreateSourceReaderFromByteStream(stream, None) }
        .context("Windows could not read this format. Try a local PCM WAV or an unprotected MP4 with AAC audio.")?;
    unsafe {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader
            .SetStreamSelection(STREAM, true)
            .context("No readable audio track in this file")?;
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        if reader.SetCurrentMediaType(STREAM, None, &mt).is_err() {
            mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            reader
                .SetCurrentMediaType(STREAM, None, &mt)
                .context("Cannot decode this audio track. Try uncompressed WAV.")?;
        }
    }
    let mut pcm = converter(&reader)?;
    let length = duration(&reader);
    let mut samples = Vec::new();
    let mut block = Vec::new();
    let mut last = 0;
    let mut stalled = 0;
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let (mut flags, mut timestamp, mut sample) = (0u32, 0i64, None);
        unsafe {
            reader
                .ReadSample(
                    STREAM,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .context(
                    "Cannot decode the audio stream. Check codecs, permissions and file integrity.",
                )?;
        }
        ensure!(
            flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
            "Media Foundation reported a decoder error"
        );
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            pcm = converter(&reader)?;
        }
        let before = samples.len();
        if let Some(sample) = sample {
            block.clear();
            convert(sample, &mut pcm, &mut block)?;
            append(&mut samples, &block, timestamp)?;
        }
        if samples.len() > last + 4 * RATE {
            last = samples.len();
            progress((last / 16) as u64, length);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
        stalled = if samples.len() == before {
            stalled + 1
        } else {
            0
        };
        ensure!(
            stalled < 1000,
            "The decoder stopped producing timed audio. Try a WAV file."
        );
    }
    ensure!(
        !samples.is_empty(),
        "The selected file contains no decodable audio"
    );
    progress((samples.len() / 16) as u64, length);
    Ok(samples)
}

#[cfg(test)]
pub fn in_memory_media(bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<i16>> {
    use windows::Win32::System::Com::{STREAM_SEEK_SET, StructuredStorage::CreateStreamOnHGlobal};
    foundation(|| unsafe {
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let mut written = 0;
        stream
            .Write(
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                Some(&mut written),
            )
            .ok()?;
        ensure!(written as usize == bytes.len(), "Incomplete synthetic file");
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let source = MFCreateMFByteStreamOnStream(&stream)?;
        decode(&source, cancel, |_, _| {})
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio;

    #[test]
    fn native_decoder_reads_synthetic_wave_and_honors_cancellation() -> Result<()> {
        let samples: Vec<_> = (0..RATE * 3)
            .map(|i| (12000. * (i as f32 * 0.1).sin()) as i16)
            .collect();
        let bytes = audio::wave(&samples)?;
        let decoded = in_memory_media(&bytes, &AtomicBool::new(false))?;
        assert_eq!(samples.len(), decoded.len());
        assert!(
            samples
                .iter()
                .zip(&decoded)
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
        let peaks = waveform(&decoded);
        assert_eq!(peaks.len(), 75);
        assert!(peaks.iter().all(|&p| (0.35..0.38).contains(&p)));
        let error = in_memory_media(&bytes, &AtomicBool::new(true)).unwrap_err();
        assert!(error.to_string().contains("Cancelled"));
        Ok(())
    }

    #[test]
    fn native_decoder_extracts_the_audio_track_from_a_video_container() -> Result<()> {
        fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut bytes = tag.to_vec();
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(data);
            if !bytes.len().is_multiple_of(2) {
                bytes.push(0);
            }
            bytes
        }
        fn numbers(fields: &[u32]) -> Vec<u8> {
            fields.iter().flat_map(|n| n.to_le_bytes()).collect()
        }
        // A two-second, 2×2 uncompressed AVI. Video is stream zero; stream
        // one carries PCM. All RIFF chunks are made in memory for this test.
        let mut header = b"hdrl".to_vec();
        header.extend(chunk(
            b"avih",
            &numbers(&[1_000_000, 32_016, 0, 16, 2, 0, 2, 32_000, 2, 2, 0, 0, 0, 0]),
        ));
        let mut video = b"strl".to_vec();
        video.extend(chunk(
            b"strh",
            &numbers(&[
                u32::from_le_bytes(*b"vids"),
                u32::from_le_bytes(*b"DIB "),
                0,
                0,
                0,
                1,
                1,
                0,
                2,
                16,
                u32::MAX,
                0,
                0,
                0x0002_0002,
            ]),
        ));
        video.extend(chunk(
            b"strf",
            &numbers(&[40, 2, 2, 0x0018_0001, 0, 16, 0, 0, 0, 0]),
        ));
        header.extend(chunk(b"LIST", &video));
        let mut sound = b"strl".to_vec();
        sound.extend(chunk(
            b"strh",
            &numbers(&[
                u32::from_le_bytes(*b"auds"),
                0,
                0,
                0,
                0,
                2,
                32_000,
                0,
                32_000,
                32_000,
                u32::MAX,
                2,
                0,
                0,
            ]),
        ));
        sound.extend(chunk(b"strf", &audio::wave(&[])?[20..36]));
        header.extend(chunk(b"LIST", &sound));
        let mut movie = b"movi".to_vec();
        let mut index = Vec::new();
        for value in [1000i16, -2000i16] {
            let wave = value.to_le_bytes().repeat(RATE);
            for (id, bytes) in [(b"00db", &[0u8; 16][..]), (b"01wb", wave.as_slice())] {
                index.extend(id);
                index.extend(numbers(&[16, movie.len() as u32, bytes.len() as u32]));
                movie.extend(chunk(id, bytes));
            }
        }
        let mut file = b"AVI ".to_vec();
        file.extend(chunk(b"LIST", &header));
        file.extend(chunk(b"LIST", &movie));
        file.extend(chunk(b"idx1", &index));
        let decoded = in_memory_media(&chunk(b"RIFF", &file), &AtomicBool::new(false))?;
        // The native AVI reader can round its final packet by a few ms.
        assert!(decoded.len().abs_diff(RATE * 2) <= RATE / 100);
        assert_eq!(decoded[RATE / 2], 1000);
        assert_eq!(decoded[RATE * 3 / 2], -2000);
        Ok(())
    }

    #[test]
    fn delayed_audio_is_padded_without_doubling_overlaps() -> Result<()> {
        let mut pcm = vec![];
        append(&mut pcm, &[1; RATE], 5_000_000)?;
        assert_eq!(pcm.len(), 24_000);
        assert_eq!(pcm[7999], 0);
        append(&mut pcm, &[2; RATE], 10_000_000)?;
        assert_eq!(pcm.len(), 32_000);
        assert_eq!(pcm[24_000], 2);
        assert!(append(&mut pcm, &[0], i64::MAX).is_err());
        Ok(())
    }
}
