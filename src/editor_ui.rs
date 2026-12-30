use crate::{App, Dialog, Edit, Intent, document::Track, files};
use anyhow::Context as _;
use pulse_ui::{self as ui, egui::*};
use unicode_segmentation::UnicodeSegmentation;

pub fn track_picker(ui: &mut Ui, track: &mut Track) -> bool {
    let before = *track;
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(track, Track::Original, "Original");
        ui.selectable_value(track, Track::Translation, "Translation");
        ui.selectable_value(track, Track::Both, "Both lines");
    });
    before != *track
}

impl App {
    fn timeline_end(&self) -> u64 {
        let total = self
            .end
            .max(self.media.as_ref().map_or(0, |m| m.duration()));
        if total == 0 { 10_000 } else { total }
    }

    pub(super) fn play(&mut self, cue_only: bool) {
        if self.player.playing() && !cue_only {
            self.player.pause();
            return;
        }
        self.attempt(|app| {
            let output = if app.muted { None } else { app.media.as_ref() };
            let (from, to) = if cue_only {
                let cue = app.editor.cue().context("Select a cue to play")?;
                (cue.start, cue.end)
            } else {
                let end = output.map_or_else(|| app.timeline_end(), |media| media.duration());
                (
                    if app.player.cursor >= end {
                        0
                    } else {
                        app.player.cursor
                    },
                    end,
                )
            };
            app.player.play(from, to, output)
        });
    }

    fn current(&self) -> Option<usize> {
        let time = self.player.cursor;
        let cues = &self.editor.doc.cues;
        let end = self.chronology.partition_point(|&i| cues[i].start <= time);
        self.chronology[..end]
            .iter()
            .rev()
            .copied()
            .find(|&i| time < cues[i].end)
    }

