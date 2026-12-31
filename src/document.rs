use crate::files;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt::Write, path::Path};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_MS: u64 = 3_599_999_999;
pub const MAX_CUES: usize = 50_000;
pub const MAX_TEXT: usize = 64 * 1024;
pub const MAX_CONTENT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cue {
    pub start: u64,
    pub end: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub translation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub settings: String,
}

impl Cue {
    pub fn new(start: u64, end: u64, text: impl Into<String>) -> Self {
        Self {
            start,
            end,
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn duration(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
    pub fn size(&self) -> usize {
        self.text.len() + self.translation.len() + self.id.len() + self.settings.len()
    }

    pub fn content(&self, track: Track) -> Cow<'_, str> {
        match track {
            Track::Original => Cow::Borrowed(&self.text),
            Track::Translation => Cow::Borrowed(&self.translation),
            Track::Both => Cow::Owned(format!("{}\n{}", self.text, self.translation)),
        }
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            self.start <= MAX_MS && self.end <= MAX_MS,
            "Time exceeds 999:59:59.999"
        );
        for value in [&self.text, &self.translation, &self.settings, &self.id] {
            ensure!(value.len() <= MAX_TEXT, "One cue field exceeds 64 KiB");
            ensure!(
                !value.contains(['\0', '\r']),
                "Invalid control character in cue"
            );
        }
        for value in [&self.id, &self.settings] {
            ensure!(
                !value.contains('\n') && !value.contains("-->"),
                "Invalid cue identifier or settings"
            );
        }
        ensure!(
            !metadata(&self.id) && (self.id.is_empty() || !self.id.trim().is_empty()),
            "Reserved or empty WebVTT identifier"
        );
        Ok(())
    }

    pub fn blocking(&self, track: Track) -> Option<&'static str> {
        if self.start >= self.end {
            return Some("End must be later than start");
        }
        if track != Track::Translation && self.text.trim().is_empty() {
            return Some("Missing original text");
        }
        if track != Track::Original && self.translation.trim().is_empty() {
            return Some("Missing translation");
        }
        let value = self.content(track);
        if value.len() > MAX_TEXT {
            return Some("Combined text exceeds 64 KiB");
        }
        if value.split('\n').any(|line| line.trim().is_empty()) {
            return Some("Blank line inside cue");
        }
        if value.contains("-->") {
            return Some("Replace the reserved --> marker in the text");
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Track {
    #[default]
    Original,
    Translation,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Format {
    #[default]
    Srt,
    Vtt,
    Project,
}

impl Format {
    pub fn from_path(path: &Path) -> Result<Self> {
        match files::extension(path).as_str() {
            "srt" => Ok(Self::Srt),
            "vtt" => Ok(Self::Vtt),
            "rustysub" => Ok(Self::Project),
            _ => bail!("Choose an SRT, WebVTT or Rusty Subtitle project"),
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Project => "rustysub",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    version: u32,
    pub cues: Vec<Cue>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    header: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<(usize, String)>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: 1,
            cues: Vec::new(),
            header: String::new(),
            blocks: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct Issue {
    pub index: usize,
    pub error: bool,
    pub reason: &'static str,
}

impl Document {
    pub fn with_cues(cues: Vec<Cue>) -> Self {
        Self {
            cues,
            ..Self::default()
        }
    }
    pub fn translations(&self) -> usize {
        self.cues
            .iter()
            .filter(|c| !c.translation.trim().is_empty())
            .count()
    }
    pub fn end(&self) -> u64 {
        self.cues.iter().map(|c| c.end).max().unwrap_or_default()
    }

    pub fn has_vtt_metadata(&self) -> bool {
        (!self.header.is_empty() && self.header != "WEBVTT")
            || !self.blocks.is_empty()
            || self
                .cues
                .iter()
                .any(|c| !c.id.is_empty() || !c.settings.is_empty())
    }

    pub fn check(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported project version");
        ensure!(
            self.cues.len() <= MAX_CUES,
            "The limit is {MAX_CUES} cues per project"
        );
        ensure!(
            self.cues.iter().map(Cue::size).sum::<usize>() <= MAX_CONTENT,
            "Project exceeds 16 MiB of cue content"
        );
        for (i, cue) in self.cues.iter().enumerate() {
            cue.check().with_context(|| format!("Cue {}", i + 1))?;
        }
        if !self.header.is_empty() {
            ensure!(
                vtt_signature(self.header.lines().next().unwrap_or(""))
                    && !self.header.contains("-->")
                    && !self.header.contains(['\0', '\r'])
                    && self.header.split('\n').all(|line| !line.trim().is_empty()),
                "Invalid WebVTT header"
            );
        }
        let mut last = 0;
        for (i, block) in &self.blocks {
            ensure!(
                *i >= last && metadata(block.lines().next().unwrap_or("")),
                "Invalid WebVTT metadata"
            );
            ensure!(
                !block.contains("-->")
                    && !block.contains(['\r', '\0'])
                    && block.split('\n').all(|line| !line.trim().is_empty()),
                "Invalid WebVTT block"
            );
            last = *i;
        }
        Ok(())
    }

    pub fn issues(&self, track: Track, media_end: Option<u64>) -> Vec<Issue> {
        let mut issues = Vec::new();
        let mut end = 0;
        for (i, cue) in self.cues.iter().enumerate() {
            let mut add = |error, reason| {
                issues.push(Issue {
                    index: i,
                    error,
                    reason,
                })
            };
            if let Some(reason) = cue.blocking(track) {
                add(true, reason);
            }
            if i > 0 && cue.start < self.cues[i - 1].start {
                add(true, "Out of chronological order; sort by start");
            } else if cue.start < end {
                add(false, "Overlaps an earlier cue");
            }
            end = end.max(cue.end);
            if media_end.is_some_and(|len| cue.end > len) {
                add(false, "Beyond the loaded audio");
            }
            let text = cue.content(track);
            if text.lines().count() > 2 {
                add(false, "More than two lines");
            }
            if text.lines().any(|s| s.graphemes(true).count() > 42) {
                add(false, "Line longer than 42 characters");
            }
            if cue.duration() > 0 {
                if cue.duration() < 600 {
                    add(false, "Shorter than 0.6 seconds");
                }
                if cue.duration() > 7_000 {
                    add(false, "Longer than 7 seconds");
                }
                if text.graphemes(true).count() as u64 * 1000 > 20 * cue.duration() {
                    add(false, "Reading speed above 20 characters/sec");
                }
            }
        }
        issues
    }

    pub fn load(path: &Path) -> Result<Self> {
        files::local_file(path)?;
        let kind = Format::from_path(path)?;
        let limit = if kind == Format::Project { 64 } else { 24 };
        let bytes = files::read_limited(path, limit * 1_048_576)?;
        Self::decode(&bytes, kind)
    }

    pub fn decode(bytes: &[u8], kind: Format) -> Result<Self> {
        let text = decode_text(bytes)?;
        ensure!(
            !text.contains('\0'),
            "Invalid NUL character. Save the document as UTF-8."
        );
        let doc = if kind == Format::Project {
            serde_json::from_str(&text).context("Invalid .rustysub project")?
        } else {
            parse(&text.replace("\r\n", "\n").replace('\r', "\n"), kind)?
        };
        doc.check()?;
        Ok(doc)
    }

    pub fn encode(&self, format: Format, track: Track) -> Result<Vec<u8>> {
        self.check()?;
        if format == Format::Project {
            let project = serde_json::to_vec(self)?;
            ensure!(project.len() <= 64 * 1_048_576, "Project exceeds 64 MiB");
            return Ok(project);
        }
        ensure!(!self.cues.is_empty(), "There are no cues to export");
        let vtt = format == Format::Vtt;
        let mut out = String::new();
        let mut blocks = self.blocks.iter().peekable();
        if vtt {
            out.push_str(if self.header.is_empty() {
                "WEBVTT"
            } else {
                &self.header
            });
            out.push_str("\n\n");
        }
        for (index, cue) in self.cues.iter().enumerate() {
            ensure!(
                index == 0 || cue.start >= self.cues[index - 1].start,
                "Cue {} is out of order. Use Review → Sort by start before exporting.",
                index + 1
            );
            if let Some(issue) = cue.blocking(track) {
                bail!(
                    "Cue {}: {issue}. Fix it in the editor or save a project.",
                    index + 1
                );
            }
            if vtt {
                while blocks.peek().is_some_and(|(i, _)| *i <= index) {
                    if let Some((_, block)) = blocks.next() {
                        let _ = writeln!(out, "{block}\n");
                    }
                }
                if !cue.id.is_empty() {
                    let _ = writeln!(out, "{}", cue.id);
                }
            } else {
                let _ = writeln!(out, "{}", index + 1);
            }
            let sep = if vtt { '.' } else { ',' };
            let _ = write!(
                out,
                "{} --> {}",
                files::stamp(cue.start, sep),
                files::stamp(cue.end, sep)
            );
            if vtt && !cue.settings.is_empty() {
                let _ = write!(out, " {}", cue.settings);
            }
            let _ = writeln!(out, "\n{}\n", cue.content(track));
        }
        if vtt {
            for (_, block) in blocks {
                let _ = writeln!(out, "{block}\n");
            }
        }
        let bytes = out.replace('\n', "\r\n").into_bytes();
        ensure!(
            bytes.len() <= 24 * 1_048_576,
            "Export exceeds 24 MiB. Save a project instead."
        );
        Ok(bytes)
    }
}

fn decode_text(bytes: &[u8]) -> Result<String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        ensure!(bytes.len().is_multiple_of(2), "Truncated UTF-16 file");
        let to_char = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let chars = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(to_char)
            .collect::<Vec<_>>();
        return String::from_utf16(&chars).context("Invalid UTF-16");
    }
    Ok(
        std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .context("Use UTF-8, or UTF-16 with a byte-order mark")?
            .to_owned(),
    )
}

fn vtt_signature(s: &str) -> bool {
    s == "WEBVTT" || s.starts_with("WEBVTT ") || s.starts_with("WEBVTT\t")
}

fn metadata(s: &str) -> bool {
    matches!(s.trim_end(), "NOTE" | "STYLE" | "REGION")
        || s.starts_with("NOTE ")
        || s.starts_with("NOTE\t")
}

pub fn parse_time(text: &str) -> Result<u64> {
    let digits = |s: &str, max: usize| -> Result<u64> {
        ensure!(
            !s.is_empty() && s.len() <= max && s.bytes().all(|c| c.is_ascii_digit()),
            "Use HH:MM:SS.mmm"
        );
        Ok(s.parse()?)
    };
    let (left, fraction) = text
        .trim()
        .split_once(['.', ','])
        .unwrap_or((text.trim(), "000"));
    let ms = digits(fraction, 3)? * 10u64.pow(3 - fraction.len() as u32);
    let mut parts = left.rsplit(':');
    let seconds = digits(parts.next().unwrap_or_default(), 2)?;
    let minutes = digits(parts.next().unwrap_or_default(), 2)?;
    let hours = digits(parts.next().unwrap_or("0"), 3)?;
    ensure!(
        parts.next().is_none() && minutes < 60 && seconds < 60,
        "Minutes and seconds must be below 60"
    );
    Ok((hours * 3600 + minutes * 60 + seconds) * 1000 + ms)
}

fn parse_timing(line: &str, kind: Format) -> Result<(u64, u64, String)> {
    let (start, rest) = line.split_once("-->").context("Expected start --> end")?;
    let rest = rest.trim();
    let (end, suffix) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    ensure!(
        kind == Format::Vtt || suffix.trim().is_empty(),
        "SRT coordinate extensions are not supported; remove them before importing"
    );
    Ok((
        parse_time(start)?,
        parse_time(end)?,
        suffix.trim().to_owned(),
    ))
}

fn parse(text: &str, kind: Format) -> Result<Document> {
    let mut doc = Document::default();
    let mut lines = text.split('\n').enumerate().peekable();
    let vtt = kind == Format::Vtt;
    if vtt {
        let (_, signature) = lines.next().context("Empty document")?;
        ensure!(vtt_signature(signature), "WebVTT must start with WEBVTT");
        doc.header = signature.to_owned();
        for (_, line) in lines.by_ref() {
            if line.trim().is_empty() {
                break;
            }
            ensure!(!line.contains("-->"), "Add a blank line after WEBVTT");
            doc.header.push('\n');
            doc.header.push_str(line);
        }
    }
    while let Some((number, first)) = lines.next() {
        if first.trim().is_empty() {
            continue;
        }
        if vtt && metadata(first) {
            let mut body = first.to_owned();
            for (_, line) in lines.by_ref() {
                if line.trim().is_empty() {
                    break;
                }
                ensure!(
                    !line.contains("-->"),
                    "Line {}: separate metadata and cues with a blank line",
                    number + 1
                );
                body.push('\n');
                body.push_str(line);
            }
            doc.blocks.push((doc.cues.len(), body));
            continue;
        }
        let mut id = String::new();
        let (line, timing) = if first.contains("-->") {
            (number, first)
        } else {
            if vtt {
                id = first.to_owned();
            } else {
                ensure!(
                    first.trim().bytes().all(|b| b.is_ascii_digit()),
                    "Line {}: expected an SRT number or time",
                    number + 1
                );
            }
            lines
                .next()
                .with_context(|| format!("Line {}: missing cue timing", number + 1))?
        };
        let (start, end, settings) = parse_timing(timing, kind)
            .with_context(|| format!("Line {}: invalid timing", line + 1))?;
        let mut content = String::new();
        for (i, line) in lines.by_ref() {
            if line.trim().is_empty() {
                break;
            }
            ensure!(
                !line.contains("-->"),
                "Line {}: unexpected -->. Check for a missing blank line.",
                i + 1
            );
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(line);
            ensure!(
                content.len() <= MAX_TEXT,
                "Line {}: cue exceeds 64 KiB",
                i + 1
            );
        }
        doc.cues.push(Cue {
            id,
            settings,
            ..Cue::new(start, end, content)
        });
        ensure!(doc.cues.len() <= MAX_CUES, "More than {MAX_CUES} cues");
    }
    ensure!(
        !doc.cues.is_empty(),
        "No cues found. Choose a different file or start a new document."
    );
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webvtt_round_trip_preserves_metadata_identifiers_settings_and_multiline_text() -> Result<()>
    {
        let input = "\u{feff}WEBVTT Session\nKind: captions\n\nSTYLE\n::cue { color: yellow; }\n\nopening\n00:02.1 --> 00:03.050 align:start position:20%\nこんにちは\n<i>世界</i>\n\nNOTE second\n\n00:04.000 --> 00:06.000\nEnd";
        let doc = Document::decode(input.as_bytes(), Format::Vtt)?;
        assert_eq!(doc.cues[0].start, 2100);
        assert_eq!(doc.cues[0].id, "opening");
        let encoded = doc.encode(Format::Vtt, Track::Original)?;
        assert_eq!(Document::decode(&encoded, Format::Vtt)?, doc);
        let srt = String::from_utf8(doc.encode(Format::Srt, Track::Original)?)?;
        assert!(srt.starts_with("1\r\n00:00:02,100 --> 00:00:03,050\r\nこんにちは\r\n<i>世界</i>"));
        assert!(!srt.contains("align:start"));
        Ok(())
    }

    #[test]
    fn utf16_srt_and_project_keep_both_tracks_without_losing_drafts() -> Result<()> {
        let srt = "\u{feff}9\r\n01:02:03,456 --> 01:02:05,000\r\n¡Hola!\r\n";
        let bytes = srt
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut doc = Document::decode(&bytes, Format::Srt)?;
        assert_eq!(doc.cues[0].start, 3_723_456);
        assert!(doc.encode(Format::Vtt, Track::Both).is_err());
        doc.cues[0].translation = "Hello!".into();
        let dual = String::from_utf8(doc.encode(Format::Vtt, Track::Both)?)?;
        assert!(dual.contains("¡Hola!\r\nHello!"));
        doc.cues[0].end = 2000;
        assert!(doc.encode(Format::Srt, Track::Original).is_err());
        let project = doc.encode(Format::Project, Track::Original)?;
        assert_eq!(doc, Document::decode(&project, Format::Project)?);
        Ok(())
    }

    #[test]
    fn import_rejects_corruption_rather_than_skipping_it() {
        for input in [
            "00:60:01,123 --> 00:00:09,900\nX",
            "1\n00:02.000 --> 00:03.000\nx\n2\n00:03.1 --> 00:04.0\ny",
            "1\n00:02,1234 --> 00:03.000\nx",
            "1\n00:00:01,000 --> 00:00:02,000\ny\n\nbroken",
        ] {
            assert!(
                Document::decode(input.as_bytes(), Format::Srt).is_err(),
                "{input}"
            );
        }
        assert!(Document::decode(&[0xff, 0xfe, 1], Format::Srt).is_err());
        assert!(parse_time("-1:10.0").is_err());
    }

    #[test]
    fn review_distinguishes_timing_warnings_from_export_errors() {
        let doc = Document::with_cues(vec![
            Cue::new(0, 2500, "Hello"),
            Cue::new(2000, 3100, "World"),
            Cue::new(4000, 4500, " "),
        ]);
        let issues = doc.issues(Track::Original, Some(4000));
        assert!(
            issues
                .iter()
                .any(|i| !i.error && i.index == 1 && i.reason.contains("Overlaps"))
        );
        assert!(issues.iter().any(|i| i.error && i.index == 2));
        assert!(issues.iter().any(|i| i.reason.contains("Beyond")));
    }
}
