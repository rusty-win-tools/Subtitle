use anyhow::{Context, Result, bail, ensure};
use rusty_subtitle_engine::{
    Recognizer,
    document::{Document, Format, MAX_CONTENT, MAX_MS, MAX_TEXT, Track, parse_time},
    edit::{Editor, Transform},
    engines, files, generate,
    media::{self, Media},
    speech, transcript,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
};
use unicode_segmentation::UnicodeSegmentation;

const PAGE: usize = 250;

enum Product {
    Media(Media),
    Cues(Document),
    Translated(generate::Alignment),
}

#[derive(Default)]
struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cues: AtomicU64,
    cancel: AtomicBool,
}

struct Task {
    progress: Arc<Progress>,
    handle: JoinHandle<Result<Product>>,
}

pub struct Engine {
    editor: Editor,
    serial: u64,
    query: String,
    name: String,
    media: Option<Media>,
    languages: Vec<Recognizer>,
    task: Option<Task>,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            editor: Editor::new(Document::default(), true),
            serial: 0,
            query: String::new(),
            name: "Untitled".into(),
            media: None,
            languages: vec![],
            task: None,
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.progress.cancel.store(true, Relaxed);
            let _ = task.handle.join();
        }
    }
}

fn text<'a>(request: &'a Value, key: &str) -> Result<&'a str> {
    request[key]
        .as_str()
        .with_context(|| format!("Missing {key}"))
}

fn local_path(request: &Value) -> Result<&Path> {
    let path = Path::new(text(request, "path")?);
    ensure!(crate::store::local(path), "Choose an ordinary local file");
    Ok(path)
}

fn validate_input(path: &Path) -> Result<&'static str> {
    transcript::check_location(path)?;
    files::local_file(path)?;
    let size = path.metadata()?.len();
    ensure!(size > 0, "Choose a non-empty file");
    let limit = match files::extension(path).as_str() {
        "srt" | "vtt" => 24,
        "rustysub" => 64,
        "json" => 8,
        ext if media::EXTENSIONS.contains(&ext) => {
            ensure!(
                size <= 512 * 1024_u64.pow(3),
                "Choose a media file up to 512 GiB"
            );
            return Ok("media");
        }
        _ => bail!(
            "Choose a supported media file, SRT, VTT, Rusty Subtitle project or whisper.cpp JSON"
        ),
    };
    ensure!(
        size <= limit * 1_048_576,
        "Input exceeds the {limit} MiB limit"
    );
    Ok("document")
}

fn matching(doc: &Document, query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..doc.cues.len()).collect();
    }
    let phrase = |value: &str| {
        value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let query = phrase(query);
    let contains = |s: &str| phrase(s).contains(&query);
    doc.cues
        .iter()
        .enumerate()
        .filter_map(|(i, cue)| (contains(&cue.text) || contains(&cue.translation)).then_some(i))
        .collect()
}

fn fill(editor: &mut Editor, aligned: generate::Alignment) -> Result<usize> {
    let mut cues = editor.doc.cues.clone();
    ensure!(
        !cues.is_empty() && aligned.text.len() == cues.len(),
        "Select an original track with matching cues"
    );
    for (cue, text) in cues.iter_mut().zip(aligned.text) {
        if !text.trim().is_empty() {
            cue.translation = text;
        }
    }
    editor.replace(0..cues.len(), cues, editor.selected, "Fill translations")?;
    Ok(aligned.distant)
}

fn track(request: &Value) -> Result<Track> {
    match request["track"].as_str() {
        Some("original") => Ok(Track::Original),
        Some("translation") => Ok(Track::Translation),
        Some("both") => Ok(Track::Both),
        _ => bail!("Choose original, translation or both tracks"),
    }
}

impl Engine {
    fn replace_document(&mut self, doc: Document, name: String, saved: bool) {
        self.editor = Editor::new(doc, saved);
        self.name = name;
        self.query.clear();
        self.serial += 1;
    }