    fn waveform(&mut self, ui: &mut Ui, height: f32) {
        let t = self.shell.t;
        let total = self.timeline_end();
        let span = if self.zoom_ms > 0 {
            self.zoom_ms.min(total)
        } else {
            total
        };
        let left = self.drag_origin.unwrap_or_else(|| {
            self.player
                .cursor
                .saturating_sub(span / 2)
                .min(total - span)
        });
        let right = left + span;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, "Audio timeline"));
        let x = |ms: u64| rect.left() + rect.width() * ms.saturating_sub(left) as f32 / span as f32;
        let ms = |point: Pos2| {
            let fraction = ((point.x - rect.left()) / rect.width().max(1.)).clamp(0., 1.);
            left + (fraction as f64 * span as f64).round() as u64
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 7, t.panel);
        if let Some(cue) = self.editor.cue()
            && cue.end > left
            && cue.start < right
            && cue.start < cue.end
        {
            let bounds = Rect::from_min_max(
                pos2(x(cue.start), rect.top()),
                pos2(x(cue.end.min(right)), rect.bottom()),
            );
            painter.rect_filled(bounds, 4, t.hover);
            painter.hline(
                bounds.x_range(),
                bounds.bottom() - 2.,
                Stroke::new(3_f32, t.accent),
            );
        }
        painter.hline(rect.x_range(), rect.center().y, Stroke::new(1_f32, t.line));
        if let Some(media) = &self.media {
            let width = rect.width().max(1.) as usize;
            for column in (0..width).step_by(2) {
                let start = (left + span * column as u64 / width as u64) / crate::media::PEAK_MS;
                let end = (left + span * (column + 2) as u64 / width as u64)
                    .div_ceil(crate::media::PEAK_MS);
                let Some(peaks) = media
                    .peaks
                    .get(start as usize..(end as usize).min(media.peaks.len()))
                else {
                    break;
                };
                let peak = peaks.iter().copied().fold(0f32, f32::max);
                let magnitude = peak.sqrt() * (height * 0.44);
                painter.vline(
                    rect.left() + column as f32,
                    rect.center().y - magnitude..=rect.center().y + magnitude,
                    Stroke::new(1_f32, t.series[2]),
                );
            }
        } else {
            let mut previous = -1.;
            for &i in &self.chronology {
                let cue = &self.editor.doc.cues[i];
                if cue.start > right {
                    break;
                }
                if cue.start < left {
                    continue;
                }
                let at = x(cue.start);
                if at - previous > 2. {
                    painter.vline(
                        at,
                        rect.top() + 6. ..=rect.bottom() - 6.,
                        Stroke::new(2_f32, t.series[2]),
                    );
                    previous = at;
                }
            }
        }
        let cursor = x(self.player.cursor.min(right)).clamp(rect.left() + 1., rect.right() - 1.);
        painter.vline(cursor, rect.y_range(), Stroke::new(2_f32, t.ink));
        if response.drag_started() {
            self.drag_origin = Some(left);
        }
        if (response.clicked() || response.dragged())
            && let Some(point) = response.interact_pointer_pos()
        {
            self.player.seek(ms(point));
        }
        if !response.dragged() {
            self.drag_origin = None;
        }
        if let Some(point) = response.hover_pos() {
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(format!("Seek to {}", files::stamp(ms(point), '.')));
        }
    }

    pub(super) fn transport(&mut self, ui: &mut Ui, expand: bool) {
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            if ui::primary(
                ui,
                t,
                if self.player.playing() {
                    "Pause"
                } else {
                    "Play"
                },
            )
            .on_hover_text("Play or pause  ·  Ctrl+Space")
            .clicked()
            {
                self.play(false);
            }
            if ui
                .add_enabled(self.editor.cue().is_some(), Button::new("Cue"))
                .on_hover_text("Play selected cue  ·  Ctrl+Shift+Space")
                .clicked()
            {
                self.play(true);
            }
            if ui
                .button(RichText::new(files::stamp(self.player.cursor, '.')).monospace())
                .on_hover_text("Seek to a specific time")
                .clicked()
            {
                self.player.pause();
                self.dialog = Some(Dialog::Seek(files::stamp(self.player.cursor, '.')));
            }
            ui.label(ui::small(
                t,
                format!("/ {}", files::clock(self.timeline_end())),
            ));
            if self.media.is_some() {
                if ui.checkbox(&mut self.muted, "Silent").changed() {
                    self.player.pause();
                }
            } else {
                ui.label(ui::small(t, "Silent"));
            }
            ComboBox::from_id_salt("zoom")
                .selected_text(if self.zoom_ms == 0 {
                    "All".into()
                } else {
                    format!("{} s", self.zoom_ms / 1000)
                })
                .width(74.)
                .show_ui(ui, |ui| {
                    for (ms, text) in [
                        (0, "All"),
                        (15_000, "15 s"),
                        (60_000, "60 s"),
                        (300_000, "300 s"),
                    ] {
                        ui.selectable_value(&mut self.zoom_ms, ms, text);
                    }
                });
            if expand
                && ui
                    .button(if self.expanded { "Edit" } else { "Preview" })
                    .clicked()
            {
                self.expanded = !self.expanded;
            }
        });
        self.waveform(ui, if expand && self.expanded { 72. } else { 36. });
    }

    fn preview(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let current = self.current();
        if self.expanded && track_picker(ui, &mut self.track) {
            self.review = None;
        }
        let content = current.map(|i| self.editor.doc.cues[i].content(self.track).into_owned());
        let text = content.as_deref().unwrap_or("");
        crate::scripts::observe(ui.ctx(), text);
        if self.expanded {
            ui::panel(ui, t, |ui| {
                let h = ui.available_height().max(88.);
                ui.set_min_height(h);
                ScrollArea::vertical()
                    .id_salt("preview")
                    .max_height(h)
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((h * 0.33 - 30.).max(0.));
                            if !text.is_empty() {
                                ui.add(
                                    Label::new(RichText::new(text).font(ui::bold(28.)))
                                        .wrap()
                                        .selectable(true),
                                );
                            } else {
                                ui.label(ui::small(t, "No cue at this time"));
                            }
                        });
                    });
            });
        } else {
            ui.horizontal(|ui| {
                if let Some(i) = current {
                    if ui
                        .small_button(format!("#{}", i + 1))
                        .on_hover_text("Select playing cue")
                        .clicked()
                    {
                        self.editor.select(i);
                        self.filter.clear();
                        self.caret = None;
                        self.reveal = true;
                    }
                    ui.add(
                        Label::new(RichText::new(text.replace('\n', "   /   ")).color(t.ink))
                            .truncate(),
                    )
                    .on_hover_text(text);
                } else {
                    ui.label(ui::small(
                        t,
                        "No cue at playhead  ·  Click the timeline to seek",
                    ));
                }
            });
        }
    }

    fn cue_list(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            let query = ui::search(
                ui,
                &mut self.filter,
                "Find text  ·  Ctrl+F",
                ui.available_width() - 112.,
            );
            if std::mem::take(&mut self.find_focus) {
                query.request_focus();
            }
            if ui.button("Clear").clicked() {
                self.filter.clear();
            }
        });
        self.update_index();
        if !self.filter.is_empty() {
            ui.label(ui::small(
                t,
                format!("{} matches across both tracks", self.matches.len()),
            ));
        }
        let mut list = ScrollArea::vertical()
            .id_salt("cues")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reveal)
            && let Ok(i) = self.matches.binary_search(&self.editor.selected)
        {
            let y = i as f32 * (62. + ui.spacing().item_spacing.y);
            list = list.vertical_scroll_offset((y - ui.available_height() / 3.).max(0.));
        }
        let mut select = None;
        list.show_rows(ui, 62., self.matches.len(), |ui, range| {
            for row in range {
                let i = self.matches[row];
                let cue = &self.editor.doc.cues[i];
                crate::scripts::observe(ui.ctx(), &cue.text);
                let status = if cue.blocking(Track::Original).is_some() {
                    "!  "
                } else {
                    ""
                };
                let title = format!(
                    "{status}{}   {}  ·  {:.2} s",
                    i + 1,
                    files::stamp(cue.start, '.'),
                    cue.duration() as f64 / 1000.
                );
                let text = if cue.text.is_empty() {
                    "Empty cue".into()
                } else {
                    cue.text.replace('\n', "  /  ")
                };
                let response = ui::item(ui, t, &title, &text, i == self.editor.selected)
                    .on_hover_text(&cue.text);
                if response.clicked() {
                    select = Some(i);
                }
            }
        });
        if let Some(i) = select {
            self.select(i, true);
            self.reveal = false;
        }
    }

    fn text_edit(&mut self, ui: &mut Ui, translation: bool, rows: usize) {
        let Some(cue) = self.editor.cue() else { return };
        let mut text = if translation {
            cue.translation.clone()
        } else {
            cue.text.clone()
        };
        crate::scripts::observe(ui.ctx(), &text);
        let output = TextEdit::multiline(&mut text)
            .id_salt((
                "cue-text",
                self.text_epoch,
                self.editor.selected,
                translation,
            ))
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .hint_text(if translation {
                "Type the translation…"
            } else {
                "Enter cue text…"
            })
            .show(ui);
        if std::mem::take(&mut self.focus_editor) {
            output.response.request_focus();
        }
        if !translation && output.response.has_focus() {
            self.caret = output.cursor_range.map(|r| r.primary.index);
        }
        if output.response.changed() {
            let mut next = cue.clone();
            let value = text.replace("\r\n", "\n").replace('\r', "\n");
            if translation {
                next.translation = value;
            } else {
                next.text = value;
            }
            let label = if translation {
                "Edit translation"
            } else {
                "Edit text"
            };
            self.attempt(|app| app.editor.update(next, label));
        }
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ScrollArea::vertical().id_salt("inspector").show(ui, |ui| {
            if let Some(cue) = self.editor.cue() {
                let start = files::stamp(cue.start, '.');
                let end = files::stamp(cue.end, '.');
                ui.horizontal_wrapped(|ui| {
                    if ui.button(format!("{start}  →  {end}")).on_hover_text("Edit start and end  ·  F2").clicked() { self.timing_dialog(); }
                });
                self.text_edit(ui, false, 3);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Split").on_hover_text("Split text at the caret; use the playhead if inside the cue  ·  Ctrl+Enter").clicked() { self.edit(Edit::Split); }
                    if ui.add_enabled(self.editor.selected + 1 < self.editor.doc.cues.len(), Button::new("Join next"))
                        .on_hover_text("Keep the first cue’s ID and settings  ·  Ctrl+J").clicked() { self.edit(Edit::Join); }
                    if ui.button("Delete").on_hover_text("Undoable  ·  Ctrl+Shift+Delete").clicked() { self.edit(Edit::Delete); }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Add after").on_hover_text("Ctrl+I").clicked() { self.edit(Edit::Add(false)); }
                    if ui.button("Add at playhead").clicked() { self.edit(Edit::Add(true)); }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Start here").clicked() { self.edit(Edit::Mark(true)); }
                    if ui.button("End here").clicked() { self.edit(Edit::Mark(false)); }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("−100 ms").on_hover_text("Alt+Left").clicked() { self.edit(Edit::Nudge(-100)); }
                    if ui.button("+100 ms").on_hover_text("Alt+Right").clicked() { self.edit(Edit::Nudge(100)); }
                    if ui.button("Translate").clicked() { self.page = 3; }
                });
                if let Some(cue) = self.editor.cue() {
                    if let Some(issue) = cue.blocking(Track::Original) { ui.colored_label(t.danger, issue); }
                    else {
                        let count = cue.text.graphemes(true).count();
                        let cps = count as f64 * 1000. / cue.duration() as f64;
                        ui.label(ui::small(t, format!("{count} characters  ·  {cps:.1} / s  ·  {} lines", cue.text.lines().count())));
                    }
                    if !cue.id.is_empty() { ui.label(ui::small(t, format!("ID: {}", cue.id))); }
                    if !cue.settings.is_empty() { ui.label(ui::small(t, format!("WebVTT: {}", cue.settings))); }
                }
            }
        });
    }

    pub(super) fn editor_page(&mut self, ui: &mut Ui) {
        if self.editor.doc.cues.is_empty() {
            ScrollArea::vertical().id_salt("start").show(ui, |ui| {
                if self.media.is_some() { self.transport(ui, false); }
                ui::empty(ui, self.shell.t, "\u{e8a5}", "Start a subtitle track",
                    "Drop a local audio or video file to generate captions, open SRT or WebVTT, or create your first cue. Loading media never replaces your text.");
                ui.horizontal_wrapped(|ui| {
                    if ui::primary(ui, self.shell.t, "Add first cue").clicked() { self.edit(Edit::Add(self.media.is_some())); }
                    if ui.button("Open subtitles…").clicked() { self.open_dialog(ui.ctx(), false); }
                    if ui.button("Generate from media").clicked() { self.page = 1; }
                });
            });
            return;
        }
        self.transport(ui, true);
        self.preview(ui);
        if self.expanded {
            return;
        }
        ui.columns(2, |cols| {
            self.cue_list(&mut cols[0]);
            self.inspector(&mut cols[1]);
        });
    }

    pub(super) fn translation_page(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ScrollArea::vertical().id_salt("translation").show(ui, |ui| {
            ui::header(ui, "Translate", |ui| {
                if ui.button("Speech → English").clicked() {
                    self.page = 1;
                    self.setup.whisper = true;
                    self.setup.translate = true;
                    self.fill_translations = true;
                }
                if ui.add_enabled(self.editor.cue().is_some(), Button::new("Import translation…")).on_hover_text("Pair one translated SRT or VTT per original cue, in order").clicked() {
                    self.player.pause();
                    if let Some(path) = rfd::FileDialog::new().add_filter("Translation", &["srt", "vtt"]).pick_file() {
                        self.request(ui.ctx(), Intent::ImportTranslation(path));
                    }
                }
            });
            if self.editor.cue().is_none() {
                ui::empty(ui, t, "\u{e8c1}", "No original cues yet", "Open an existing subtitle track or generate English directly from media using whisper.cpp.");
                return;
            }
            self.transport(ui, false);
            let i = self.editor.selected;
            let n = self.editor.doc.cues.len();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(i > 0, Button::new("Previous")).clicked() { self.select(i.saturating_sub(1), true); }
                ui.label(format!("Cue {} / {n}", i + 1));
                if ui.add_enabled(i + 1 < n, Button::new("Next")).clicked() { self.select(i + 1, true); }
                if ui.add_enabled(self.translated < n, Button::new("Next missing")).clicked()
                    && let Some(index) = (i+1..n).chain(0..=i).find(|&j| self.editor.doc.cues[j].translation.trim().is_empty()) {
                    self.select(index, true);
                    self.focus_editor = true;
                }
                ui::badge(ui, t, &format!("{} / {n} translated", self.translated));
            });
            ui.columns(2, |cols| {
                cols[0].label(ui::section("Original"));
                cols[1].label(ui::section("Translation"));
                if let Some(cue) = self.editor.cue() {
                    crate::scripts::observe(cols[0].ctx(), &cue.text);
                    cols[0].add(Label::new(&cue.text).wrap().selectable(true));
                }
                self.text_edit(&mut cols[1], true, 5);
            });
            ui.label(ui::small(t, "Type translations or import an equal-length file in cue order; source timing stays intact. For automatic English, choose Speech → English and use the source media. Save a .rustysub project to retain the editable pair."));
            if ui.button("Preview both tracks").clicked() {
                self.expanded = true;
                self.page = 0;
                self.track = Track::Both;
                self.review = None;
                if let Some(c) = self.editor.cue() { self.player.seek(c.start); }
            }
        });
    }
}
