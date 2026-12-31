use crate::document::{Cue, Document, MAX_CONTENT, MAX_CUES, MAX_MS};
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    ops::Range,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

struct Change {
    at: usize,
    replace: usize,
    cues: Vec<Cue>,
    selected: usize,
    revision: u64,
    name: &'static str,
    bytes: usize,
}

pub struct Editor {
    pub doc: Document,
    pub selected: usize,
    pub revision: u64,
    saved: u64,
    next: u64,
    size: usize,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    typing: Option<Instant>,
}

impl Editor {
    pub fn new(doc: Document, saved: bool) -> Self {
        let size = doc.cues.iter().map(Cue::size).sum();
        Self {
            doc,
            selected: 0,
            revision: 1,
            saved: u64::from(saved),
            next: 2,
            size,
            undo: VecDeque::new(),
            redo: Vec::new(),
            typing: None,
        }
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved
    }
    pub fn mark_saved(&mut self) {
        self.saved = self.revision;
        self.typing = None;
    }
    pub fn cue(&self) -> Option<&Cue> {
        self.doc.cues.get(self.selected)
    }
    pub fn undo_name(&self) -> Option<&str> {
        self.undo.back().map(|c| c.name)
    }
    pub fn redo_name(&self) -> Option<&str> {
        self.redo.last().map(|c| c.name)
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index.min(self.doc.cues.len().saturating_sub(1));
        self.typing = None;
    }

    fn splice(
        &mut self,
        range: Range<usize>,
        cues: Vec<Cue>,
        select: usize,
        revision: u64,
        name: &'static str,
    ) -> Change {
        let at = range.start;
        let replace = cues.len();
        self.size += cues.iter().map(Cue::size).sum::<usize>();
        let previous: Vec<_> = self.doc.cues.splice(range, cues).collect();
        let content = previous.iter().map(Cue::size).sum::<usize>();
        self.size -= content;
        let bytes = content + std::mem::size_of::<Cue>() * previous.capacity();
        let reverse = Change {
            at,
            replace,
            cues: previous,
            selected: self.selected,
            revision: self.revision,
            name,
            bytes,
        };
        self.revision = revision;
        self.select(select);
        reverse
    }

    fn swap(&mut self, change: Change) -> Change {
        self.splice(
            change.at..change.at + change.replace,
            change.cues,
            change.selected,
            change.revision,
            change.name,
        )
    }

    pub fn undo(&mut self) {
        if let Some(change) = self.undo.pop_back() {
            let redo = self.swap(change);
            self.redo.push(redo);
        }
    }

    pub fn redo(&mut self) {
        if let Some(change) = self.redo.pop() {
            let undo = self.swap(change);
            self.undo.push_back(undo);
        }
    }

    pub fn replace(
        &mut self,
        range: Range<usize>,
        replacement: Vec<Cue>,
        select: usize,
        name: &'static str,
    ) -> Result<()> {
        let old = self
            .doc
            .cues
            .get(range.clone())
            .context("Invalid cue range")?;
        if old == replacement {
            return Ok(());
        }
        ensure!(
            self.doc.cues.len() - old.len() + replacement.len() <= MAX_CUES,
            "Limit of {MAX_CUES} cues reached"
        );
        let size = self.size - old.iter().map(Cue::size).sum::<usize>()
            + replacement.iter().map(Cue::size).sum::<usize>();
        ensure!(size <= MAX_CONTENT, "Project exceeds 16 MiB of cue content");
        for c in &replacement {
            c.check()?;
        }
        let typing = matches!(name, "Edit text" | "Edit translation");
        let merge = typing
            && self
                .typing
                .is_some_and(|time| time.elapsed() < Duration::from_millis(900))
            && self
                .undo
                .back()
                .is_some_and(|c| c.name == name && c.at == range.start);
        self.redo.clear();
        let reverse = self.splice(range, replacement, select, self.next, name);
        self.next += 1;
        if !merge {
            self.undo.push_back(reverse);
            let mut bytes: usize = self.undo.iter().map(|c| c.bytes).sum();
            while self.undo.len() > 1 && (self.undo.len() > 200 || bytes > 64 * 1_048_576) {
                bytes -= self.undo.pop_front().unwrap().bytes;
            }
        }
        if typing {
            self.typing = Some(Instant::now());
        }
        Ok(())
    }

    pub fn update(&mut self, cue: Cue, name: &'static str) -> Result<()> {
        let i = self.selected;
        self.replace(i..i + 1, vec![cue], i, name)
    }