    fn start(
        &mut self,
        work: impl FnOnce(&Progress) -> Result<Product> + Send + 'static,
    ) -> Result<Value> {
        let progress = Arc::new(Progress::default());
        let worker = Arc::clone(&progress);
        let handle = thread::Builder::new()
            .name("Subtitle".into())
            .spawn(move || work(&worker))?;
        self.task = Some(Task { progress, handle });
        Ok(json!({"done":false}))
    }

    fn poll(&mut self) -> Result<Value> {
        let task = self.task.as_ref().context("There is no active operation")?;
        if !task.handle.is_finished() {
            return Ok(
                json!({"done":false,"position":task.progress.done.load(Relaxed),"duration":task.progress.total.load(Relaxed),
                    "cues":task.progress.cues.load(Relaxed)}),
            );
        }
        let task = self.task.take().unwrap();
        let product = task
            .handle
            .join()
            .map_err(|_| anyhow::anyhow!("The media worker stopped unexpectedly"))?;
        if task.progress.cancel.load(Relaxed) {
            return Ok(json!({"done":true,"cancelled":true}));
        }
        let mut distant = 0;
        match product? {
            Product::Media(media) => self.media = Some(media),
            Product::Cues(doc) => self.replace_document(doc, "Generated captions".into(), false),
            Product::Translated(alignment) => distant = fill(&mut self.editor, alignment)?,
        }
        Ok(json!({"done":true,"cancelled":false,"distant":distant,"document":self.snapshot()}))
    }

