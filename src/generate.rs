use crate::{
    audio::RATE,
    document::{Cue, Document, MAX_CUES},
    speech::{Engine, Phrase},
};
use anyhow::{Context, Result, ensure};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use unicode_segmentation::UnicodeSegmentation;

fn boundary(pcm: &[i16], max: usize) -> usize {
    if pcm.len() <= max {
        return pcm.len();
    }
    let begin = max - RATE * 5;
    let window = RATE / 8;
    let quietest = pcm[begin..max]
        .chunks_exact(window)
        .enumerate()
        .min_by_key(|(_, block)| block.iter().map(|x| x.unsigned_abs() as u64).sum::<u64>())
        .map_or(0, |(i, _)| i);
    begin + quietest * window + window / 2
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let size = word.graphemes(true).count();
        if used != 0 && used + 1 + size > width {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        if used > 0 {
            line.push(' ');
            used += 1;
        }
        for grapheme in word.graphemes(true) {
            if used == width {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push_str(grapheme);
            used += 1;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn lay_out(phrase: Phrase, offset: u64, width: usize) -> Vec<Cue> {
    let lines = wrap(&phrase.text, width);
    let duration = phrase.end - phrase.start;
    let groups = lines.len().div_ceil(2);
    let start = offset + phrase.start;
    if groups as u64 > duration {
        return vec![Cue::new(start, start + duration, lines.join("\n"))];
    }
    lines
        .chunks(2)
        .enumerate()
        .map(|(i, pair)| {
            let at = |n: usize| start + duration * n as u64 / groups as u64;
            Cue::new(at(i), at(i + 1), pair.join("\n"))
        })
        .collect()
}

pub fn generate(
    engine: &Engine,
    samples: &[i16],
    width: usize,
    dir: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64, usize),
) -> Result<Document> {
    engine.validate()?;
    ensure!((20..=60).contains(&width), "Use 20–60 characters per line");
    let block = RATE
        * match engine {
            Engine::Windows(_) => 60,
            Engine::Whisper(_) => 180,
        };
    let mut cursor = 0;
    let mut cues = Vec::new();
    let length = (samples.len() as u64).div_ceil(16);
    while cursor < samples.len() {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        let offset = (cursor / 16) as u64;
        progress(offset, length, cues.len());
        let chunk = &samples[cursor..];
        let end = cursor + boundary(chunk, block);
        let part = &samples[cursor..end];
        if part.iter().any(|x| *x != 0) {
            let phrases = engine
                .run(part, dir, cancel, |_| {})
                .with_context(|| format!("Recognition near {} seconds", offset / 1000))?;
            for phrase in phrases {
                cues.extend(lay_out(phrase, offset, width));
                ensure!(
                    cues.len() <= MAX_CUES,
                    "More than {MAX_CUES} generated cues. Try a shorter recording."
                );
            }
        }
        cursor = end;
    }
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    ensure!(
        !cues.is_empty(),
        "No words recognized. Check the audio track and language, or try a different engine."
    );
    progress(length, length, cues.len());
    let doc = Document::with_cues(cues);
    doc.check()?;
    Ok(doc)
}

pub struct Alignment {
    pub text: Vec<String>,
    pub distant: usize,
}

pub fn align(original: &[Cue], english: &[Cue]) -> Result<Alignment> {
    ensure!(!original.is_empty(), "Open original subtitles first");
    ensure!(
        original.iter().all(|c| c.start < c.end)
            && original.windows(2).all(|w| w[0].end <= w[1].start),
        "Use Review to sort cues and fix overlapping or invalid intervals before aligning."
    );
    let mut text = vec![String::new(); original.len()];
    let mut distant = 0;
    // Whisper returns segment, not translated-word, times. Allocate the words
    // evenly across their segment and retain every word at the nearest cue.
    for segment in english {
        let n = segment.text.split_whitespace().count() as u64;
        for (i, word) in segment.text.split_whitespace().enumerate() {
            let when = segment.start + (i as u64 * 2 + 1) * segment.duration() / (n * 2);
            let right = original.partition_point(|c| c.start <= when);
            let mut index = right.saturating_sub(1);
            if right < original.len()
                && when.saturating_sub(original[index].end)
                    > original[right].start.saturating_sub(when)
            {
                index = right;
            }
            let cue = &original[index];
            if when
                .saturating_sub(cue.end)
                .max(cue.start.saturating_sub(when))
                > 2000
            {
                distant += 1;
            }
            if !text[index].is_empty() {
                text[index].push(' ');
            }
            text[index].push_str(word);
        }
    }
    ensure!(
        text.iter().any(|s| !s.is_empty()),
        "No translation text to align"
    );
    Ok(Alignment { text, distant })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_a_quiet_boundary_and_keeps_full_phrase_time_when_wrapping() {
        let mut pcm = vec![2500; 10 * RATE];
        pcm[7 * RATE..8 * RATE].fill(0);
        let cut = boundary(&pcm, RATE * 9);
        assert!((7 * RATE..8 * RATE).contains(&cut));
        let phrase = Phrase {
            start: 100,
            end: 4153,
            text: "A sentence with a few words and another one for the wrapping test.".into(),
        };
        let cues = lay_out(phrase, 3000, 14);
        assert_eq!(cues[0].start, 3100);
        assert_eq!(cues.last().unwrap().end, 7153);
        assert!(cues.windows(2).all(|w| w[0].end == w[1].start));
        assert!(
            cues.iter()
                .all(|c| c.text.lines().count() <= 2 && c.text.lines().all(|s| s.len() <= 14))
        );
    }

    #[test]
    fn bilingual_alignment_retains_all_words_and_reports_distant_timing() -> Result<()> {
        let source = [Cue::new(0, 1000, "Uno"), Cue::new(1000, 2000, "Dos")];
        let translated = [
            Cue::new(0, 2000, "one two three four"),
            Cue::new(5000, 6500, "five"),
        ];
        let result = align(&source, &translated)?;
        assert_eq!(result.text, ["one two", "three four five"]);
        assert_eq!(result.distant, 1);
        Ok(())
    }
}
