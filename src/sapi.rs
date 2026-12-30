use crate::{audio, speech::Phrase};
use anyhow::{Context, Result, ensure};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Globalization::LCIDToLocaleName,
        Media::Speech::*,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, STREAM_SEEK_SET,
            StructuredStorage::CreateStreamOnHGlobal,
        },
    },
    core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, w},
};

#[derive(Clone)]
pub struct Engine {
    id: String,
    pub label: String,
}

pub fn apartment<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _com = Apartment;
    work()
}

pub unsafe fn owned_text(ptr: PWSTR) -> Result<String> {
    ensure!(!ptr.is_null(), "Windows returned an empty string pointer");
    let text = unsafe { ptr.to_string() };
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    Ok(text?)
}

fn language(id: &str) -> String {
    let mut locale = [0u16; 85];
    if let Ok(lcid) = u32::from_str_radix(id, 16) {
        let len = unsafe { LCIDToLocaleName(lcid, Some(&mut locale), 0) };
        if len > 1 {
            return String::from_utf16_lossy(&locale[..(len - 1) as usize]);
        }
    }
    id.to_owned()
}

fn tokens(category: PCWSTR) -> Result<Vec<(Engine, ISpObjectToken)>> {
    unsafe {
        let registry: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER)?;
        registry.SetId(category, false)?;
        let list = registry.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
        let mut count = 0;
        list.GetCount(&mut count)?;
        let mut result = Vec::new();
        for i in 0..count {
            let token = list.Item(i)?;
            let Ok(attributes) = token.OpenKey(w!("Attributes")) else {
                continue;
            };
            let Ok(vendor) = attributes.GetStringValue(w!("Vendor")) else {
                continue;
            };
            if !owned_text(vendor)?.eq_ignore_ascii_case("Microsoft") {
                continue;
            }
            let Ok(names) = attributes.GetStringValue(w!("Language")) else {
                continue;
            };
            let tags = owned_text(names)?
                .split(';')
                .map(language)
                .collect::<Vec<_>>()
                .join(", ");
            let name = owned_text(token.GetStringValue(PCWSTR::null())?)?;
            result.push((
                Engine {
                    id: owned_text(token.GetId()?)?,
                    label: format!("{tags}  ·  {name}"),
                },
                token,
            ));
        }
        Ok(result)
    }
}

pub fn engines() -> Result<Vec<Engine>> {
    apartment(|| {
        Ok(tokens(SPCAT_RECOGNIZERS)?
            .into_iter()
            .map(|(e, _)| e)
            .collect())
    })
    .context("Cannot list Windows desktop speech languages")
}

fn memory_stream(samples: &[i16]) -> Result<ISpStream> {
    const WAVE_FORMAT: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
    unsafe {
        let base = CreateStreamOnHGlobal(Default::default(), true)?;
        if !samples.is_empty() {
            let size = u32::try_from(std::mem::size_of_val(samples))?;
            let mut written = 0;
            base.Write(samples.as_ptr().cast(), size, Some(&mut written))
                .ok()?;
            ensure!(written == size, "Incomplete speech buffer");
            base.Seek(0, STREAM_SEEK_SET, None)?;
        }
        let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_INPROC_SERVER)?;
        stream.SetBaseStream(&base, &WAVE_FORMAT, &audio::format())?;
        Ok(stream)
    }
}

struct Event(SPEVENT);

impl Event {
    fn kind(&self) -> SPEVENTENUM {
        SPEVENTENUM(self.0._bitfield & 0xffff)
    }

    fn parameter(&self) -> SPEVENTLPARAMTYPE {
        SPEVENTLPARAMTYPE(self.0._bitfield >> 16)
    }

    fn phrase(&self) -> Result<Phrase> {
        ensure!(
            self.parameter() == SPET_LPARAM_IS_OBJECT,
            "Unexpected speech event"
        );
        let raw = self.0.lParam.0 as *mut std::ffi::c_void;
        unsafe {
            let object = IUnknown::from_raw_borrowed(&raw).context("No speech result")?;
            let result: ISpRecoResult = object.cast()?;
            let mut times = SPRECORESULTTIMES::default();
            result.GetResultTimes(&mut times)?;
            let mut text = PWSTR::null();
            result.GetText(0, SPPR_ALL_ELEMENTS.0 as u32, true, &mut text, None)?;
            Ok(Phrase {
                start: times.ullStart / 10_000,
                end: times
                    .ullStart
                    .saturating_add(times.ullLength)
                    .div_ceil(10_000),
                text: owned_text(text)?.trim().to_owned(),
            })
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // GetEvents transfers the queued reference, including events we ignore.
        let raw = self.0.lParam.0 as *mut std::ffi::c_void;
        if !raw.is_null() {
            unsafe {
                match self.parameter() {
                    SPET_LPARAM_IS_OBJECT | SPET_LPARAM_IS_TOKEN => drop(IUnknown::from_raw(raw)),
                    SPET_LPARAM_IS_STRING | SPET_LPARAM_IS_POINTER => CoTaskMemFree(Some(raw)),
                    _ => {}
                }
            }
        }
    }
}

struct Session(ISpRecognizer);

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.SetRecoState(SPRST_INACTIVE_WITH_PURGE);
        }
    }
}