    fn snapshot(&self) -> Value {
        let editor = &self.editor;
        let matches = matching(&editor.doc, &self.query);
        let range = matches.binary_search(&editor.selected).unwrap_or(0) / PAGE * PAGE;
        let indices = &matches[range..(range + PAGE).min(matches.len())];
        let rows: Vec<_> = indices
            .iter()
            .map(|&i| {
                let cue = &editor.doc.cues[i];
                let status = if cue.blocking(Track::Original).is_some() {
                    "!  "
                } else {
                    ""
                };
                let snippet = cue.text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!(
                    "{status}{:03}   {}   ·   {:.2} s   {}",
                    i + 1,
                    files::stamp(cue.start, '.'),
                    cue.duration() as f64 / 1_000.,
                    if snippet.is_empty() {
                        "Empty cue".to_string()
                    } else {
                        snippet.chars().take(100).collect::<String>()
                    }
                )
            })
            .collect();
        let current = editor.cue().map(|cue| {
            json!({
                "start":files::stamp(cue.start,'.'), "end":files::stamp(cue.end,'.'),
                "text":cue.text, "translation":cue.translation, "ms":cue.start,"stop":cue.end,
                "id":cue.id, "settings":cue.settings, "issue":cue.blocking(Track::Original),
                "characters":cue.text.graphemes(true).count(), "lines":cue.text.lines().count(),
            })
        });
        let media = self
            .media
            .as_ref()
            .map(|m| json!({"path":m.path,"duration":m.duration()}));
        json!({
            "name":self.name,"rows":rows,"offset":range,"selected":editor.selected,"count":editor.doc.cues.len(),
            "serial":self.serial,"revision":editor.revision,"query":self.query,"indices":indices,"matches":matches.len(),
            "first":editor.doc.cues.first().map_or(0, |cue| cue.start),
            "cue":current,"translations":editor.doc.translations(),"dirty":editor.dirty(),"end":editor.doc.end(),
            "undo":editor.undo_name(),"redo":editor.redo_name(),"media":media,
        })
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = text(request, "op")?;
        if op == "progress" {
            return self.poll();
        }
        if op == "cancel" {
            if let Some(task) = &self.task {
                task.progress.cancel.store(true, Relaxed);
            }
            return Ok(json!(true));
        }
        ensure!(
            self.task.is_none(),
            "Wait for media processing or cancel it first"
        );
        let editor = &mut self.editor;
        let replacement = || -> Result<()> {
            ensure!(
                !editor.dirty() || request["confirmed"] == true,
                "Confirm before replacing an unsaved document"
            );
            Ok(())
        };
        let pos = || -> Result<u64> {
            let ms = request["position"]
                .as_u64()
                .context("Missing playhead position")?;
            ensure!(ms <= MAX_MS, "Position is outside subtitle range");
            Ok(ms)
        };
        match op {
            "state" => {}
            "filter" => {
                let query = text(request, "query")?.trim();
                ensure!(query.len() <= 4096, "Shorten the search phrase");
                self.query = query.to_owned();
            }
            "page" => {
                let offset = request["offset"].as_u64().context("Choose a page")? as usize;
                let matches = matching(&editor.doc, &self.query);
                editor.select(*matches.get(offset).context("No more matching cues")?);
            }
            "review_input" => {
                let paths: Vec<PathBuf> = serde_json::from_value(request["paths"].clone())?;
                ensure!(
                    paths.len() == 1,
                    "Choose just one local subtitle document or media file"
                );
                return Ok(json!(validate_input(&paths[0])?));
            }
            "position" => return Ok(json!(parse_time(text(request, "time")?)?)),
            "timeline" => {
                let mut cues: Vec<_> = editor.doc.cues.iter().enumerate().collect();
                cues.sort_by_key(|(_, cue)| cue.start);
                let cues = cues.into_iter().map(|(i, cue)| json!({"Index":i, "Start":cue.start,"End":cue.end,"Text":cue.text,"Translation":cue.translation})).collect::<Vec<_>>();
                return Ok(json!(cues));
            }
            "waveform" => {
                let peaks = &self
                    .media
                    .as_ref()
                    .context("Load reference media first")?
                    .peaks;
                let samples = peaks
                    .iter()
                    .map(|&n| (n * 255.).round() as u8)
                    .collect::<Vec<_>>();
                return Ok(json!({"samples":samples,"step":media::PEAK_MS}));
            }
            "new" => {
                replacement()?;
                self.replace_document(Document::default(), "Untitled".into(), true);
            }
            "open" => {
                replacement()?;
                let path = local_path(request)?;
                ensure!(
                    validate_input(path)? == "document",
                    "Choose a subtitle document"
                );
                let doc = transcript::load(path)?;
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.replace_document(doc, name, files::extension(path) != "json");
            }
            "select" => {
                let index = request["index"].as_u64().context("Select a cue")? as usize;
                ensure!(index < editor.doc.cues.len(), "This cue no longer exists");
                editor.select(index);
                if request["reveal"] == true {
                    self.query.clear();
                }
            }
            "missing" => {
                let cues = &editor.doc.cues;
                let found = (1..=cues.len())
                    .map(|i| (editor.selected + i) % cues.len())
                    .find(|&i| cues[i].translation.trim().is_empty())
                    .context("No untranslated cues")?;
                editor.select(found);
                self.query.clear();
            }
            "update" => {
                ensure!(
                    request["index"].as_u64() == Some(editor.selected as u64),
                    "Select the cue again before editing"
                );
                let mut cue = editor.cue().context("Add a cue first")?.clone();
                cue.start = parse_time(text(request, "start")?).context("Start time")?;
                cue.end = parse_time(text(request, "end")?).context("End time")?;
                cue.text = text(request, "text")?
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                cue.translation = text(request, "translation")?
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                editor.update(cue, "Edit cue")?;
            }
            "insert" => editor.insert(None)?,
            "insert_here" => editor.insert(Some(pos()?))?,
            "delete" => editor.delete()?,
            "split" => editor.split(request["caret"].as_u64().map(|n| n as usize), pos()?)?,
            "join" => editor.join()?,
            "undo" => editor.undo(),
            "redo" => editor.redo(),
            "sort" => editor.sort()?,
            "trim" => editor.trim()?,
            "shift" | "drift" | "anchor" => {
                let count = editor.doc.cues.len();
                let range = match text(request, "scope")? {
                    "selected" => editor.selected..editor.selected + 1,
                    "after" => editor.selected..count,
                    "all" => 0..count,
                    "range" => {
                        let start = request["first"]
                            .as_u64()
                            .context("Choose the first cue number")?
                            as usize;
                        let end = request["last"]
                            .as_u64()
                            .context("Choose the last cue number")?
                            as usize;
                        ensure!(
                            start > 0 && start <= end && end <= count,
                            "Select an increasing range of cue numbers"
                        );
                        start - 1..end
                    }
                    _ => bail!("Select the cues to change"),
                };
                let cues = editor
                    .doc
                    .cues
                    .get(range.clone())
                    .filter(|v| !v.is_empty())
                    .context("Select at least one cue")?;
                if op == "anchor" {
                    return Ok(json!(pos()? as i64 - cues[0].start as i64));
                }
                let transform = if op == "shift" {
                    Transform::Shift(
                        request["ms"]
                            .as_i64()
                            .context("Enter signed milliseconds")?,
                    )
                } else {
                    let at = |key| parse_time(text(request, key)?);
                    Transform::Anchors {
                        source: [at("a")?, at("b")?],
                        target: [at("x")?, at("y")?],
                    }
                };
                if request["preview"] == true {
                    let mut start = MAX_MS;
                    let mut end = 0;
                    for (index, cue) in cues.iter().enumerate() {
                        let (a, b) = transform
                            .interval(cue)
                            .with_context(|| format!("Cue {}", index + range.start + 1))?;
                        start = start.min(a);
                        end = end.max(b);
                    }
                    return Ok(
                        json!({"start":files::stamp(start,'.'), "end":files::stamp(end,'.'),"count":cues.len()}),
                    );
                }
                editor.retime(range, transform)?;
            }
            "translations" => {
                ensure!(request["confirmed"] == true, "Confirm filling translations");
                let path = local_path(request)?;
                ensure!(
                    matches!(files::extension(path).as_str(), "srt" | "vtt" | "json"),
                    "Choose a translated SRT, VTT or whisper.cpp transcript"
                );
                validate_input(path)?;
                let other = transcript::load(path)?;
                let aligned = if request["align"] == true {
                    ensure!(
                        other.cues.iter().all(|cue| cue.start < cue.end),
                        "Check translation timestamps"
                    );
                    generate::align(&editor.doc.cues, &other.cues)?
                } else {
                    ensure!(
                        other.cues.len() == editor.doc.cues.len(),
                        "Choose a translation with the same number of cues, or align by time"
                    );
                    ensure!(
                        other.cues.iter().all(|cue| !cue.text.trim().is_empty()),
                        "Fill empty translated cues first"
                    );
                    generate::Alignment {
                        text: other.cues.into_iter().map(|cue| cue.text).collect(),
                        distant: 0,
                    }
                };
                let distant = fill(editor, aligned)?;
                return Ok(json!({"document":self.snapshot(),"distant":distant}));
            }
            "find" | "replace" => {
                let query = text(request, "query")?;
                let scope = track(request)?;
                ensure!(!query.is_empty(), "Enter exact text to find");
                if op == "find" {
                    let cues = &editor.doc.cues;
                    let index = (1..=cues.len())
                        .map(|n| (editor.selected + n) % cues.len())
                        .find(|&i| {
                            (scope != Track::Translation && cues[i].text.contains(query))
                                || (scope != Track::Original && cues[i].translation.contains(query))
                        })
                        .context("No exact matches in this track")?;
                    editor.select(index);
                    self.query.clear();
                } else {
                    ensure!(
                        request["confirmed"] == true,
                        "Confirm replacing matching text"
                    );
                    let replacement = text(request, "replacement")?;
                    ensure!(replacement.len() <= MAX_TEXT, "Replacement is too long");
                    let mut cues = editor.doc.cues.clone();
                    let (mut count, mut size) = (0, 0);
                    for cue in &mut cues {
                        for (field, enabled) in [
                            (&mut cue.text, scope != Track::Translation),
                            (&mut cue.translation, scope != Track::Original),
                        ] {
                            if !enabled {
                                continue;
                            }
                            let matches = field.matches(query).count();
                            if matches == 0 {
                                continue;
                            }
                            let bytes =
                                field.len() - matches * query.len() + matches * replacement.len();
                            ensure!(
                                bytes <= MAX_TEXT,
                                "Replacement would exceed 64 KiB in one cue"
                            );
                            *field = field.replace(query, replacement);
                            count += matches;
                        }
                        size += cue.size();
                        ensure!(
                            size <= MAX_CONTENT,
                            "Replacement would exceed the project size limit"
                        );
                    }
                    editor.replace(0..cues.len(), cues, editor.selected, "Replace text")?;
                    return Ok(json!({"document":self.snapshot(),"matches":count}));
                }
            }
            "review" => {
                let issues = editor
                    .doc
                    .issues(track(request)?, self.media.as_ref().map(Media::duration));
                let errors = issues.iter().filter(|i| i.error).count();
                let offset = request["offset"].as_u64().unwrap_or(0) as usize;
                let rows = issues.iter().filter(|issue| request["errorsOnly"] != true || issue.error)
                    .skip(offset).take(500).map(|issue| json!({"index":issue.index,"error":issue.error,"message":issue.reason})).collect::<Vec<_>>();
                return Ok(json!({"errors":errors, "warnings":issues.len()-errors, "issues":rows}));
            }
            "save" => {
                let kind = match text(request, "format")? {
                    "srt" => Format::Srt,
                    "vtt" => Format::Vtt,
                    "rustysub" => Format::Project,
                    _ => bail!("Choose SRT, WebVTT or project"),
                };
                let name = text(request, "name")?.trim();
                ensure!(
                    !name.is_empty()
                        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
                        && !name.ends_with('.')
                        && !name.chars().any(char::is_control),
                    "Enter a filename without a folder"
                );
                let folder = Path::new(text(request, "folder")?);
                transcript::check_location(folder)?;
                ensure!(folder.is_dir(), "Choose a local folder");
                let path = files::destination(folder.join(name), kind.extension())?;
                let track = track(request)?;
                let bytes = editor.doc.encode(kind, track)?;
                files::save_new(&path, &bytes)?;
                if kind == Format::Project
                    || (track == Track::Original
                        && editor.doc.translations() == 0
                        && (kind == Format::Vtt || !editor.doc.has_vtt_metadata()))
                {
                    editor.mark_saved();
                    self.name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                }
                return Ok(json!({"path":path,"document":self.snapshot()}));
            }
            "media" => {
                let path = local_path(request)?.to_path_buf();
                ensure!(
                    validate_input(&path)? == "media",
                    "Choose a local video or audio file"
                );
                return self.start(move |progress| {
                    let media = Media::open(&path, &progress.cancel, |p, total| {
                        progress.done.store(p, Relaxed);
                        progress.total.store(total.unwrap_or(0), Relaxed);
                    })?;
                    Ok(Product::Media(media))
                });
            }
            "unload" => self.media = None,
            "languages" => {
                self.languages = engines()?;
                return Ok(json!(
                    self.languages.iter().map(|e| &e.label).collect::<Vec<_>>()
                ));
            }
            "generate" => {
                ensure!(
                    editor.doc.cues.is_empty() || request["confirmed"] == true,
                    "Confirm before replacing existing cues"
                );
                replacement()?;
                let align = request["fill"] == true;
                let (recognizer, dir) = if !request["whisper"].is_null() {
                    ensure!(
                        request["approved"] == true && request["confirmed"] == true,
                        "Approve the selected CLI, model and audio before generation"
                    );
                    let setup: transcript::Whisper =
                        serde_json::from_value(request["whisper"].clone())?;
                    setup.validate()?;
                    ensure!(
                        !align || setup.translate && !editor.doc.cues.is_empty(),
                        "Choose English translation and open original cues before filling"
                    );
                    (speech::Engine::Whisper(setup), crate::data_dir()?)
                } else {
                    ensure!(!align, "Windows dictation does not translate speech");
                    let index = request["language"]
                        .as_u64()
                        .context("Choose an installed language")?
                        as usize;
                    (speech::Engine::Windows(
                        self.languages.get(index).context("Refresh and select an installed Microsoft desktop dictation language")?.clone()
                    ), PathBuf::from("."))
                };
                let originals = align.then(|| editor.doc.cues.clone());
                if let Some(cues) = &originals {
                    ensure!(
                        cues.iter().all(|c| c.start < c.end)
                            && cues.windows(2).all(|pair| pair[0].end <= pair[1].start),
                        "Sort cues and correct invalid intervals or overlaps before filling translations"
                    );
                }
                let pcm = Arc::clone(&self.media.as_ref().context("Open a media file first")?.pcm);
                let width = request["width"].as_u64().context("Choose a line width")? as usize;
                return self.start(move |p| {
                    let doc = generate::generate(
                        &recognizer,
                        &pcm,
                        width,
                        &dir,
                        &p.cancel,
                        |done, total, cues| {
                            p.done.store(done, Relaxed);
                            p.total.store(total, Relaxed);
                            p.cues.store(cues as u64, Relaxed);
                        },
                    )?;
                    if let Some(originals) = originals {
                        Ok(Product::Translated(generate::align(&originals, &doc.cues)?))
                    } else {
                        Ok(Product::Cues(doc))
                    }
                });
            }
            _ => bail!("Unknown subtitle command"),
        }
        if matches!(op, "insert" | "insert_here" | "split" | "join") {
            self.query.clear();
        }
        Ok(self.snapshot())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_subtitle_engine::{audio, document::Cue};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn bilingual_draft_edit_undo_and_safe_export() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"insert"}))?;
        engine.handle(&json!({"op":"update","index":0,"start":"00:00:01.200","end":"00:00:03.400","text":"First\rline","translation":"Premier"}))?;
        assert!(engine.handle(&json!({"op":"new"})).is_err());
        let saved =
            json!({"op":"save","name":"track","folder":dir.path(),"format":"srt","track":"both"});
        let result = engine.handle(&saved)?;
        let path = dir.path().join("track.srt");
        assert!(fs::read_to_string(&path)?.contains("First\r\nline\r\nPremier"));
        assert_eq!(result["document"]["dirty"], true);
        assert!(engine.handle(&saved).is_err());
        engine.handle(&json!({"op":"shift","ms":-200,"scope":"all"}))?;
        assert_eq!(engine.handle(&json!({"op":"undo"}))?["cue"]["ms"], 1200);
        assert!(
            engine
                .handle(&json!({"op":"shift","ms":-1400,"scope":"all"}))
                .is_err()
        );
        assert_eq!(engine.handle(&json!({"op":"state"}))?["cue"]["ms"], 1200);
        let project = json!({"op":"save","name":"track","folder":dir.path(),"format":"rustysub","track":"original"});
        assert_eq!(engine.handle(&project)?["document"]["dirty"], false);
        engine.handle(&json!({"op":"new"}))?;
        let reopened =
            engine.handle(&json!({"op":"open","path":dir.path().join("track.rustysub")}))?;
        assert_eq!(reopened["cue"]["translation"], "Premier");
        Ok(())
    }

    #[test]
    fn filtered_pages_use_document_indices_and_keep_vtt_details() -> Result<()> {
        let mut engine = Engine::default();
        let mut cues: Vec<_> = (0..503)
            .map(|i| {
                let mut cue = Cue::new(i * 1000, i * 1000 + 800, format!("Line {i}"));
                if i % 2 == 1 {
                    cue.translation = "CAFÉ\n  blanc".into();
                }
                cue
            })
            .collect();
        cues[501].settings = "line:70%".into();
        cues[501].id = "Closing".into();
        engine.replace_document(Document::with_cues(cues), "captions.vtt".into(), true);
        let filtered = engine.handle(&json!({"op":"filter","query":"café blanc"}))?;
        assert_eq!(filtered["matches"], 251);
        assert_eq!(filtered["indices"][0], 1);
        let selected = engine.handle(&json!({"op":"page","offset":250}))?;
        assert_eq!(selected["indices"], json!([501]));
        assert_eq!(selected["cue"]["settings"], "line:70%");
        assert_eq!(selected["cue"]["id"], "Closing");
        assert_eq!(selected["dirty"], false);
        assert_eq!(engine.handle(&json!({"op":"timeline"}))?[501]["Index"], 501);
        let no_match = engine.handle(&json!({"op":"filter","query":"absent"}))?;
        assert_eq!(no_match["rows"], json!([]));
        assert_eq!(no_match["selected"], 501);
        let inserted = engine.handle(&json!({"op":"insert"}))?;
        assert_eq!(inserted["query"], "");
        assert_eq!(inserted["selected"], 502);
        Ok(())
    }

    #[test]
    fn wav_decode_cancel_and_invalid_audio_preserve_bilingual_draft_and_previous_media()
    -> Result<()> {
        fn finish(engine: &mut Engine) -> Result<Value> {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let reply = engine.handle(&json!({"op":"progress"}))?;
                if reply["done"] == true {
                    return Ok(reply);
                }
                ensure!(Instant::now() < deadline, "Audio decode timed out");
                thread::sleep(Duration::from_millis(5));
            }
        }
        let dir = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let path = dir.path().join("test.wav");
        let replacement = dir.path().join("replacement.wav");
        let mut samples = vec![0; audio::RATE];
        samples[audio::RATE / 2..].fill(16384);
        fs::write(&path, audio::wave(&samples)?)?;
        fs::copy(&path, &replacement)?;
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"insert"}))?;
        engine.handle(&json!({"op":"update","index":0,"start":"00:00:00.500","end":"00:00:01.000","text":"Test","translation":"Essai"}))?;
        assert_eq!(
            engine.handle(&json!({"op":"review_input","paths":[path]}))?,
            "media"
        );
        assert!(engine.task.is_none());
        engine.handle(&json!({"op":"media","path":path}))?;
        let decoded = finish(&mut engine)?;
        assert_eq!(decoded["document"]["media"]["duration"], 1_000);
        let waveform = engine.handle(&json!({"op":"waveform"}))?;
        assert_eq!(waveform["samples"][0], 0);
        assert!(
            waveform["samples"][24]
                .as_u64()
                .is_some_and(|peak| peak >= 126)
        );
        engine.handle(&json!({"op":"media","path":replacement}))?;
        engine.handle(&json!({"op":"cancel"}))?;
        assert_eq!(finish(&mut engine)?["cancelled"], true);
        fs::write(&replacement, b"broken")?;
        engine.handle(&json!({"op":"media","path":replacement}))?;
        assert!(finish(&mut engine).is_err());
        let state = engine.handle(&json!({"op":"state"}))?;
        assert_eq!(state["media"]["path"], json!(path));
        assert_eq!(state["cue"]["translation"], "Essai");
        assert_eq!(state["dirty"], true);
        Ok(())
    }

    #[test]
    fn reviewed_transcript_and_timed_translation_are_atomic_and_never_start_speech() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix(".fixture-")
            .tempdir_in(std::path::absolute("src")?)?;
        let track = dir.path().join("translation.json");
        let originals = dir.path().join("original.srt");
        fs::write(
            &originals,
            "1\n00:00:00,000 --> 00:00:01,000\nUno\n\n2\n00:00:01,000 --> 00:00:02,000\nDos\n",
        )?;
        fs::write(
            &track,
            br#"{"transcription":[{"offsets":{"from":0,"to":2000},"text":"one two"}]}"#,
        )?;
        let mut engine = Engine::default();
        assert!(
            engine
                .handle(&json!({"op":"review_input","paths":[originals,track]}))
                .is_err()
        );
        assert_eq!(
            engine.handle(&json!({"op":"review_input","paths":[track]}))?,
            "document"
        );
        engine.handle(&json!({"op":"open","path":originals}))?;
        let mut request = json!({"op":"translations","path":track,"confirmed":true});
        assert!(engine.handle(&request).is_err());
        request["align"] = json!(true);
        let result = engine.handle(&request)?;
        assert_eq!(result["document"]["translations"], 2);
        assert_eq!(result["document"]["cue"]["translation"], "one");
        assert_eq!(engine.handle(&json!({"op":"undo"}))?["translations"], 0);
        assert_eq!(
            engine.handle(&json!({"op":"open","path":track}))?["dirty"],
            true
        );
        fs::write(
            &track,
            br#"{"transcription":[{"offsets":{"from":300,"to":200},"text":"bad timing"}]}"#,
        )?;
        assert!(
            engine
                .handle(&json!({"op":"open","path":track,"confirmed":true}))
                .is_err()
        );
        assert!(
            engine
                .handle(
                    &json!({"op":"generate","confirmed":true,"whisper":{"executable":"unknown"}})
                )
                .is_err()
        );
        assert!(engine.task.is_none());
        assert_eq!(
            engine.handle(&json!({"op":"state"}))?["cue"]["text"],
            "one two"
        );
        Ok(())
    }

    #[test]
    fn timing_preview_and_shift_respect_inclusive_ranges_and_reject_reversed_spans() -> Result<()> {
        let mut engine = Engine::default();
        for _ in 0..3 {
            engine.handle(&json!({"op":"insert"}))?;
        }
        let mut request =
            json!({"op":"shift","scope":"range","first":2,"last":3,"ms":-100,"preview":true});
        let preview = engine.handle(&request)?;
        assert_eq!(preview["start"], "00:00:01.900");
        assert_eq!(preview["end"], "00:00:05.900");
        assert_eq!(engine.handle(&json!({"op":"state"}))?["cue"]["ms"], 4000);
        request["preview"] = json!(false);
        assert_eq!(engine.handle(&request)?["cue"]["ms"], 3900);
        request["last"] = json!(1);
        assert!(engine.handle(&request).is_err());
        assert_eq!(engine.handle(&json!({"op":"timeline"}))?[0]["Start"], 0);
        assert_eq!(
            engine.handle(&json!({"op":"anchor","position":4500,"scope":"selected"}))?,
            600
        );
        Ok(())
    }

    #[test]
    fn exact_replacement_is_scoped_bounded_and_undoable() -> Result<()> {
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"insert"}))?;
        engine.handle(&json!({"op":"update","index":0,"start":"00:00:00.000","end":"00:00:01.000","text":"ABC","translation":"ABC ABC"}))?;
        engine.handle(&json!({"op":"insert"}))?;
        let request = json!({"op":"find","track":"translation","query":"ABC"});
        assert_eq!(engine.handle(&request)?["selected"], 0);
        let mut edit =
            json!({"op":"replace","track":"translation","query":"ABC","replacement":"Z"});
        assert!(engine.handle(&edit).is_err());
        edit["confirmed"] = json!(true);
        let result = engine.handle(&edit)?;
        assert_eq!(result["matches"], 2);
        assert_eq!(result["document"]["cue"]["text"], "ABC");
        assert_eq!(result["document"]["cue"]["translation"], "Z Z");
        assert_eq!(
            engine.handle(&json!({"op":"undo"}))?["cue"]["translation"],
            "ABC ABC"
        );
        edit["replacement"] = json!("x".repeat(MAX_TEXT));
        assert!(engine.handle(&edit).is_err());
        assert_eq!(engine.handle(&request)?["cue"]["translation"], "ABC ABC");
        Ok(())
    }

    #[test]
    fn invalid_import_and_failed_review_leave_cues_intact() -> Result<()> {
        let mut engine = Engine::default();
        engine.handle(&json!({"op":"insert"}))?;
        assert_eq!(
            engine.handle(&json!({"op":"review","track":"original"}))?["errors"],
            1
        );
        assert!(
            engine
                .handle(&json!({"op":"open","path":r"\\server\clip.srt","confirmed":true}))
                .is_err()
        );
        assert_eq!(engine.handle(&json!({"op":"state"}))?["count"], 1);
        assert!(engine.handle(&json!({"op":"save","name":r"..\bad","folder":".","format":"rustysub","track":"original"})).is_err());
        Ok(())
    }
}