    pub fn insert(&mut self, playhead: Option<u64>) -> Result<()> {
        let start = playhead.unwrap_or_else(|| self.cue().map_or(0, |c| c.end));
        let at = if playhead.is_some() {
            self.doc
                .cues
                .iter()
                .position(|c| c.start > start)
                .unwrap_or(self.doc.cues.len())
        } else {
            (self.selected + 1).min(self.doc.cues.len())
        };
        let mut end = (start + 2000).min(MAX_MS);
        if let Some(next) = self.doc.cues.get(at)
            && next.start > start
        {
            end = end.min(next.start);
        }
        ensure!(end > start, "Move the playhead earlier to add a cue");
        self.replace(at..at, vec![Cue::new(start, end, "")], at, "Add cue")
    }

    pub fn delete(&mut self) -> Result<()> {
        let i = self.selected;
        self.replace(i..i + 1, Vec::new(), i, "Delete cue")
    }

    pub fn split(&mut self, caret: Option<usize>, playhead: u64) -> Result<()> {
        let i = self.selected;
        let cue = self.cue().context("Select a cue first")?;
        ensure!(cue.duration() >= 200, "A split needs at least 200 ms");
        let explicit_time = (cue.start + 100..=cue.end - 100).contains(&playhead);
        let ratio = if explicit_time {
            (playhead - cue.start) as f64 / cue.duration() as f64
        } else {
            0.5
        };
        let length = cue.text.chars().count();
        let (left, right) = break_text(&cue.text, caret, ratio);
        let fraction = if length == 0 || left.is_empty() || right.is_empty() {
            ratio
        } else {
            left.chars().count() as f64 / length as f64
        };
        let middle = if explicit_time {
            playhead
        } else {
            cue.start
                + ((cue.duration() as f64 * fraction).round() as u64)
                    .clamp(100, cue.duration() - 100)
        };
        let (translation_a, translation_b) = break_text(&cue.translation, None, fraction);
        let first = Cue {
            end: middle,
            text: left,
            translation: translation_a,
            ..cue.clone()
        };
        let second = Cue {
            start: middle,
            text: right,
            translation: translation_b,
            id: String::new(),
            ..cue.clone()
        };
        self.replace(i..i + 1, vec![first, second], i + 1, "Split cue")
    }

