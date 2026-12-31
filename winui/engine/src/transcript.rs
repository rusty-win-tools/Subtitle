use crate::{
    audio,
    document::{Cue, Document, MAX_CUES, MAX_MS, MAX_TEXT},
    files,
    speech::Phrase,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    fs,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::HSTRING};

pub fn check_location(path: &Path) -> Result<()> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("Use a full local path")
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        bail!("Use a local drive, not a network or device path")
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    ensure!(
        path.is_absolute()
            && path.to_str().is_some_and(|value| value.len() <= 4096
                && !value[2..].contains(':')
                && !value.chars().any(char::is_control))
            && matches!(unsafe { GetDriveTypeW(&root) }, 2 | 3 | 5 | 6),
        "Choose a local drive"
    );
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part);
        match part {
            Component::Prefix(_) | Component::RootDir => {}
            Component::Normal(_) => ensure!(
                current.symlink_metadata()?.file_attributes()
                    & (0x400 | 0x1000 | 0x40000 | 0x400000)
                    == 0,
                "Choose a local path without links or offline placeholders"
            ),
            _ => bail!("Choose a full path without parent components"),
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Transcript {
    transcription: Vec<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    offsets: Offsets,
    text: String,
}

#[derive(Deserialize)]
struct Offsets {
    from: u64,
    to: u64,
}

fn parse(bytes: &[u8]) -> Result<Vec<Phrase>> {
    let data: Transcript =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .context("Expected whisper.cpp JSON with transcription and millisecond offsets")?;
    ensure!(
        data.transcription.len() <= MAX_CUES,
        "Too many transcript segments"
    );
    let mut phrases = Vec::new();
    for segment in data.transcription {
        let text = segment
            .text
            .trim()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        if text.is_empty() {
            continue;
        }
        let Offsets { from, to } = segment.offsets;
        ensure!(
            from < to && to <= MAX_MS,
            "Invalid transcript start or end time"
        );
        ensure!(
            text.len() <= MAX_TEXT && !text.contains('\0'),
            "Invalid or oversized transcript text"
        );
        phrases.push(Phrase {
            start: from,
            end: to,
            text,
        });
    }
    Ok(phrases)
}

pub fn load(path: &Path) -> Result<Document> {
    if files::extension(path) != "json" {
        return Document::load(path);
    }
    files::local_file(path)?;
    let phrases = parse(&files::read_limited(path, 8 * 1_048_576)?)?;
    ensure!(!phrases.is_empty(), "No timed speech in this transcript");
    let doc = Document::with_cues(
        phrases
            .into_iter()
            .map(|p| Cue::new(p.start, p.end, p.text))
            .collect(),
    );
    doc.check()?;
    Ok(doc)
}

#[derive(Deserialize)]
pub struct Whisper {
    executable: PathBuf,
    model: PathBuf,
    language: String,
    pub translate: bool,
}

impl Whisper {
    pub fn validate(&self) -> Result<()> {
        for path in [&self.executable, &self.model] {
            check_location(path)?;
            files::local_file(path)?;
            ensure!(path.metadata()?.len() > 0, "Choose regular non-empty files");
        }
        ensure!(
            self.executable
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("whisper-cli.exe")),
            "Choose a trusted local whisper-cli.exe"
        );
        let model = self
            .model
            .file_name()
            .context("Choose a model")?
            .to_string_lossy()
            .to_ascii_lowercase();
        ensure!(model.ends_with(".bin"), "Choose a whisper.cpp .bin model");
        ensure!(
            self.language == "auto"
                || ((2..=3).contains(&self.language.len())
                    && self.language.bytes().all(|c| c.is_ascii_lowercase())),
            "Use auto or a two- or three-letter language code"
        );
        ensure!(
            !(model.contains(".en.") || model.contains(".en-"))
                || !self.translate && matches!(self.language.as_str(), "en" | "auto"),
            "Use a multilingual model for this language"
        );
        ensure!(
            !self.translate || !model.contains("turbo"),
            "Use a multilingual non-turbo model for English translation"
        );
        Ok(())
    }

    pub(crate) fn run(&self, pcm: &[i16], dir: &Path, cancel: &AtomicBool) -> Result<Vec<Phrase>> {
        self.validate()?;
        let work = tempfile::Builder::new().prefix("speech-").tempdir_in(dir)?;
        fs::write(work.path().join("speech.wav"), audio::wave(pcm)?)?;
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let mut command = Command::new(&self.executable);
        command
            .current_dir(work.path())
            .arg("-m")
            .arg(&self.model)
            .args([
                "-l",
                &self.language,
                "-f",
                "speech.wav",
                "-oj",
                "-of",
                "result",
                "-np",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        if self.translate {
            command.arg("-tr");
        }
        let mut child = command
            .spawn()
            .context("Cannot start the chosen whisper.cpp CLI. Check its local dependencies")?;
        let started = Instant::now();
        let timeout = Duration::from_secs(120 + 8 * (pcm.len() / audio::RATE) as u64);
        loop {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    ensure!(
                        exit.success(),
                        "whisper.cpp failed ({exit}). Check language, model and CLI support for -oj"
                    );
                    break;
                }
                Ok(None) if !cancel.load(Ordering::Relaxed) && started.elapsed() < timeout => {
                    thread::sleep(Duration::from_millis(60))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    result.context("Cannot check the recognition process")?;
                    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
                    bail!("whisper.cpp timed out. Try a smaller model.");
                }
            }
        }
        let output = work.path().join("result.json");
        check_location(&output)?;
        files::local_file(&output)?;
        ensure!(
            !output.is_symlink()
                && output.canonicalize()?.parent() == Some(work.path().canonicalize()?.as_path()),
            "Expected a local result inside the speech working folder"
        );
        let phrases = parse(&files::read_limited(&output, 8 * 1_048_576)?)?;
        work.close()
            .context("Cannot remove working audio. Check the Subtitle preview profile")?;
        Ok(phrases)
    }
}
