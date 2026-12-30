use crate::{audio, files, sapi};
use anyhow::{Context, Result, bail, ensure};
use pulse_ui::{Palette, egui, small};
use serde::Deserialize;
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq)]
pub struct Phrase {
    pub start: u64,
    pub end: u64,
    pub text: String,
}

#[derive(Clone)]
pub struct Whisper {
    executable: PathBuf,
    model: PathBuf,
    language: &'static str,
    translate: bool,
}

pub enum Engine {
    Windows(sapi::Engine),
    Whisper(Whisper),
}

impl Engine {
    pub fn validate(&self) -> Result<()> {
        if let Self::Whisper(config) = self {
            files::local_file(&config.executable)?;
            files::local_file(&config.model)?;
            ensure!(
                files::extension(&config.executable) == "exe",
                "Select a local .exe, not a script"
            );
            ensure!(
                files::extension(&config.model) == "bin",
                "Select a whisper.cpp .bin model"
            );
            let model = config
                .model
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            ensure!(
                !(model.contains(".en.") || model.contains(".en-"))
                    || (!config.translate && matches!(config.language, "en" | "auto")),
                "Choose a multilingual model, not an English-only .en model."
            );
            ensure!(
                !config.translate || !model.contains("turbo"),
                "Choose a multilingual non-turbo model for translation."
            );
        }
        Ok(())
    }

    pub fn run(
        &self,
        pcm: &[i16],
        dir: &Path,
        cancel: &AtomicBool,
        preview: impl FnMut(&str),
    ) -> Result<Vec<Phrase>> {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let mut output = match self {
            Self::Windows(engine) => sapi::recognize(engine, pcm, cancel, preview)?,
            Self::Whisper(config) => config.run(pcm, dir, cancel)?,
        };
        let duration = (pcm.len() as u64).div_ceil(16);
        for phrase in &mut output {
            phrase.end = phrase.end.min(duration);
            ensure!(
                phrase.start < phrase.end,
                "The recognizer returned an invalid timestamp"
            );
        }
        Ok(output)
    }
}

#[derive(Deserialize)]
struct Transcript {
    transcription: Vec<Recognition>,
}

#[derive(Deserialize)]
struct Recognition {
    offsets: Offsets,
    text: String,
}

#[derive(Deserialize)]
struct Offsets {
    from: u64,
    to: u64,
}

fn parse_json(bytes: &[u8]) -> Result<Vec<Phrase>> {
    let data: Transcript = serde_json::from_slice(bytes)
        .context("Expected whisper.cpp JSON output with millisecond offsets")?;
    let mut phrases = Vec::new();
    for item in data.transcription {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        ensure!(
            item.offsets.from < item.offsets.to,
            "Invalid whisper.cpp segment duration"
        );
        ensure!(
            !text.contains('\0'),
            "Invalid character in recognition result"
        );
        phrases.push(Phrase {
            start: item.offsets.from,
            end: item.offsets.to,
            text: text.into(),
        });
    }
    Ok(phrases)
}

impl Whisper {
    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .current_dir(dir)
            .arg("-m")
            .arg(&self.model)
            .args([
                "-l",
                self.language,
                "-f",
                "speech.wav",
                "-oj",
                "-of",
                "result",
                "-np",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if self.translate {
            command.arg("-tr");
        }
        command
    }

    fn run(&self, pcm: &[i16], dir: &Path, cancel: &AtomicBool) -> Result<Vec<Phrase>> {
        let scratch = tempfile::Builder::new()
            .prefix("speech-")
            .tempdir_in(dir)
            .context("Cannot create a private working folder")?;
        let base = scratch.path();
        fs::write(base.join("speech.wav"), audio::wave(pcm)?)?;
        let log = base.join("diagnostic.txt");
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let mut process = self.command(base).stderr(fs::File::create(&log)?)
            .spawn().context("Cannot launch the selected whisper.cpp CLI. Check its architecture and supporting DLLs.")?;
        let began = Instant::now();
        let timeout = Duration::from_secs(120 + (pcm.len() / audio::RATE) as u64 * 8);
        let status = loop {
            match process.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if !cancel.load(Ordering::Relaxed) && began.elapsed() < timeout => {
                    thread::sleep(Duration::from_millis(40));
                }
                other => {
                    let _ = process.kill();
                    let _ = process.wait();
                    other.context("Failed to check whisper.cpp")?;
                    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
                    bail!("whisper.cpp timed out. Try a smaller model.");
                }
            }
        };
        if !status.success() {
            let bytes = files::read_limited(&log, 1_048_576).unwrap_or_default();
            let message = String::from_utf8_lossy(&bytes)
                .lines()
                .rev()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("Check model compatibility and CLI dependencies.")
                .chars()
                .take(300)
                .collect::<String>();
            bail!("whisper.cpp failed ({status}): {message}");
        }
        let result = files::read_limited(&base.join("result.json"), 8 * 1_048_576)
            .context("No readable result. Use a current whisper-cli.exe with -oj support and a matching model.")?;
        let phrases = parse_json(&result)?;
        scratch
            .close()
            .context("Cannot remove the speech working folder. Check the app data directory.")?;
        Ok(phrases)
    }
}

