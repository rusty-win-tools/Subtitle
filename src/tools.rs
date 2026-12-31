use crate::{
    App, Dialog, Edit, Intent, SyncForm, Work,
    document::{Format, MAX_CONTENT, MAX_TEXT, Track, parse_time},
    edit::Transform,
    editor_ui::track_picker,
    files,
};
use anyhow::{Context as _, Result, ensure};
use pulse_ui::{self as ui, egui::*};

fn time_box(ui: &mut Ui, value: &mut String) {
    ui.add(
        TextEdit::singleline(value)
            .font(TextStyle::Monospace)
            .desired_width(126.)
            .hint_text("00:00:00.000"),
    );
}

impl SyncForm {
    fn transform(&self) -> Result<Transform> {
        if !self.drift {
            return Ok(Transform::Shift(self.offset));
        }
        let pair =
            |v: &[String; 2]| -> Result<[u64; 2]> { Ok([parse_time(&v[0])?, parse_time(&v[1])?]) };
        Ok(Transform::Anchors {
            source: pair(&self.source)?,
            target: pair(&self.target)?,
        })
    }
}

impl App {
    pub(super) fn media_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ScrollArea::vertical().id_salt("media-settings").show(ui, |ui| {
            ui::header(ui, "Media & speech", |ui| {
                if ui.button("Load media…").clicked() { self.open_dialog(ui.ctx(), true); }
                if self.media.is_some() && ui.button("Unload").clicked() {
                    self.player.pause();
                    self.media = None;
                    self.review = None;
                }
            });
            if let Some(media) = &self.media {
                let name = media.path.display().to_string();
                ui.add(Label::new(ui::small(t, &name)).truncate()).on_hover_text(name);
                self.transport(ui, false);
            } else {
                ui.label(ui::small(t, "Load or drop a local audio or video file. Windows decodes the first audio track for preview and recognition. You can edit subtitles without media."));
            }
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Offline speech"));
                if self.languages.is_some() {
                    ui.horizontal(|ui| { ui.spinner(); ui.label("Checking installed speech languages…"); });
                } else if self.setup.ui(ui, t) { self.refresh_languages(ui.ctx()); }
            });
            ui::panel(ui, t, |ui| {
                ui.add(Slider::new(&mut self.wrap, 20..=60).text("Characters per generated line"));
                let translate = self.setup.whisper && self.setup.translate;
                let existing = !self.editor.doc.cues.is_empty();
                if translate && existing {
                    ui.checkbox(&mut self.fill_translations, "Fill the translation track using current cue times");
                }
                let fill = translate && existing && self.fill_translations;
                let action = if fill { "Fill translations" } else if translate { "Generate English cues" } else { "Generate cues" };
                if fill {
                    ui.label(ui::small(t, "English words are assigned to the nearest original cue by estimated time. Review the results; translated word timing is approximate."));
                } else if existing {
                    ui.label(ui::small(t, "Generation creates a new document, replacing current cues only after success."));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(self.media.is_some() && self.languages.is_none(), |ui| {
                        if ui::primary(ui, t, action).clicked() { self.request(ui.ctx(), Intent::Generate(fill)); }
                    });
                    ui.add(Label::new(ui::small(t, self.setup.description())).truncate());
                });
            });
            ui.label(ui::small(t, "Speech is processed locally. Recognition quality varies by codec, language and noise. Original media is never edited."));
        });
    }

    pub(super) fn sync_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ScrollArea::vertical().id_salt("timing").show(ui, |ui| {
            ui::header(ui, "Sync & drift", |ui| {
                if ui.button("Reset form").clicked() { self.sync = SyncForm::new(&self.editor.doc); }
            });
            let Some(selected) = self.editor.cue() else {
                ui::empty(ui, t, "\u{e823}", "No cues to adjust", "Open or create subtitles first. Adjustments never change your media.");
                return;
            };
            let selected_start = selected.start;
            let count = self.editor.doc.cues.len();
            self.transport(ui, false);
            ui::panel(ui, t, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Cues");
                    ui.add(DragValue::new(&mut self.sync.from).range(1..=count).prefix("#"));
                    ui.label("to");
                    ui.add(DragValue::new(&mut self.sync.to).range(1..=count).prefix("#"));
                    if ui.button("All").clicked() { self.sync.from = 1; self.sync.to = count; }
                    if ui.button("Selected").clicked() { self.sync.from = self.editor.selected + 1; self.sync.to = self.sync.from; }
                    if ui.button("From selection").clicked() { self.sync.from = self.editor.selected + 1; self.sync.to = count; }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.sync.drift, false, "Constant shift");
                    ui.selectable_value(&mut self.sync.drift, true, "Two-point drift");
                });
                if self.sync.drift {
                    ui.label(ui::small(t, "Set two subtitle times and where they should occur in the audio. Use HH:MM:SS.mmm. Both pairs must go forward."));
                    for i in 0..2 {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(if i == 0 { "A" } else { "B" });
                            time_box(ui, &mut self.sync.source[i]);
                            if ui.button("Cue start").clicked() { self.sync.source[i] = files::stamp(selected_start, '.'); }
                            ui.label("→");
                            time_box(ui, &mut self.sync.target[i]);
                            if ui.button("Playhead").clicked() { self.sync.target[i] = files::stamp(self.player.cursor, '.'); }
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Frame-rate presets");
                        for (text, from, to) in [("24 → 25", 25_000, 24_000), ("25 → 24", 24_000, 25_000), ("23.976 → 25", 25_025, 24_000)] {
                            if ui.button(text).clicked() {
                                self.sync.source = [files::stamp(0, '.'), files::stamp(from, '.')];
                                self.sync.target = [files::stamp(0, '.'), files::stamp(to, '.')];
                            }
                        }
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        let limit = crate::document::MAX_MS as i64;
                        ui.add(DragValue::new(&mut self.sync.offset).speed(10).suffix(" ms").range(-limit..=limit));
                        if ui.button("−100").clicked() { self.sync.offset -= 100; }
                        if ui.button("+100").clicked() { self.sync.offset += 100; }
                        if ui.button("First start → playhead").clicked() {
                            self.sync.offset = self.player.cursor as i64 - self.editor.doc.cues[self.sync.from - 1].start as i64;
                        }
                    });
                    ui.label(ui::small(t, "Positive delays captions; negative makes them earlier. Drag or click and type milliseconds."));
                }
                if self.sync.from > self.sync.to {
                    ui.colored_label(t.danger, "The first cue number must not exceed the last.");
                    return;
                }
                let range = self.sync.from - 1..self.sync.to;
                let first = &self.editor.doc.cues[range.start];
                let last = &self.editor.doc.cues[range.end - 1];
                let preview = self.sync.transform().and_then(|transform| {
                    let (a, _) = transform.interval(first)?;
                    let (_, b) = transform.interval(last)?;
                    Ok((a, b, transform))
                });
                match preview {
                    Ok((a, b, transform)) => {
                        ui.label(format!("New span   {}   →   {}", files::stamp(a, '.'), files::stamp(b, '.')));
                        if ui::primary(ui, t, &format!("Apply to {} cues", range.len())).clicked() {
                            self.player.pause();
                            self.attempt(|app| {
                                app.editor.retime(range, transform)?;
                                app.sync = SyncForm::new(&app.editor.doc);
                                app.shell.notice("Adjusted timing. Undo with Ctrl+Z.");
                                Ok(())
                            });
                        }
                    }
                    Err(e) => { ui.colored_label(t.danger, e.to_string()); }
                }
            });
        });
    }

    fn replace_text(&mut self) -> Result<()> {
        ensure!(!self.find.is_empty(), "Enter text to find");
        let mut cues = self.editor.doc.cues.clone();
        let mut count = 0;
        let mut size = 0;
        for cue in &mut cues {
            for (field, enabled) in [
                (&mut cue.text, self.track != Track::Translation),
                (&mut cue.translation, self.track != Track::Original),
            ] {
                if !enabled {
                    continue;
                }
                let n = field.matches(&self.find).count();
                if n == 0 {
                    continue;
                }
                let bytes = field.len() - n * self.find.len() + n * self.replacement.len();
                ensure!(
                    bytes <= MAX_TEXT,
                    "Replacement would exceed the per-cue limit"
                );
                *field = field.replace(&self.find, &self.replacement);
                count += n;
            }
            size += cue.size();
            ensure!(
                size <= MAX_CONTENT,
                "Replacement would exceed the project limit"
            );
        }
        self.editor
            .replace(0..cues.len(), cues, self.editor.selected, "Replace text")?;
        self.text_epoch += 1;
        self.shell
            .notice(format!("Replaced {count} exact matches."));
        Ok(())
    }

    pub(super) fn review_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui::header(ui, "Review", |ui| {
            if ui
                .add_enabled(!self.editor.doc.cues.is_empty(), Button::new("Run checks"))
                .clicked()
            {
                self.attempt(|app| {
                    app.work(
                        ui.ctx(),
                        Work::Check(
                            app.editor.doc.clone(),
                            app.track,
                            app.media.as_ref().map(|m| m.duration()),
                        ),
                    )
                });
            }
        });
        if self.editor.doc.cues.is_empty() {
            ui::empty(
                ui,
                t,
                "\u{e73e}",
                "No cues to check",
                "Add or import subtitles, then check for timing and reading issues.",
            );
            return;
        }
        if track_picker(ui, &mut self.track) {
            self.review = None;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Sort by start").clicked() {
                self.edit(Edit::Sort);
            }
            if ui
                .button("Trim overlaps")
                .on_hover_text("Shorten overlapping cue ends to the next start")
                .clicked()
            {
                self.edit(Edit::Trim);
            }
            ui.checkbox(&mut self.errors_only, "Errors only");
        });
        ui.collapsing("Find & replace on this track", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.find)
                        .hint_text("Exact text")
                        .desired_width(180.),
                );
                ui.add(
                    TextEdit::singleline(&mut self.replacement)
                        .hint_text("Replacement")
                        .desired_width(180.),
                );
                if ui
                    .add_enabled(!self.find.is_empty(), Button::new("Replace all"))
                    .clicked()
                {
                    self.attempt(Self::replace_text);
                }
            });
        });
        let Some(review) = &self.review else {
            ui.label(ui::small(t, "Run checks after each edit. Errors block subtitle export. Warnings flag overlaps, order, media bounds, reading speed, line length and very short or long cues."));
            return;
        };
        let errors = review.iter().filter(|i| i.error).count();
        ui.label(ui::small(
            t,
            format!(
                "{errors} errors  ·  {} warnings  ·  Select a result to edit",
                review.len() - errors
            ),
        ));
        let visible: Vec<_> = review
            .iter()
            .filter(|i| i.error || !self.errors_only)
            .collect();
        let mut jump = None;
        ScrollArea::vertical().id_salt("issues").show_rows(
            ui,
            ui::ROW,
            visible.len(),
            |ui, rows| {
                for i in rows {
                    let issue = visible[i];
                    if ui::row(
                        ui,
                        t,
                        &[
                            (&format!("#{}", issue.index + 1), 0.15, Align::Min),
                            (
                                if issue.error { "Error" } else { "Warning" },
                                0.2,
                                Align::Min,
                            ),
                            (issue.reason, 0.65, Align::Min),
                        ],
                        false,
                        issue.error,
                    )
                    .clicked()
                    {
                        jump = Some(issue.index);
                    }
                }
            },
        );
        if let Some(index) = jump {
            self.select(index, true);
            self.expanded = false;
            self.filter.clear();
            self.page = if self.track != Track::Original
                && self.editor.doc.cues[index].translation.trim().is_empty()
            {
                3
            } else {
                0
            };
        }
    }

    pub(super) fn help_page(&self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.heading("Help & privacy");
        ScrollArea::vertical().id_salt("help").show(ui, |ui| {
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("From file to finished captions"));
                ui.label("Load local media, select a speech language and generate. Or open an SRT, VTT or project. Choose a cue to seek. Click its time to edit both ends, or scrub the waveform and use Start here or End here. Split uses the text caret and an interior playhead when available.");
                ui.label("Review timings, speech accuracy and line lengths before exporting. A .rustysub project retains both tracks and drafts. Each export creates a new file; existing files are never replaced.");
            });
            ui::panel(ui, t, |ui| {
                ui.label(ui::section("Local processing"));
                ui.label("No microphone, online service or automatic upload. Windows decodes only the first audio stream; preview plays that track, not video. Choose Silent for a text-only rehearsal. Speech and decoded audio stay in memory except for explicit exports and optional whisper.cpp working files.");
                ui.label("Only use a trusted whisper-cli.exe and matching local model. The CLI receives temporary WAV blocks. Some codecs, protected media and non-desktop language packs are unsupported. If decoding fails, try an unprotected PCM WAV.");
            });
            ui::panel(ui, t, |ui| {
                for (keys, action) in [
                    ("Ctrl+N / O / M", "New / open subtitle / load media"),
                    ("Ctrl+S / F", "Export or save / search both tracks"),
                    ("Ctrl+Z / Y", "Undo / redo"), ("Ctrl+Space", "Play or pause"),
                    ("Ctrl+Shift+Space", "Play selected cue"), ("Alt+Up / Down", "Previous / next cue"),
                    ("F2", "Edit start and end"), ("Alt+Left / Right", "Shift selected cue by 100 ms"),
                    ("Ctrl+I", "Add after selection"), ("Ctrl+Shift+Delete", "Delete selected cue"),
                    ("Ctrl+Enter / J", "Split / join next"),
                    ("Ctrl+B / F1", "Toggle navigation / help"),
                ] { ui::property(ui, t, keys, action); }
                ui.label(ui::small(t, "Structural editing shortcuts apply on Cues."));
            });
        });
    }

    pub(super) fn dialogs(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if let Some(job) = &self.job {
            let modal = Modal::new("operation".into())
                .frame(ui::card(t))
                .show(ctx, |ui| {
                    ui.set_width(410.);
                    ui.label(ui::section(job.label));
                    if let Some(progress) = &self.progress {
                        ui.label(&progress.detail);
                        if let Some(ratio) = progress.ratio {
                            ui::meter(ui, t, ratio, t.accent);
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if job.cancelled() {
                            ui.label("Cancelling…");
                        } else if job.cancellable {
                            if ui.button("Cancel").clicked() {
                                job.cancel();
                            }
                        } else {
                            ui.label("Finishing safely…");
                        }
                    });
                });
            if ctx.input(|i| i.key_pressed(Key::Escape)) && modal.should_close() {
                job.cancel();
            }
            return;
        }
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut accept = false;
        let title = match &dialog {
            Dialog::Confirm(Intent::Generate(true) | Intent::ImportTranslation(_)) => {
                "Replace translation text?"
            }
            Dialog::Confirm(Intent::Generate(false)) => "Generate a new document?",
            Dialog::Confirm(_) => "Discard unsaved changes?",
            Dialog::Time { .. } => "Cue timing",
            Dialog::Seek(_) => "Seek to time",
            Dialog::Export(..) => "Export or save a copy",
        };
        let mut timing = None;
        let dismiss = ui::dialog(ctx, t, title, |ui| {
            let mut valid = true;
            let action = match &mut dialog {
                Dialog::Confirm(intent) => match intent {
                    Intent::Generate(true) | Intent::ImportTranslation(_) => {
                        ui.label("Filled rows replace existing translations. Original wording and timing stay intact. You can undo this operation.");
                        "Replace translations"
                    }
                    Intent::Generate(false) => {
                        ui.label("This replaces the open document and its undo history on success. Cancel and save a project first to keep your edits.");
                        "Generate new"
                    }
                    _ => {
                        ui.label("Your unsaved edits will be lost. Cancel and use Export / save to keep them.");
                        "Discard changes"
                    }
                },
                Dialog::Time { start, end } => {
                    ui.label(ui::small(t, "HH:MM:SS.mmm   ·   Start and end"));
                    ui.horizontal(|ui| {
                        time_box(ui, start);
                        ui.label("→");
                        time_box(ui, end);
                    });
                    if let (Ok(a), Ok(b)) = (parse_time(start), parse_time(end))
                        && b > a
                    {
                        timing = Some((a, b));
                        ui.label(format!("Duration  ·  {} ms", b - a));
                    } else {
                        valid = false;
                        ui.colored_label(
                            t.danger,
                            "Enter valid times with the end after the start.",
                        );
                    }
                    "Apply"
                }
                Dialog::Seek(time) => {
                    time_box(ui, time);
                    if let Ok(ms) = parse_time(time) {
                        timing = Some((ms, ms));
                    } else {
                        valid = false;
                        ui.colored_label(t.danger, "Use HH:MM:SS.mmm.");
                    }
                    "Seek"
                }
                Dialog::Export(format, track) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(format, Format::Srt, "SRT");
                        ui.selectable_value(format, Format::Vtt, "WebVTT");
                        ui.selectable_value(format, Format::Project, "Project");
                    });
                    if *format == Format::Project {
                        ui.label("A .rustysub project keeps both editable tracks and metadata, including unfinished cues. No media is embedded.");
                    } else {
                        track_picker(ui, track);
                        if *format == Format::Srt && self.editor.doc.has_vtt_metadata() {
                            ui.colored_label(
                                t.warning,
                                "SRT omits WebVTT settings, identifiers and metadata.",
                            );
                        }
                        if self.translated > 0 {
                            ui.label(ui::small(
                                t,
                                "Save a project as well to retain the editable translation pair.",
                            ));
                        }
                        if self.editor.doc.cues.is_empty() {
                            valid = false;
                            ui.label("No cues to export.");
                        }
                        if *track != Track::Original && self.translated < self.editor.doc.cues.len()
                        {
                            valid = false;
                            ui.colored_label(
                                t.danger,
                                "Complete missing translations or save a project.",
                            );
                        }
                    }
                    ui.label(ui::small(
                        t,
                        "Choose a new filename. Existing files are never replaced.",
                    ));
                    "Choose file…"
                }
            };
            ui.horizontal_wrapped(|ui| {
                if ui.button("Cancel").clicked() {
                    return true;
                }
                ui.add_enabled_ui(valid, |ui| {
                    accept = ui::primary(ui, t, action).clicked();
                });
                accept
            })
            .inner
        });
        if accept {
            match dialog {
                Dialog::Confirm(action) => self.perform(ctx, action),
                Dialog::Export(format, track) => self.export(ctx, format, track),
                Dialog::Seek(_) => {
                    if let Some((ms, _)) = timing {
                        self.player.seek(ms);
                    }
                }
                Dialog::Time { .. } => self.attempt(|app| {
                    let (start, end) = timing.context("Invalid time")?;
                    let mut cue = app.editor.cue().context("Choose a cue")?.clone();
                    cue.start = start;
                    cue.end = end;
                    app.editor.update(cue, "Edit timing")?;
                    app.player.seek(start);
                    Ok(())
                }),
            }
        } else if !dismiss {
            self.dialog = Some(dialog);
        }
    }
}
