#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod document;
mod edit;
mod editor_ui;
mod files;
mod generate;
mod job;
mod media;
mod player;
mod sapi;
mod scripts;
mod speech;
mod tools;

use anyhow::{Context as _, Result, ensure};
use document::{Document, Format, Issue, Track};
use edit::{Editor, Transform};
use job::{Done, Job, Progress, Work};
use media::Media;
use player::Player;
use pulse_ui::{self as ui, Shell, eframe, egui::*};
use speech::Setup;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

fn main() {
    ui::run("Subtitle", |cc, shell| App::new(&cc.egui_ctx, shell));
}

enum Intent {
    New,
    Open(PathBuf),
    Generate(bool),
    ImportTranslation(PathBuf),
    Close,
}

enum Dialog {
    Confirm(Intent),
    Time { start: String, end: String },
    Seek(String),
    Export(Format, Track),
}

enum Edit {
    Undo,
    Redo,
    Add(bool),
    Delete,
    Split,
    Join,
    Nudge(i64),
    Mark(bool),
    Sort,
    Trim,
}

struct SyncForm {
    from: usize,
    to: usize,
    offset: i64,
    drift: bool,
    source: [String; 2],
    target: [String; 2],
}

impl SyncForm {
    fn new(doc: &Document) -> Self {
        let start = doc.cues.first().map_or(0, |c| c.start);
        let end = doc.end().max(start + 1);
        let points = [files::stamp(start, '.'), files::stamp(end, '.')];
        Self {
            from: 1,
            to: doc.cues.len().max(1),
            offset: 0,
            drift: false,
            source: points.clone(),
            target: points,
        }
    }
}

struct App {
    shell: Shell,
    page: usize,
    editor: Editor,
    source: Option<PathBuf>,
    media: Option<Media>,
    player: Player,
    muted: bool,
    expanded: bool,
    track: Track,
    zoom_ms: u64,
    drag_origin: Option<u64>,
    setup: Setup,
    languages: Option<Receiver<Result<Vec<sapi::Engine>>>>,
    wrap: usize,
    fill_translations: bool,
    job: Option<Job>,
    progress: Option<Progress>,
    dialog: Option<Dialog>,
    error: Option<String>,
    closing: bool,
    allow_close: bool,
    filter: String,
    filter_cache: String,
    matches: Vec<usize>,
    find_focus: bool,
    reveal: bool,
    focus_editor: bool,
    caret: Option<usize>,
    text_epoch: u64,
    cached_rev: u64,
    end: u64,
    translated: usize,
    chronology: Vec<usize>,
    sync: SyncForm,
    review: Option<Vec<Issue>>,
    errors_only: bool,
    find: String,
    replacement: String,
}

fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl App {
    fn new(ctx: &Context, shell: Shell) -> Self {
        let doc = Document::default();
        let sync = SyncForm::new(&doc);
        let mut app = Self {
            shell,
            page: 0,
            editor: Editor::new(doc, true),
            source: None,
            media: None,
            player: Player::default(),
            muted: false,
            expanded: false,
            track: Track::Original,
            zoom_ms: 0,
            drag_origin: None,
            setup: Setup::default(),
            languages: None,
            wrap: 42,
            fill_translations: true,
            job: None,
            progress: None,
            dialog: None,
            error: None,
            closing: false,
            allow_close: false,
            filter: String::new(),
            filter_cache: String::new(),
            matches: Vec::new(),
            find_focus: false,
            reveal: false,
            focus_editor: false,
            caret: None,
            text_epoch: 0,
            cached_rev: 0,
            end: 0,
            translated: 0,
            chronology: Vec::new(),
            sync,
            review: None,
            errors_only: false,
            find: String::new(),
            replacement: String::new(),
        };
        app.refresh_languages(ctx);
        app
    }

    fn attempt(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) {
        if let Err(error) = f(self) {
            self.error = Some(format!("{error:#}"));
        }
    }

    fn refresh_languages(&mut self, ctx: &Context) {
        if self.languages.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("Subtitle languages".into())
            .spawn(move || {
                let _ = tx.send(sapi::engines());
                ctx.request_repaint();
            }) {
            Ok(_) => self.languages = Some(rx),
            Err(e) => self.error = Some(format!("Cannot list Windows languages: {e}")),
        }
    }

    fn work(&mut self, ctx: &Context, task: Work) -> Result<()> {
        ensure!(self.job.is_none(), "Finish the current operation first.");
        self.player.pause();
        self.job = Some(Job::start(ctx, task)?);
        self.error = None;
        self.progress = None;
        Ok(())
    }

    fn load(&mut self, doc: Document, source: Option<PathBuf>, saved: bool) {
        self.sync = SyncForm::new(&doc);
        self.editor = Editor::new(doc, saved);
        self.source = source;
        self.track = Track::Original;
        self.expanded = false;
        self.page = 0;
        self.filter.clear();
        self.cached_rev = 0;
        self.caret = None;
        self.review = None;
        self.text_epoch += 1;
        self.player.seek(0);
        self.reveal = true;
    }

    fn complete(&mut self, done: Done) -> Result<()> {
        match done {
            Done::Loaded(path, doc) => {
                let count = doc.cues.len();
                self.load(doc, Some(path), true);
                self.shell.notice(format!("Opened {count} cues"));
            }
            Done::Decoded(media) => {
                self.shell.notice(format!(
                    "Loaded {}  ·  {}",
                    filename(&media.path),
                    files::clock(media.duration())
                ));
                self.media = Some(media);
                self.player.seek(0);
                self.review = None;
                if self.editor.doc.cues.is_empty() {
                    self.page = 1;
                }
            }
            Done::Generated(doc) => {
                let count = doc.cues.len();
                self.load(doc, None, false);
                self.shell.notice(format!(
                    "Generated {count} cues. Review timings and wording before exporting."
                ));
            }
            Done::Translated(alignment) => {
                let mut cues = self.editor.doc.cues.clone();
                ensure!(
                    cues.len() == alignment.text.len(),
                    "Cue count changed. Please retry."
                );
                let mut filled = 0;
                for (cue, text) in cues.iter_mut().zip(alignment.text) {
                    if !text.trim().is_empty() {
                        cue.translation = text;
                        filled += 1;
                    }
                }
                let count = cues.len();
                self.editor
                    .replace(0..count, cues, self.editor.selected, "Fill translations")?;
                self.track = Track::Both;
                self.page = 3;
                self.text_epoch += 1;
                self.shell.notice(format!("Filled {filled} of {count} translations. Review the alignment; unfilled rows keep prior text."));
                if alignment.distant > 0 {
                    self.error = Some(format!(
                        "{} words were more than 2 s from an original cue and assigned to the nearest one. Check sync or undo.",
                        alignment.distant
                    ));
                }
            }
            Done::Saved(path, complete) => {
                if complete {
                    self.editor.mark_saved();
                    self.source = Some(path.clone());
                }
                let note = if complete {
                    ""
                } else {
                    "  ·  Save a project to keep both tracks and metadata."
                };
                self.shell.notice(format!("Saved {}{note}", path.display()));
            }
            Done::Checked(issues) => {
                self.review = Some(issues);
            }
        }
        Ok(())
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some(languages) = &self.languages {
            match languages.try_recv() {
                Ok(result) => {
                    self.setup.update(result);
                    self.languages = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.languages = None;
                    self.error =
                        Some("Language discovery interrupted. Use Refresh languages.".into());
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
            }
        }
        if let Some(job) = &self.job {
            if let Some(progress) = job.updates.take() {
                self.progress = Some(progress);
            }
            let result = match job.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(
                    "Operation interrupted. Your open document has not been replaced."
                ))),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                let cancelled = job.cancelled();
                self.job = None;
                self.progress = None;
                if cancelled {
                    self.shell.notice("Cancelled. Your document is unchanged.");
                } else {
                    self.attempt(|app| app.complete(result?));
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if self.player.playing() {
            self.attempt(|app| app.player.tick());
            ctx.request_repaint_after(Duration::from_millis(35));
        }
    }

    fn update_index(&mut self) {
        let changed = self.cached_rev != self.editor.revision;
        if changed {
            let cues = &self.editor.doc.cues;
            let count = cues.len().max(1);
            if self.sync.to == self.chronology.len() {
                self.sync.to = count;
            }
            self.sync.to = self.sync.to.clamp(1, count);
            self.sync.from = self.sync.from.clamp(1, self.sync.to);
            self.chronology = (0..cues.len()).collect();
            if !cues.is_sorted_by_key(|c| c.start) {
                self.chronology.sort_by_key(|&i| cues[i].start);
            }
            self.end = self.editor.doc.end();
            self.translated = self.editor.doc.translations();
            self.cached_rev = self.editor.revision;
            self.review = None;
        }
        if changed || self.filter_cache != self.filter {
            self.filter_cache.clone_from(&self.filter);
            let mut query = ui::TextFilter::new(self.filter.trim());
            self.matches = self
                .editor
                .doc
                .cues
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    (query.matches(&c.text) || query.matches(&c.translation)).then_some(i)
                })
                .collect();
        }
    }

    fn select(&mut self, index: usize, seek: bool) {
        self.editor.select(index);
        self.caret = None;
        self.reveal = true;
        if seek && let Some(cue) = self.editor.cue() {
            self.player.seek(cue.start);
        }
    }

    fn edit(&mut self, action: Edit) {
        self.player.pause();
        let before = self.editor.revision;
        let focus = matches!(action, Edit::Add(_) | Edit::Split);
        self.attempt(|app| {
            let index = app.editor.selected;
            match action {
                Edit::Undo => app.editor.undo(),
                Edit::Redo => app.editor.redo(),
                Edit::Add(at_cursor) => {
                    app.editor.insert(at_cursor.then_some(app.player.cursor))?
                }
                Edit::Delete => app.editor.delete()?,
                Edit::Join => app.editor.join()?,
                Edit::Split => app.editor.split(app.caret, app.player.cursor)?,
                Edit::Nudge(ms) => app.editor.retime(index..index + 1, Transform::Shift(ms))?,
                Edit::Mark(start) => {
                    let mut cue = app.editor.cue().context("Choose a cue")?.clone();
                    if start {
                        cue.start = app.player.cursor;
                    } else {
                        cue.end = app.player.cursor;
                    }
                    ensure!(
                        cue.start < cue.end,
                        "End must be later than start. Seek to a different position."
                    );
                    app.editor.update(cue, "Set cue time")?;
                }
                Edit::Sort => app.editor.sort()?,
                Edit::Trim => app.editor.trim()?,
            }
            Ok(())
        });
        if before != self.editor.revision {
            self.caret = None;
            self.text_epoch += 1;
            self.reveal = true;
            if focus {
                self.filter.clear();
                self.focus_editor = true;
                self.page = 0;
            }
            self.update_index();
        }
    }

    fn route_file(&mut self, ctx: &Context, path: PathBuf) {
        if Format::from_path(&path).is_ok() {
            self.request(ctx, Intent::Open(path));
        } else if media::EXTENSIONS.contains(&files::extension(&path).as_str()) {
            self.attempt(|app| app.work(ctx, Work::Media(path)));
        } else {
            self.error =
                Some("Choose an SRT, VTT, .rustysub project or supported local media file.".into());
        }
    }

    fn open_dialog(&mut self, ctx: &Context, media: bool) {
        self.player.pause();
        let dialog = rfd::FileDialog::new();
        let dialog = if media {
            dialog
                .set_title("Load audio or video")
                .add_filter("Audio or video", media::EXTENSIONS)
        } else {
            dialog
                .set_title("Open subtitles")
                .add_filter("Subtitles or project", &["srt", "vtt", "rustysub"])
        };
        if let Some(path) = dialog.pick_file() {
            self.route_file(ctx, path);
        }
    }

    fn request(&mut self, ctx: &Context, intent: Intent) {
        self.player.pause();
        let confirm = match &intent {
            Intent::Generate(true) | Intent::ImportTranslation(_) => self
                .editor
                .doc
                .cues
                .iter()
                .any(|c| !c.translation.is_empty()),
            Intent::Generate(false) => self.editor.dirty() || !self.editor.doc.cues.is_empty(),
            _ => self.editor.dirty(),
        };
        if confirm {
            self.dialog = Some(Dialog::Confirm(intent));
        } else {
            self.perform(ctx, intent);
        }
    }

    fn perform(&mut self, ctx: &Context, intent: Intent) {
        self.attempt(|app| {
            match intent {
                Intent::New => app.load(Document::default(), None, true),
                Intent::Open(path) => app.work(ctx, Work::Open(path))?,
                Intent::Generate(fill) => {
                    let pcm = app
                        .media
                        .as_ref()
                        .context("Load audio or video first")?
                        .pcm
                        .clone();
                    let engine = app.setup.engine()?;
                    let align = fill.then(|| app.editor.doc.cues.clone());
                    app.work(
                        ctx,
                        Work::Generate {
                            engine,
                            pcm,
                            width: app.wrap,
                            dir: app.shell.dir.clone(),
                            align,
                        },
                    )?;
                }
                Intent::ImportTranslation(path) => app.work(
                    ctx,
                    Work::ImportTranslation(path, app.editor.doc.cues.len()),
                )?,
                Intent::Close => {
                    app.allow_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            Ok(())
        });
    }

    fn export_dialog(&mut self) {
        self.player.pause();
        let format = self
            .source
            .as_deref()
            .and_then(|p| Format::from_path(p).ok())
            .unwrap_or_default();
        let default = if self.translated > 0 || self.editor.doc.cues.is_empty() {
            Format::Project
        } else {
            format
        };
        self.dialog = Some(Dialog::Export(default, self.track));
    }

    fn export(&mut self, ctx: &Context, format: Format, track: Track) {
        let ext = format.extension();
        let stem = self
            .source
            .as_deref()
            .or_else(|| self.media.as_ref().map(|m| m.path.as_path()))
            .and_then(Path::file_stem)
            .unwrap_or_else(|| std::ffi::OsStr::new("Subtitles"))
            .to_string_lossy();
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save to a new file")
            .set_file_name(format!("{stem}-edited.{ext}"))
            .add_filter("Subtitle", &[ext])
            .save_file()
        else {
            return;
        };
        self.attempt(|app| {
            let path = files::destination(path, ext)?;
            app.work(
                ctx,
                Work::Save {
                    path,
                    document: app.editor.doc.clone(),
                    format,
                    track,
                },
            )
        });
    }

    fn timing_dialog(&mut self) {
        if let Some(cue) = self.editor.cue() {
            self.player.pause();
            self.dialog = Some(Dialog::Time {
                start: files::stamp(cue.start, '.'),
                end: files::stamp(cue.end, '.'),
            });
        }
    }

    fn keyboard(&mut self, ctx: &Context) {
        let ctrl = Modifiers::CTRL;
        let shift = ctrl | Modifiers::SHIFT;
        let key = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if key(ctrl, Key::O) {
            self.open_dialog(ctx, false);
        } else if key(ctrl, Key::M) {
            self.open_dialog(ctx, true);
        } else if key(ctrl, Key::N) {
            self.request(ctx, Intent::New);
        } else if key(ctrl, Key::S) {
            self.export_dialog();
        } else if key(shift, Key::Z) || key(ctrl, Key::Y) {
            self.edit(Edit::Redo);
        } else if key(ctrl, Key::Z) {
            self.edit(Edit::Undo);
        } else if key(ctrl, Key::F) {
            self.page = 0;
            self.expanded = false;
            self.find_focus = true;
        } else if key(shift, Key::Space) {
            self.play(true);
        } else if key(ctrl, Key::Space) {
            self.play(false);
        } else if key(Modifiers::NONE, Key::F1) {
            self.page = 5;
        } else if key(Modifiers::NONE, Key::F2) {
            self.timing_dialog();
        } else if self.expanded && key(Modifiers::NONE, Key::Escape) {
            self.expanded = false;
        } else if matches!(self.page, 0 | 3) {
            if key(Modifiers::ALT, Key::ArrowUp) {
                self.select(self.editor.selected.saturating_sub(1), true);
            } else if key(Modifiers::ALT, Key::ArrowDown) {
                self.select(self.editor.selected + 1, true);
            } else if self.page == 0 {
                if key(ctrl, Key::I) {
                    self.edit(Edit::Add(false));
                } else if key(shift, Key::Delete) {
                    self.edit(Edit::Delete);
                } else if key(ctrl, Key::Enter) {
                    self.edit(Edit::Split);
                } else if key(ctrl, Key::J) {
                    self.edit(Edit::Join);
                } else if key(Modifiers::ALT, Key::ArrowLeft) {
                    self.edit(Edit::Nudge(-100));
                } else if key(Modifiers::ALT, Key::ArrowRight) {
                    self.edit(Edit::Nudge(100));
                }
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("New")
                .on_hover_text("New document  ·  Ctrl+N")
                .clicked()
            {
                self.request(ui.ctx(), Intent::New);
            }
            if ui
                .button("Open…")
                .on_hover_text("Open subtitles or a project  ·  Ctrl+O")
                .clicked()
            {
                self.open_dialog(ui.ctx(), false);
            }
            if ui
                .button("Media…")
                .on_hover_text("Load audio or video  ·  Ctrl+M")
                .clicked()
            {
                self.open_dialog(ui.ctx(), true);
            }
            let undo = self.editor.undo_name();
            if ui
                .add_enabled(undo.is_some(), Button::new("Undo"))
                .on_hover_text(format!("{}  ·  Ctrl+Z", undo.unwrap_or("Nothing to undo")))
                .clicked()
            {
                self.edit(Edit::Undo);
            }
            let redo = self.editor.redo_name();
            if ui
                .add_enabled(redo.is_some(), Button::new("Redo"))
                .on_hover_text(format!("{}  ·  Ctrl+Y", redo.unwrap_or("Nothing to redo")))
                .clicked()
            {
                self.edit(Edit::Redo);
            }
            if ui::primary(ui, t, "Export / save…")
                .on_hover_text("Save as a new file  ·  Ctrl+S")
                .clicked()
            {
                self.export_dialog();
            }
        });
        ui.horizontal(|ui| {
            ui::badge(ui, t, &format!("{} cues", self.editor.doc.cues.len()));
            if self.editor.dirty() {
                ui.colored_label(t.warning, "Unsaved");
            }
            let name = self
                .source
                .as_deref()
                .map(filename)
                .unwrap_or_else(|| "Untitled".into());
            let media = self
                .media
                .as_ref()
                .map_or_else(|| "No media".to_owned(), |m| filename(&m.path));
            let label = format!("{name}   /   {media}");
            if self.player.playing()
                && (self.page > 3 || self.editor.doc.cues.is_empty())
                && ui.button("Pause").clicked()
            {
                self.player.pause();
            }
            ui.add(Label::new(ui::small(t, &label)).truncate())
                .on_hover_text(label);
        });
        if let Some(message) = &self.error {
            let mut dismiss = false;
            ui.horizontal_top(|ui| {
                dismiss = ui.button("Dismiss").clicked();
                ScrollArea::vertical()
                    .id_salt("error")
                    .max_height(56.)
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(RichText::new(message).color(t.danger))
                                .selectable(true)
                                .wrap(),
                        );
                    });
            });
            if dismiss {
                self.error = None;
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        self.update_index();
        if !self.allow_close && ctx.input(|i| i.viewport().close_requested()) {
            self.player.pause();
            if self.job.is_none() && !self.editor.dirty() {
                self.allow_close = true;
                return;
            }
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            if let Some(job) = &self.job {
                job.cancel();
            }
        }
        if self.closing && self.job.is_none() {
            self.closing = false;
            self.request(ctx, Intent::Close);
        }
        if self.dialog.is_none() && self.job.is_none() && !self.allow_close {
            match ui::dropped(ctx).as_slice() {
                [] => self.keyboard(ctx),
                [path] => self.route_file(ctx, path.clone()),
                _ => {
                    self.error = Some(
                        "Drop one file at a time. Loading media keeps the current subtitles."
                            .into(),
                    )
                }
            }
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e8a5}", "Cues"),
                ("\u{e8d6}", "Media & speech"),
                ("\u{e823}", "Sync & drift"),
                ("\u{e8c1}", "Translate"),
                ("\u{e73e}", "Review"),
                ("\u{e897}", "Help & privacy"),
            ],
            "Ctrl+Space   Play / pause\nCtrl+S   Export or save",
        );
        ui::body(self.shell.t).show(ctx, |ui| {
            ui.add_enabled_ui(self.dialog.is_none() && self.job.is_none(), |ui| {
                self.toolbar(ui);
                self.update_index();
                match self.page {
                    0 => self.editor_page(ui),
                    1 => self.media_page(ui),
                    2 => self.sync_page(ui),
                    3 => self.translation_page(ui),
                    4 => self.review_page(ui),
                    _ => self.help_page(ui),
                }
            });
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }
}