const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Detect automatically"),
    ("en", "English"),
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("hy", "Armenian"),
    ("as", "Assamese"),
    ("az", "Azerbaijani"),
    ("ba", "Bashkir"),
    ("eu", "Basque"),
    ("be", "Belarusian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("br", "Breton"),
    ("bg", "Bulgarian"),
    ("my", "Burmese"),
    ("yue", "Cantonese"),
    ("ca", "Catalan"),
    ("zh", "Chinese"),
    ("hr", "Croatian"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("et", "Estonian"),
    ("fo", "Faroese"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("ka", "Georgian"),
    ("de", "German"),
    ("el", "Greek"),
    ("gu", "Gujarati"),
    ("ht", "Haitian Creole"),
    ("ha", "Hausa"),
    ("haw", "Hawaiian"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("jw", "Javanese"),
    ("kn", "Kannada"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("ko", "Korean"),
    ("lo", "Lao"),
    ("la", "Latin"),
    ("lv", "Latvian"),
    ("ln", "Lingala"),
    ("lt", "Lithuanian"),
    ("lb", "Luxembourgish"),
    ("mk", "Macedonian"),
    ("mg", "Malagasy"),
    ("ms", "Malay"),
    ("ml", "Malayalam"),
    ("mt", "Maltese"),
    ("mi", "Māori"),
    ("mr", "Marathi"),
    ("mn", "Mongolian"),
    ("ne", "Nepali"),
    ("no", "Norwegian"),
    ("nn", "Norwegian Nynorsk"),
    ("oc", "Occitan"),
    ("ps", "Pashto"),
    ("fa", "Persian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("pa", "Punjabi"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sa", "Sanskrit"),
    ("sr", "Serbian"),
    ("sn", "Shona"),
    ("sd", "Sindhi"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("es", "Spanish"),
    ("su", "Sundanese"),
    ("sw", "Swahili"),
    ("sv", "Swedish"),
    ("tl", "Tagalog"),
    ("tg", "Tajik"),
    ("ta", "Tamil"),
    ("tt", "Tatar"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("bo", "Tibetan"),
    ("tr", "Turkish"),
    ("tk", "Turkmen"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("cy", "Welsh"),
    ("yi", "Yiddish"),
    ("yo", "Yoruba"),
];

#[derive(Default)]
pub struct Setup {
    engines: Vec<sapi::Engine>,
    selected: usize,
    pub whisper: bool,
    pub translate: bool,
    language: usize,
    executable: Option<PathBuf>,
    model: Option<PathBuf>,
    engine_error: Option<String>,
}

impl Setup {
    pub fn update(&mut self, result: Result<Vec<sapi::Engine>>) {
        let previous = self.engines.get(self.selected).map(|e| e.label.clone());
        self.engine_error = result.as_ref().err().map(|e| format!("{e:#}"));
        self.engines = result.unwrap_or_default();
        self.selected = self
            .engines
            .iter()
            .position(|e| Some(&e.label) == previous.as_ref())
            .unwrap_or(0);
    }

    pub fn engine(&self) -> Result<Engine> {
        if self.whisper {
            Ok(Engine::Whisper(Whisper {
                executable: self
                    .executable
                    .clone()
                    .context("Choose a trusted whisper-cli.exe")?,
                model: self
                    .model
                    .clone()
                    .context("Choose a matching local .bin model")?,
                language: LANGUAGES[self.language].0,
                translate: self.translate,
            }))
        } else {
            Ok(Engine::Windows(
                self.engines
                    .get(self.selected)
                    .context("Choose an installed Windows speech language")?
                    .clone(),
            ))
        }
    }

    pub fn description(&self) -> &str {
        if self.whisper {
            if self.translate {
                "whisper.cpp  ·  English translation"
            } else {
                "whisper.cpp  ·  Transcribe"
            }
        } else {
            self.engines
                .get(self.selected)
                .map_or("No Windows speech language", |e| e.label.as_str())
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, t: Palette) -> bool {
        let mut refresh = false;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.whisper, false, "Windows speech");
            ui.selectable_value(&mut self.whisper, true, "whisper.cpp");
            if !self.whisper && ui.button("Refresh languages").clicked() {
                refresh = true;
            }
        });
        if self.whisper {
            ui.label(small(t, "Only choose software you trust. It runs with your privileges and receives a temporary WAV. Paths are not remembered after exit."));
            picker(
                ui,
                "Choose CLI…",
                &mut self.executable,
                "exe",
                "whisper-cli.exe",
            );
            picker(
                ui,
                "Choose model…",
                &mut self.model,
                "bin",
                "Multilingual ggml-*.bin",
            );
            ui.horizontal_wrapped(|ui| {
                ui.label("Spoken language");
                egui::ComboBox::from_id_salt("source-language")
                    .width(185.)
                    .selected_text(LANGUAGES[self.language].1)
                    .show_ui(ui, |ui| {
                        for (i, &(code, name)) in LANGUAGES.iter().enumerate() {
                            ui.selectable_value(&mut self.language, i, name)
                                .on_hover_text(code);
                        }
                    });
                ui.checkbox(&mut self.translate, "Translate speech to English");
            });
            if self.translate {
                ui.label(small(t, "Use a multilingual, non-turbo model. Translation replaces transcription; the spoken language is the input."));
            }
        } else if self.engines.is_empty() {
            if let Some(message) = &self.engine_error {
                ui.colored_label(t.danger, message);
            }
            ui.label("No Microsoft desktop recognizer found. Check installed Windows speech language packs or select whisper.cpp above.");
        } else {
            egui::ComboBox::from_id_salt("desktop-language")
                .selected_text(self.description())
                .width((ui.available_width() - 8.).min(590.))
                .truncate()
                .show_ui(ui, |ui| {
                    for (i, engine) in self.engines.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, i, &engine.label);
                    }
                });
            ui.label(small(t, "Offline desktop dictation in the selected language. For translation, choose whisper.cpp."));
        }
        refresh
    }
}

fn picker(ui: &mut egui::Ui, label: &str, path: &mut Option<PathBuf>, ext: &str, hint: &str) {
    ui.horizontal(|ui| {
        if ui.button(label).clicked()
            && let Some(p) = rfd::FileDialog::new().add_filter(hint, &[ext]).pick_file()
        {
            *path = Some(p);
        }
        if let Some(p) = path {
            let file = p.file_name().unwrap_or_default().to_string_lossy();
            ui.add(egui::Label::new(file).truncate())
                .on_hover_text(p.display().to_string());
        } else {
            ui.weak(hint);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_translation_uses_distinct_arguments_and_explicit_model() {
        let config = Whisper {
            executable: r"C:\Local Tools\whisper-cli.exe".into(),
            model: r"C:\Models & Data\ggml-medium.bin".into(),
            language: "es",
            translate: true,
        };
        let command = config.command(Path::new(r"C:\Local Audio"));
        assert_eq!(command.get_program(), config.executable);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[1], config.model);
        assert!(args.contains(&std::ffi::OsStr::new("-tr")));
        assert!(args.contains(&std::ffi::OsStr::new("es")));
    }

    #[test]
    fn multilingual_json_decodes_offsets_and_rejects_bad_intervals() -> Result<()> {
        let json = r#"{"transcription":[{"offsets":{"from":850,"to":1640},"text":"  Grüße!  "} ]}"#;
        assert_eq!(
            parse_json(json.as_bytes())?,
            [Phrase {
                start: 850,
                end: 1640,
                text: "Grüße!".into()
            }]
        );
        assert!(parse_json(json.replace("1640", "800").as_bytes()).is_err());
        Ok(())
    }
}
