//! Reuse the editor, parsers, Media Foundation decoder and SAPI pipeline.
#[path = r"..\..\..\src"]
mod subtitle {
    pub mod audio;
    pub mod document;
    pub mod edit;
    pub mod files;
    pub mod generate;
    pub mod media;
    pub mod sapi;
}
pub(crate) use subtitle::sapi;
pub use subtitle::sapi::{Engine as Recognizer, engines};
pub use subtitle::{audio, document, edit, files, generate, media};
pub mod transcript;

pub mod speech {
    use crate::{sapi, transcript::Whisper};
    use anyhow::{Result, ensure};
    use std::{
        path::Path,
        sync::atomic::{AtomicBool, Ordering},
    };

    pub struct Phrase {
        pub start: u64,
        pub end: u64,
        pub text: String,
    }

    pub enum Engine {
        Windows(sapi::Engine),
        Whisper(Whisper),
    }

    impl Engine {
        pub fn validate(&self) -> Result<()> {
            match self {
                Self::Windows(engine) => {
                    ensure!(!engine.label.is_empty(), "Select a speech language")
                }
                Self::Whisper(config) => config.validate()?,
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
            let mut phrases = match self {
                Self::Windows(engine) => sapi::recognize(engine, pcm, cancel, preview)?,
                Self::Whisper(config) => config.run(pcm, dir, cancel)?,
            };
            let length = (pcm.len() as u64).div_ceil(16);
            for phrase in &mut phrases {
                phrase.end = phrase.end.min(length);
                ensure!(phrase.start < phrase.end, "Invalid speech timing");
            }
            Ok(phrases)
        }
    }
}
