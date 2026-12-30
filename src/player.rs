use crate::{audio, media::Media, sapi};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Media::Audio::*,
    System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance},
};

#[derive(Default)]
pub struct Player {
    pub cursor: u64,
    active: Option<Playback>,
}

enum Playback {
    Audio {
        stop: Arc<AtomicBool>,
        position: Arc<AtomicU64>,
        result: Receiver<Result<()>>,
    },
    Silent {
        began: Instant,
        start: u64,
        end: u64,
    },
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Self::Audio { stop, .. } = self {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Player {
    pub fn playing(&self) -> bool {
        self.active.is_some()
    }
    pub fn pause(&mut self) {
        self.active = None;
    }
    pub fn seek(&mut self, ms: u64) {
        self.pause();
        self.cursor = ms;
    }

    pub fn play(&mut self, start: u64, end: u64, media: Option<&Media>) -> Result<()> {
        self.pause();
        let end = media.map_or(end, |m| end.min(m.duration()));
        ensure!(
            start < end,
            "The playhead is outside this range. Seek to a cue inside the audio."
        );
        self.cursor = start;
        self.active = Some(if let Some(media) = media {
            let pcm = media.pcm.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let position = Arc::new(AtomicU64::new(start));
            let (tx, result) = mpsc::channel();
            let control = Playback::Audio {
                stop: stop.clone(),
                position: position.clone(),
                result,
            };
            thread::Builder::new()
                .name("Subtitle playback".into())
                .spawn(move || {
                    let from = start as usize * 16;
                    let to = (end as usize * 16).min(pcm.len());
                    let result = render(&pcm[from..to], start, &stop, &position).context(
                        "Playback failed. Check the default Windows output or use silent preview.",
                    );
                    let _ = tx.send(result);
                })?;
            control
        } else {
            Playback::Silent {
                began: Instant::now(),
                start,
                end,
            }
        });
        Ok(())
    }

    pub fn tick(&mut self) -> Result<()> {
        match self.active.as_ref() {
            Some(Playback::Silent { began, start, end }) => {
                self.cursor = (*start + began.elapsed().as_millis() as u64).min(*end);
                if self.cursor == *end {
                    self.pause();
                }
            }
            Some(Playback::Audio {
                position, result, ..
            }) => {
                self.cursor = position.load(Ordering::Relaxed);
                match result.try_recv() {
                    Ok(result) => {
                        self.pause();
                        result?;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.pause();
                        anyhow::bail!("Audio playback interrupted");
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            None => {}
        }
        Ok(())
    }
}

struct Output(IAudioClient);

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}

fn render(pcm: &[i16], start: u64, stop: &AtomicBool, cursor: &AtomicU64) -> Result<()> {
    sapi::apartment(|| unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let endpoint = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000,
            0,
            &audio::format(),
            None,
        )?;
        let capacity = client.GetBufferSize()? as usize;
        ensure!(capacity > 0, "No playback buffer available");
        let sink: IAudioRenderClient = client.GetService()?;
        let output = Output(client);
        let mut written = 0usize;
        let mut started = false;
        let mut changed = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let pending = output.0.GetCurrentPadding()? as usize;
            let played = written.saturating_sub(pending);
            let position = start + played as u64 / 16;
            if cursor.swap(position, Ordering::Relaxed) != position {
                changed = Instant::now();
            }
            ensure!(
                changed.elapsed() < Duration::from_secs(5),
                "Audio output is not advancing"
            );
            if played == pcm.len() {
                break;
            }
            let frames = capacity.saturating_sub(pending).min(pcm.len() - written);
            if frames > 0 {
                let destination = sink.GetBuffer(frames as u32)?;
                ensure!(!destination.is_null(), "Missing playback buffer");
                std::ptr::copy_nonoverlapping(
                    pcm[written..].as_ptr().cast::<u8>(),
                    destination,
                    frames * 2,
                );
                sink.ReleaseBuffer(frames as u32, 0)?;
                written += frames;
                if !started {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    output.0.Start()?;
                    started = true;
                }
            }
            thread::sleep(Duration::from_millis(7));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_preview_is_bounded_and_seeking_stops_playback() -> Result<()> {
        let mut player = Player::default();
        assert!(player.play(10, 10, None).is_err());
        player.play(200, 800, None)?;
        player.seek(640);
        assert!(!player.playing());
        assert_eq!(player.cursor, 640);
        player.active = Some(Playback::Silent {
            began: Instant::now() - Duration::from_secs(2),
            start: 300,
            end: 900,
        });
        player.tick()?;
        assert_eq!(player.cursor, 900);
        assert!(!player.playing());
        Ok(())
    }
}