pub fn recognize(
    engine: &Engine,
    samples: &[i16],
    cancel: &AtomicBool,
    mut preview: impl FnMut(&str),
) -> Result<Vec<Phrase>> {
    apartment(|| {
        let (_, token) = tokens(SPCAT_RECOGNIZERS)?
            .into_iter()
            .find(|(e, _)| e.id == engine.id)
            .context("The selected speech language is unavailable. Refresh the language list.")?;
        let session =
            Session(unsafe { CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)? });
        let recognizer = &session.0;
        let stream = memory_stream(samples)?;
        let mask = [
            SPEI_RESERVED1,
            SPEI_RESERVED2,
            SPEI_RECOGNITION,
            SPEI_HYPOTHESIS,
            SPEI_END_SR_STREAM,
        ]
        .into_iter()
        .fold(0u64, |bits, e| bits | (1u64 << e.0));
        let context;
        let grammar;
        unsafe {
            recognizer.SetRecognizer(&token)?;
            recognizer.SetRecoState(SPRST_INACTIVE)?;
            for property in [
                SPPROP_ADAPTATION_ON,
                SPPROP_PERSISTED_BACKGROUND_ADAPTATION,
                SPPROP_PERSISTED_LANGUAGE_MODEL_ADAPTATION,
            ] {
                let _ = recognizer.SetPropertyNum(property, 0);
            }
            // There is no default-device fallback: only this finite PCM stream is eligible.
            recognizer
                .SetInput(&stream, true)
                .context("This recognizer cannot use the PCM stream")?;
            context = recognizer.CreateRecoContext()?;
            grammar = context.CreateGrammar(1)?;
            context.SetNotifyWin32Event()?;
            context.SetInterest(mask, mask)?;
            grammar
                .LoadDictation(PCWSTR::null(), SPLO_STATIC)
                .context("Windows has no offline dictation grammar for this language")?;
            ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
            grammar.SetDictationState(SPRS_ACTIVE)?;
            recognizer.SetRecoState(SPRST_ACTIVE)?;
        }
        let mut phrases = Vec::new();
        let began = Instant::now();
        let limit = Duration::from_secs(30 + samples.len() as u64 * 4 / audio::RATE as u64);
        loop {
            ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
            ensure!(
                began.elapsed() < limit,
                "Windows speech timed out. Try another language or whisper.cpp."
            );
            unsafe { context.WaitForNotifyEvent(40)? };
            for _ in 0..64 {
                let mut event = Event(SPEVENT::default());
                let mut count = 0;
                unsafe { context.GetEvents(1, &mut event.0, &mut count)? };
                if count == 0 {
                    break;
                }
                match event.kind() {
                    SPEI_HYPOTHESIS => {
                        if let Ok(p) = event.phrase() {
                            preview(&p.text);
                        }
                    }
                    SPEI_RECOGNITION => {
                        let p = event.phrase()?;
                        if !p.text.is_empty() {
                            phrases.push(p);
                        }
                    }
                    SPEI_END_SR_STREAM => {
                        HRESULT(event.0.lParam.0 as i32)
                            .ok()
                            .context("Windows speech stopped unexpectedly")?;
                        return Ok(phrases);
                    }
                    _ => {}
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::STREAM_SEEK_END;

    fn synthetic_voice() -> Result<Option<Vec<i16>>> {
        apartment(|| unsafe {
            let Some((_, token)) = tokens(SPCAT_VOICES)?
                .into_iter()
                .find(|(e, _)| e.label.contains("en-US"))
            else {
                return Ok(None);
            };
            let stream = memory_stream(&[])?;
            let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER)?;
            voice.SetOutput(&stream, false)?;
            voice.SetVoice(&token)?;
            voice.Speak(
                w!("Good morning. I will send the meeting notes after lunch."),
                SPF_IS_NOT_XML.0 as u32,
                None,
            )?;
            let base = stream.GetBaseStream()?;
            let mut size = 0;
            base.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
            ensure!(
                (10_000..1_000_000).contains(&size) && size % 2 == 0,
                "Invalid synthetic speech"
            );
            base.Seek(0, STREAM_SEEK_SET, None)?;
            let mut samples = vec![0i16; size as usize / 2];
            let mut read = 0;
            base.Read(samples.as_mut_ptr().cast(), size as u32, Some(&mut read))
                .ok()?;
            assert_eq!(read as u64, size);
            Ok(Some(samples))
        })
    }

    #[test]
    fn in_memory_voice_to_offline_dictation() -> Result<()> {
        let Some(engine) = engines()?.into_iter().find(|e| e.label.contains("en-US")) else {
            eprintln!("No US English offline recognizer; skipping SAPI integration");
            return Ok(());
        };
        let Some(pcm) = synthetic_voice()? else {
            eprintln!("No US English desktop voice; skipping SAPI integration");
            return Ok(());
        };
        use crate::{
            document::{Document, Format, Track},
            generate, media,
            speech::Engine,
        };
        let cancel = AtomicBool::new(false);
        let decoded = media::in_memory_media(&audio::wave(&pcm)?, &cancel)?;
        let generated = generate::generate(
            &Engine::Windows(engine),
            &decoded,
            42,
            std::path::Path::new("."),
            &cancel,
            |_, _, _| {},
        )?;
        let srt = generated.encode(Format::Srt, Track::Original)?;
        let phrases = Document::decode(&srt, Format::Srt)?.cues;
        println!("Synthesized speech to SRT: {}", String::from_utf8(srt)?);
        let text = phrases
            .iter()
            .map(|p| p.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            ["morning", "meeting", "notes", "lunch"]
                .iter()
                .any(|word| text.contains(word))
        );
        assert!(
            phrases
                .iter()
                .all(|p| p.start < p.end && p.end <= pcm.len() as u64 / 16 + 100)
        );
        Ok(())
    }
}
