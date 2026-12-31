use crate::{
    document::{Cue, Document, Format, Issue, Track},
    files,
    generate::{self, Alignment},
    media::Media,
    speech::Engine,
};
use anyhow::{Context, Result, ensure};
use pulse_ui::{Latest, egui};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
};

pub enum Work {
    Open(PathBuf),
    Media(PathBuf),
    Generate {
        engine: Engine,
        pcm: Arc<Vec<i16>>,
        width: usize,
        dir: PathBuf,
        align: Option<Vec<Cue>>,
    },
    ImportTranslation(PathBuf, usize),
    Save {
        path: PathBuf,
        document: Document,
        format: Format,
        track: Track,
    },
    Check(Document, Track, Option<u64>),
}

pub enum Done {
    Loaded(PathBuf, Document),
    Decoded(Media),
    Generated(Document),
    Translated(Alignment),
    Saved(PathBuf, bool),
    Checked(Vec<Issue>),
}

pub struct Progress {
    pub ratio: Option<f32>,
    pub detail: String,
}

pub struct Job {
    pub label: &'static str,
    pub updates: Arc<Latest<Progress>>,
    pub result: Receiver<Result<Done>>,
    pub cancellable: bool,
    stop: Arc<AtomicBool>,
}

impl Job {
    pub fn start(ctx: &egui::Context, work: Work) -> Result<Self> {
        let label = match &work {
            Work::Open(_) => "Reading subtitles",
            Work::Media(_) => "Decoding audio",
            Work::Generate { .. } => "Recognizing speech",
            Work::ImportTranslation(..) => "Reading translations",
            Work::Save { .. } => "Writing a new file",
            Work::Check(..) => "Checking cue quality",
        };
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        let updates = Latest::new(&ctx);
        let stop = Arc::new(AtomicBool::new(false));
        let job = Self {
            label,
            result,
            updates: updates.clone(),
            stop: stop.clone(),
            cancellable: !matches!(work, Work::Save { .. }),
        };
        thread::Builder::new()
            .name(format!("Subtitle: {label}"))
            .spawn(move || {
                let result = work.run(&stop, &updates);
                let _ = send.send(result);
                ctx.request_repaint();
            })?;
        Ok(job)
    }
    pub fn cancel(&self) {
        if self.cancellable {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Work {
    fn run(self, stop: &AtomicBool, updates: &Latest<Progress>) -> Result<Done> {
        match self {
            Work::Open(path) => {
                let doc =
                    Document::load(&path).context("Could not open the selected subtitle file")?;
                Ok(Done::Loaded(path, doc))
            }
            Work::ImportTranslation(path, count) => {
                let doc = Document::load(&path)?;
                ensure!(
                    doc.cues.len() == count,
                    "Expected {count} cues, found {}. Order-based import requires the same number of cues.",
                    doc.cues.len()
                );
                let text: Vec<_> = doc.cues.into_iter().map(|c| c.text).collect();
                ensure!(
                    text.iter().all(|s| !s.trim().is_empty()),
                    "This translation contains empty cues. Fill them and retry."
                );
                Ok(Done::Translated(Alignment { text, distant: 0 }))
            }
            Work::Media(path) => Ok(Done::Decoded(Media::open(&path, stop, |ms, len| {
                updates.post(Progress {
                    ratio: len.map(|total| ms as f32 / total as f32),
                    detail: format!("{} decoded", files::clock(ms)),
                });
            })?)),
            Work::Generate {
                engine,
                pcm,
                width,
                dir,
                align,
            } => {
                let doc =
                    generate::generate(&engine, &pcm, width, &dir, stop, |ms, total, count| {
                        updates.post(Progress {
                            ratio: Some(ms as f32 / total as f32),
                            detail: format!(
                                "{} of {}  ·  {count} cues",
                                files::clock(ms),
                                files::clock(total)
                            ),
                        });
                    })?;
                if let Some(original) = align {
                    Ok(Done::Translated(generate::align(&original, &doc.cues)?))
                } else {
                    Ok(Done::Generated(doc))
                }
            }
            Work::Save {
                path,
                document,
                format,
                track,
            } => {
                let bytes = document.encode(format, track)?;
                let complete = format == Format::Project
                    || (track == Track::Original
                        && document.cues.iter().all(|c| c.translation.is_empty())
                        && (format == Format::Vtt || !document.has_vtt_metadata()));
                files::save_new(&path, &bytes)?;
                Ok(Done::Saved(path, complete))
            }
            Work::Check(doc, track, media_end) => Ok(Done::Checked(doc.issues(track, media_end))),
        }
    }
}