    pub fn join(&mut self) -> Result<()> {
        let i = self.selected;
        let a = self.cue().context("Select a cue first")?;
        let b = self
            .doc
            .cues
            .get(i + 1)
            .context("There is no following cue")?;
        let join = |x: &str, y: &str| {
            [x, y]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let combined = Cue {
            start: a.start.min(b.start),
            end: a.end.max(b.end),
            text: join(&a.text, &b.text),
            translation: join(&a.translation, &b.translation),
            ..a.clone()
        };
        self.replace(i..i + 2, vec![combined], i, "Join cues")
    }

    pub fn retime(&mut self, range: Range<usize>, transform: Transform) -> Result<()> {
        let cues = self
            .doc
            .cues
            .get(range.clone())
            .context("Invalid cue range")?;
        ensure!(!cues.is_empty(), "Select at least one cue");
        let adjusted = cues
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (start, end) = transform
                    .interval(c)
                    .with_context(|| format!("Cue {}", range.start + i + 1))?;
                Ok(Cue {
                    start,
                    end,
                    ..c.clone()
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.replace(range, adjusted, self.selected, "Adjust timing")
    }

    pub fn sort(&mut self) -> Result<()> {
        let mut sorted = self.doc.cues.clone();
        sorted.sort_by_key(|c| c.start);
        let select = self
            .cue()
            .and_then(|cue| sorted.iter().position(|c| c == cue))
            .unwrap_or(0);
        self.replace(0..sorted.len(), sorted, select, "Sort cues")
    }

    pub fn trim(&mut self) -> Result<()> {
        let mut cues = self.doc.cues.clone();
        for i in 1..cues.len() {
            ensure!(
                cues[i].start > cues[i - 1].start,
                "Sort and resolve equal start times before trimming"
            );
            cues[i - 1].end = cues[i - 1].end.min(cues[i].start);
        }
        self.replace(0..cues.len(), cues, self.selected, "Trim overlaps")
    }
}

fn break_text(value: &str, caret: Option<usize>, fraction: f64) -> (String, String) {
    let len = value.chars().count();
    let cursor = caret.filter(|p| *p > 0 && *p < len);
    let target = cursor.unwrap_or_else(|| (len as f64 * fraction).round() as usize);
    let mut count: usize = 0;
    let mut candidate = None;
    let mut score = usize::MAX;
    for (byte, grapheme) in value.grapheme_indices(true) {
        if count > 0 {
            let delta = count.abs_diff(target);
            let rank = if cursor.is_none() && !grapheme.trim().is_empty() {
                delta + len
            } else {
                delta
            };
            if rank < score {
                score = rank;
                candidate = Some(byte);
            }
        }
        count += grapheme.chars().count();
    }
    let (before, after) = value.split_at(candidate.unwrap_or(value.len()));
    (before.trim_end().to_owned(), after.trim_start().to_owned())
}

#[derive(Clone, Copy, Debug)]
pub enum Transform {
    Shift(i64),
    Anchors { source: [u64; 2], target: [u64; 2] },
}

impl Transform {
    pub fn time(self, input: u64) -> Result<u64> {
        let value = match self {
            Self::Shift(offset) => input as i128 + offset as i128,
            Self::Anchors {
                source: [a, b],
                target: [x, y],
            } => {
                ensure!(
                    a < b && x < y,
                    "Both second anchors must be later than the first"
                );
                let denominator = (b - a) as i128;
                let numerator = (input as i128 - a as i128) * (y - x) as i128;
                x as i128 + (numerator + numerator.signum() * (denominator / 2)) / denominator
            }
        };
        ensure!(
            (0..=MAX_MS as i128).contains(&value),
            "Result outside 00:00:00.000 to 999:59:59.999. Check offset and anchors."
        );
        Ok(value as u64)
    }

    pub fn interval(self, cue: &Cue) -> Result<(u64, u64)> {
        let start = self.time(cue.start)?;
        let end = self.time(cue.end)?;
        ensure!(end > start, "This change would leave an invalid duration");
        Ok((start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        Editor::new(
            Document::with_cues(vec![
                Cue::new(1000, 3000, "Good morning"),
                Cue::new(3400, 4900, "Welcome"),
            ]),
            true,
        )
    }

    #[test]
    fn split_join_and_undo_preserve_both_tracks_and_save_point() -> Result<()> {
        let mut doc = editor().doc;
        doc.cues[0].translation = "Buenos días".into();
        let mut editor = Editor::new(doc, true);
        editor.split(Some(4), 2400)?;
        assert_eq!(editor.doc.cues[1].text, "morning");
        assert_eq!(editor.doc.cues[1].translation, "días");
        assert_eq!(editor.doc.cues[0].end, 2400);
        editor.select(0);
        editor.join()?;
        assert_eq!(editor.cue().unwrap().text, "Good\nmorning");
        editor.undo();
        assert_eq!(editor.doc.cues.len(), 3);
        editor.undo();
        assert!(!editor.dirty());
        editor.redo();
        editor.mark_saved();
        editor.undo();
        assert!(editor.dirty());
        editor.insert(None)?;
        assert!(editor.redo_name().is_none());
        assert!(editor.dirty());
        Ok(())
    }

    #[test]
    fn split_does_not_bisect_combining_marks_or_joined_emoji() {
        let (a, b) = break_text("a\u{301}👩‍🚀b", Some(1), 0.5);
        assert_eq!(a, "a\u{301}");
        assert_eq!(b, "👩‍🚀b");
    }

    #[test]
    fn two_point_drift_and_negative_shift_are_atomic() -> Result<()> {
        let mut editor = editor();
        let transform = Transform::Anchors {
            source: [1000, 5000],
            target: [1200, 5400],
        };
        assert_eq!(transform.time(0)?, 150);
        assert_eq!(transform.time(5000)?, 5400);
        editor.retime(0..2, transform)?;
        assert_eq!(editor.doc.cues[0].end, 3300);
        assert_eq!(editor.doc.cues[1].start, 3720);
        let before = editor.doc.clone();
        assert!(editor.retime(0..2, Transform::Shift(-1201)).is_err());
        assert_eq!(before, editor.doc);
        editor.undo();
        assert!(!editor.dirty());
        Ok(())
    }

    #[test]
    fn correcting_overlaps_is_reversible() -> Result<()> {
        let mut editor = editor();
        editor.retime(1..2, Transform::Shift(-700))?;
        editor.trim()?;
        assert_eq!(editor.doc.cues[0].end, 2700);
        editor.undo();
        assert_eq!(editor.doc.cues[0].end, 3000);
        Ok(())
    }

    #[test]
    fn sorting_an_out_of_order_import_is_explicit_and_undoable() -> Result<()> {
        use crate::document::{Format, Track};
        let input = b"1\n00:04.000 --> 00:05.000\nLater\n\n2\n00:01.000 --> 00:02.000\nFirst";
        let mut editor = Editor::new(Document::decode(input, Format::Srt)?, true);
        assert!(editor.doc.encode(Format::Vtt, Track::Original).is_err());
        editor.sort()?;
        let export = editor.doc.encode(Format::Vtt, Track::Original)?;
        let reopened = Document::decode(&export, Format::Vtt)?;
        assert_eq!(reopened.cues[0].text, "First");
        assert_eq!(editor.cue().unwrap().text, "Later");
        editor.undo();
        assert_eq!(editor.doc.cues[0].text, "Later");
        Ok(())
    }
}
