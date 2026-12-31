using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;
using System.Text;
using System.Text.Json;
using Windows.ApplicationModel.DataTransfer;
using Windows.Media.Core;
using Windows.Media.Playback;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly DispatcherTimer cueTimer = new() { Interval = TimeSpan.FromMilliseconds(50) };
    private MediaPlayer? cuePlayer;
    private MediaSource? cueSource;
    private bool editorClosed;

    partial void OnPreviewClosed()
    {
        editorClosed = true;
        cueTimer.Stop();
        cuePlayer?.Dispose();
        cueSource?.Dispose();
    }

    private static StackPanel Across(params UIElement[] children)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var item in children) panel.Children.Add(item);
        return panel;
    }

    private static StackPanel Column(params UIElement[] children)
    {
        var panel = new StackPanel { Spacing = 10 };
        foreach (var item in children) panel.Children.Add(item);
        return panel;
    }

    private static TextBox StampBox(string label, string value = "00:00:00.000") =>
        new() { Header = label, Text = value, Width = 146, MaxLength = 13 };

    private static string CueTime(long ms) =>
        $"{ms / 3_600_000:00}:{ms / 60_000 % 60:00}:{ms / 1000 % 60:00}.{ms % 1000:000}";

    private static ComboBox Options(string label, params string[] values) =>
        new() { Header = label, ItemsSource = values, SelectedIndex = 0, MinWidth = 174 };

    private static string SpokenLanguage(string code)
    {
        if (code == "auto") return "Detect automatically";
        if (code == "jw") return "Javanese · jw";
        if (code == "yue") return "Cantonese · yue";
        try { return $"{CultureInfo.GetCultureInfo(code).EnglishName} · {code}"; }
        catch (CultureNotFoundException) { return code; }
    }

    private void BuildPages()
    {
        var editorPage = new ScrollViewer();
        var translationPage = new ScrollViewer();
        var cueSlot = new Grid();
        var referenceSlot = new Grid();
        var syncSlot = new Grid();
        var translationSlot = new Grid();
        var document = Heading("Untitled");
        document.TextTrimming = TextTrimming.CharacterEllipsis;
        var summary = Caption("Add a cue to start, or open an SRT, VTT or project.");
        var list = new ListView { Height = 320, SelectionMode = ListViewSelectionMode.Single };
        AutomationProperties.SetName(list, "Subtitle cues");
        var filter = new TextBox { PlaceholderText = "Search both tracks   ·   Ctrl+F", MaxLength = 1024 };
        AutomationProperties.SetName(filter, "Filter original and translated cue text");
        var nextPage = new Button { Content = "Next 250" };
        var previousPage = new Button { Content = "Previous 250" };
        var editHeading = Heading("Cue");
        var cueInfo = Caption("");
        cueInfo.TextWrapping = TextWrapping.Wrap;
        cueInfo.IsTextSelectionEnabled = true;
        var begin = StampBox("Start");
        var finish = StampBox("End");
        var original = new TextBox { Header = "Original", AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 84, MaxHeight = 180 };
        var translation = new TextBox { Header = "Translation", AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 72, MaxHeight = 180 };
        var translatedText = new TextBox { Header = "Translation", AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, MinHeight = 152, MaxHeight = 260 };
        var sourceText = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        var pairedStatus = Caption("Open original subtitles before translating.");
        pairedStatus.TextWrapping = TextWrapping.Wrap;
        var editState = Caption("Changes are applied before moving to another cue.");
        editState.TextWrapping = TextWrapping.Wrap;
        var undo = new Button { Content = "Undo", IsEnabled = false };
        var redo = new Button { Content = "Redo", IsEnabled = false };
        var preview = new MediaPlayerElement { Height = 230, AreTransportControlsEnabled = true, AutoPlay = false };
        AutomationProperties.SetName(preview, "Reference media");
        var playback = new SubtitlePlayback(this);
        var mediaName = Heading("No media loaded");
        mediaName.TextTrimming = TextTrimming.CharacterEllipsis;
        var languages = new ComboBox { Header = "Offline Windows dictation language", MinWidth = 300, PlaceholderText = "Refresh languages to choose" };
        var lineWidth = new NumberBox { Header = "Characters per line", Minimum = 20, Maximum = 60, Value = 42, Width = 180, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var activity = Caption("Only the selected file's audio is analyzed. No microphone or upload.");
        activity.TextWrapping = TextWrapping.Wrap;
        var jobBar = new ProgressBar { Maximum = 100, Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(jobBar, "Media processing");
        var scope = Options("Change", "All cues", "Selected cue", "From selection onward", "Range of cue numbers");
        NumberBox Number(string label) => new()
        {
            Header = label, Minimum = 1, Maximum = 50_000, Value = 1, Width = 142,
            SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact
        };
        var first = Number("First");
        var last = Number("Last");
        var range = Across(first, last);
        range.Visibility = Visibility.Collapsed;
        scope.SelectionChanged += (_, _) => range.Visibility = ShowIf(scope.SelectedIndex == 3);
        var shift = new NumberBox { Header = "Offset in ms (+ later)", Value = 0, SmallChange = 100, Width = 200, Minimum = -3599999999d, Maximum = 3599999999d, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var a = StampBox("Original A");
        var x = StampBox("Correct A");
        var b = StampBox("Original B", "00:01:00.000");
        var y = StampBox("Correct B", "00:01:00.000");
        var checkTrack = Options("Review track", "Original", "Translation", "Both");
        var issues = new ListView { MaxHeight = 260, IsItemClickEnabled = true };
        AutomationProperties.SetName(issues, "Select an issue to edit the cue");
        var report = Caption("Run checks to find timing, reading speed or text problems.");
        var format = Options("Save as", "Project · .rustysub", "SubRip · .srt", "WebVTT · .vtt");
        var exportTrack = Options("Export track", "Original", "Translation", "Both");
        exportTrack.IsEnabled = false;
        format.SelectionChanged += (_, _) => exportTrack.IsEnabled = format.SelectedIndex > 0;
        var fileName = new TextBox { Header = "New filename, without extension", Text = "Subtitles", MaxLength = 200 };
        var saved = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        bool rendering = false, pending = false, dirty = false, busy = false;
        int offset = 0, selected = 0, count = 0, matched = 0;
        int reviewOffset = 0, reviewTotal = 0;
        int[] indices = [];
        long start = 0, end = 0, documentStart = 0, documentEnd = 0, serial = -1, revision = -1;
        string? mediaPath = null;
        long Position() => playback.Position;
        string Track(ComboBox control) => new[] { "original", "translation", "both" }[control.SelectedIndex];
        string Scope() => new[] { "all", "selected", "after", "range" }[scope.SelectedIndex];

        CanClosePreviewAsync = async () =>
        {
            if (busy)
            {
                Notify("Finish or cancel the active task before closing.", InfoBarSeverity.Warning);
                return false;
            }
            return !(pending || dirty) || await ConfirmAsync("Discard changes?", "Unsaved edits will be lost.", "Discard");
        };

        var fields = new[] { original, translation, begin, finish };
        string[] committed = fields.Select(field => field.Text).ToArray();
        translatedText.TextChanging += (_, _) =>
        {
            if (!rendering && translation.Text != translatedText.Text) translation.Text = translatedText.Text;
        };
        translation.TextChanging += (_, _) =>
        {
            if (!rendering && translatedText.Text != translation.Text) translatedText.Text = translation.Text;
        };
        void MarkPending(object sender, TextChangedEventArgs args)
        {
            if (rendering || count == 0) return;
            pending = !fields.Select(field => field.Text).SequenceEqual(committed);
            editState.Text = pending ? "Editing · Apply or move to another cue to keep these changes." : "Changes apply before moving to another cue.";
        }
        foreach (var field in fields) field.TextChanged += MarkPending;

        void ResetTiming()
        {
            first.Value = 1;
            last.Value = Math.Max(1, count);
            scope.SelectedIndex = 0;
            shift.Value = 0;
            a.Text = x.Text = CueTime(documentStart);
            b.Text = y.Text = CueTime(Math.Min(3_599_999_999, Math.Max(documentStart + 1, documentEnd)));
        }

        void Render(JsonElement state)
        {
            rendering = true;
            try
            {
                bool replaced = serial != state.GetProperty("serial").GetInt64();
                bool changed = replaced || revision != state.GetProperty("revision").GetInt64();
                serial = state.GetProperty("serial").GetInt64();
                revision = state.GetProperty("revision").GetInt64();
                offset = state.GetProperty("offset").GetInt32();
                selected = state.GetProperty("selected").GetInt32();
                count = state.GetProperty("count").GetInt32();
                documentStart = state.GetProperty("first").GetInt64();
                documentEnd = state.GetProperty("end").GetInt64();
                matched = state.GetProperty("matches").GetInt32();
                indices = state.GetProperty("indices").Deserialize<int[]>() ?? [];
                filter.Text = state.GetProperty("query").GetString() ?? "";
                previousPage.IsEnabled = offset > 0;
                nextPage.IsEnabled = offset + indices.Length < matched;
                first.Maximum = last.Maximum = Math.Max(1, count);
                if (scope.SelectedIndex != 3) last.Value = Math.Max(1, count);
                if (replaced)
                {
                    ResetTiming();
                    saved.Text = "";
                    string? stem = System.IO.Path.GetFileNameWithoutExtension(state.GetProperty("name").GetString());
                    fileName.Text = string.IsNullOrWhiteSpace(stem) || stem == "Untitled" ? "Subtitles" : $"{stem} - edited";
                }
                dirty = state.GetProperty("dirty").GetBoolean();
                document.Text = $"{state.GetProperty("name")}{(dirty ? "  •  Unsaved" : "")}";
                summary.Text = count == 0 ? "Add a cue, open subtitles or generate from audio." :
                    matched == 0 ? "No matches on either track. Clear the filter to show all cues." :
                    $"{count} cues · {state.GetProperty("translations")} translated · {offset + 1}–{offset + indices.Length} of {matched}" +
                    (filter.Text.Length == 0 ? "" : " matches");
                list.ItemsSource = state.GetProperty("rows").Deserialize<string[]>();
                list.SelectedIndex = Array.IndexOf(indices, selected);
                if (list.SelectedItem != null) list.ScrollIntoView(list.SelectedItem);
                editHeading.Text = count == 0 ? "No cue selected" : $"Cue {selected + 1} of {count}";
                var cue = state.GetProperty("cue");
                begin.Text = count == 0 ? "" : cue.GetProperty("start").GetString();
                finish.Text = count == 0 ? "" : cue.GetProperty("end").GetString();
                original.Text = count == 0 ? "" : cue.GetProperty("text").GetString() ?? "";
                translation.Text = count == 0 ? "" : cue.GetProperty("translation").GetString() ?? "";
                start = count == 0 ? 0 : cue.GetProperty("ms").GetInt64();
                end = count == 0 ? 0 : cue.GetProperty("stop").GetInt64();
                sourceText.Text = original.Text;
                translatedText.Text = translation.Text;
                translatedText.IsEnabled = count > 0;
                pairedStatus.Text = count == 0 ? "Open original subtitles before translating." :
                    $"Cue {selected + 1} of {count}   ·   {begin.Text} – {finish.Text}   ·   {state.GetProperty("translations")} translated";
                cueInfo.Text = "";
                if (count > 0)
                {
                    int chars = cue.GetProperty("characters").GetInt32();
                    cueInfo.Text = cue.GetProperty("issue").GetString() ??
                        $"{chars} characters   ·   {1000d * chars / (end - start):0.0} per second   ·   {cue.GetProperty("lines")} lines";
                    if (cue.GetProperty("id").GetString() is { Length: > 0 } id) cueInfo.Text += $"\nID: {id}";
                    if (cue.GetProperty("settings").GetString() is { Length: > 0 } settings) cueInfo.Text += $"\nWebVTT: {settings}";
                }
                undo.IsEnabled = state.GetProperty("undo").ValueKind == JsonValueKind.String;
                redo.IsEnabled = state.GetProperty("redo").ValueKind == JsonValueKind.String;
                ToolTipService.SetToolTip(undo, state.GetProperty("undo").GetString());
                ToolTipService.SetToolTip(redo, state.GetProperty("redo").GetString());
                foreach (var field in fields) field.IsEnabled = count > 0;
                var media = state.GetProperty("media");
                string? previousMedia = mediaPath;
                if (media.ValueKind == JsonValueKind.Object)
                {
                    mediaPath = media.GetProperty("path").GetString();
                    mediaName.Text = System.IO.Path.GetFileName(mediaPath);
                    ToolTipService.SetToolTip(mediaName, mediaPath);
                }
                else
                {
                    mediaPath = null;
                    mediaName.Text = "No media loaded";
                    ToolTipService.SetToolTip(mediaName, null);
                }
                playback.Reset(serial, revision, documentEnd, mediaPath == null ? 0 : media.GetProperty("duration").GetInt64(),
                    count == 0 ? null : new SubtitleLine(selected, start, end, original.Text, translation.Text));
                committed = fields.Select(field => field.Text).ToArray();
                pending = false;
                editState.Text = "Changes apply before moving to another cue.";
                if (changed || previousMedia != mediaPath)
                {
                    reviewOffset = reviewTotal = 0;
                    issues.Items.Clear();
                    report.Text = "Run checks to find timing, reading speed or text problems.";
                }
            }
            finally { rendering = false; }
        }

        async Task CommitAsync()
        {
            if (!pending) return;
            Render(await CallAsync(new
            {
                op = "update", index = selected, start = begin.Text, end = finish.Text,
                text = original.Text, translation = translation.Text
            }));
        }

        async Task RunEditorAsync(Func<Task> work)
        {
            if (busy) throw new InvalidOperationException("Finish the current operation first.");
            busy = true;
            editorPage.IsEnabled = translationPage.IsEnabled = false;
            try { await work(); }
            finally { busy = false; editorPage.IsEnabled = translationPage.IsEnabled = true; }
        }

        Task EditAsync(object request, bool commit = true) => RunEditorAsync(async () =>
        {
            if (commit) await CommitAsync();
            Render(await CallAsync(request));
        });

        void Seek(long ms) => playback.Seek(ms);
        async Task SelectAsync(int index, bool reveal = false)
        {
            if (index < 0 || index >= count) return;
            try
            {
                await EditAsync(new { op = "select", index, reveal });
                Seek(start);
            }
            catch
            {
                rendering = true;
                list.SelectedIndex = Array.IndexOf(indices, selected);
                rendering = false;
                throw;
            }
        }
        list.SelectionChanged += async (_, _) =>
        {
            if (!rendering && list.SelectedIndex >= 0 && list.SelectedIndex < indices.Length && selected != indices[list.SelectedIndex])
                await GuardAsync(() => SelectAsync(indices[list.SelectedIndex]));
        };
        playback.SelectRequested = async index => { await SelectAsync(index, true); GoTo(0); };
        issues.ItemClick += async (_, args) =>
        {
            if (args.ClickedItem is ListViewItem { Tag: int index })
                await GuardAsync(async () => { await SelectAsync(index, true); GoTo(0); });
        };
        foreach (var field in fields)
            field.IsEnabled = false;

        async Task<bool> CanReplaceAsync() => !(dirty || pending) ||
            await ConfirmAsync("Replace unsaved cues?", "Save a project first if you need the original and translation tracks.", "Discard changes");
        string[] documentTypes = [".srt", ".vtt", ".rustysub", ".json"];
        async Task OpenDocumentAsync(string path)
        {
            if (!await CanReplaceAsync()) return;
            await EditAsync(new { op = "open", path, confirmed = true }, false);
            Seek(0);
            await playback.LoadTimelineAsync();
            GoTo(0);
        }
        async Task PickDocumentAsync()
        {
            if (!busy && await OpenFileAsync(documentTypes) is string path) await OpenDocumentAsync(path);
        }
        var open = ActionButton("Open subtitles", PickDocumentAsync, true);
        async Task NewDocumentAsync()
        {
            if (!await CanReplaceAsync()) return;
            await EditAsync(new { op = "new", confirmed = true }, false);
            Seek(0);
            GoTo(0);
        }
        var create = ActionButton("New", NewDocumentAsync);
        undo.Click += async (_, _) => await GuardAsync(() => EditAsync(new { op = "undo" }));
        redo.Click += async (_, _) => await GuardAsync(() => EditAsync(new { op = "redo" }));

        Task PlayAsync(bool onlyCue) => RunEditorAsync(async () =>
        {
            await CommitAsync();
            if (onlyCue && (count == 0 || end <= start)) throw new InvalidOperationException("Select a cue with valid timing.");
            await playback.LoadTimelineAsync();
            if (onlyCue) playback.Play(start, end);
            else playback.Play();
        });
        playback.PlayRequested = PlayAsync;

        async Task LoadPreviewAsync(string? path)
        {
            playback.Pause();
            if (cuePlayer != null) cuePlayer.Source = null;
            cueSource?.Dispose();
            cueSource = null;
            Seek(0);
            if (path == null) return;
            await playback.LoadWaveAsync();
            var file = await StorageFile.GetFileFromPathAsync(path);
            if (editorClosed) return;
            if (cuePlayer == null)
            {
                cuePlayer = new MediaPlayer { AutoPlay = false };
                preview.SetMediaPlayer(cuePlayer);
                cuePlayer.MediaOpened += (_, _) => DispatcherQueue.TryEnqueue(() =>
                {
                    if (!editorClosed) playback.ReferenceReady();
                });
                cuePlayer.MediaFailed += (_, _) => DispatcherQueue.TryEnqueue(() =>
                {
                    if (editorClosed) return;
                    playback.UseSilent();
                    Notify("Reference playback failed. Silent rehearsal and the decoded waveform are still available.", InfoBarSeverity.Warning);
                });
            }
            cueSource = MediaSource.CreateFromStorageFile(file);
            cuePlayer.Source = cueSource;
        }
        var cancel = ActionButton("Cancel", async () =>
        {
            activity.Text = "Cancelling…";
            await CallAsync(new { op = "cancel" });
        });
        cancel.Visibility = Visibility.Collapsed;
        async Task ProcessAsync(object request, bool decoding, bool filling = false)
        {
            if (busy) return;
            busy = true;
            editorPage.IsEnabled = translationPage.IsEnabled = false;
            jobBar.IsIndeterminate = true;
            jobBar.Visibility = cancel.Visibility = Visibility.Visible;
            activity.Text = decoding ? "Decoding the selected audio…" : "Processing the selected audio with the chosen recognizer…";
            try
            {
                await CommitAsync();
                playback.Pause();
                await CallAsync(request);
                while (!editorClosed)
                {
                    await Task.Delay(240);
                    if (editorClosed) return;
                    var result = await CallAsync(new { op = "progress" });
                    if (!result.GetProperty("done").GetBoolean())
                    {
                        double total = result.GetProperty("duration").GetDouble();
                        jobBar.IsIndeterminate = total == 0;
                        if (total > 0) jobBar.Value = Math.Min(100, result.GetProperty("position").GetDouble() * 100 / total);
                        if (!decoding) activity.Text = $"Processing {CueTime(result.GetProperty("position").GetInt64())}   ·   {result.GetProperty("cues")} cues so far";
                        continue;
                    }
                    if (result.GetProperty("cancelled").GetBoolean())
                    {
                        activity.Text = "Cancelled. Your existing cues were kept.";
                        return;
                    }
                    var state = result.GetProperty("document");
                    Render(state);
                    if (decoding) await LoadPreviewAsync(state.GetProperty("media").GetProperty("path").GetString());
                    activity.Text = decoding ? "Reference audio ready." : filling ?
                        $"Filled translations · {result.GetProperty("distant")} words over 2 seconds from a cue." :
                        $"Generated {count} cues. Review timing and text before exporting.";
                    if (!decoding)
                    {
                        if (!filling) Seek(0);
                        await playback.LoadTimelineAsync();
                        GoTo(0);
                        Notify(activity.Text);
                    }
                    return;
                }
            }
            catch (Exception ex) { activity.Text = ex.Message; throw; }
            finally { busy = false; editorPage.IsEnabled = translationPage.IsEnabled = true; jobBar.Visibility = cancel.Visibility = Visibility.Collapsed; }
        }

        Task SplitAsync()
        {
            int caret = original.Text[..Math.Min(original.SelectionStart, original.Text.Length)].ReplaceLineEndings("\n").EnumerateRunes().Count();
            return EditAsync(new { op = "split", caret, position = Position() });
        }
        Task NudgeAsync(long ms) => EditAsync(new { op = "shift", scope = "selected", ms });
        async Task MissingAsync()
        {
            await EditAsync(new { op = "missing" });
            Seek(start);
            if (translationPage.Visibility == Visibility.Visible) translatedText.Focus(FocusState.Keyboard);
            else { GoTo(0); translation.Focus(FocusState.Keyboard); }
        }
        Task FilterAsync(string query) => EditAsync(new { op = "filter", query });
        filter.KeyDown += async (_, args) =>
        {
            if (args.Key != VirtualKey.Enter || busy) return;
            args.Handled = true;
            await GuardAsync(() => FilterAsync(filter.Text));
        };
        async Task PageAsync(int target)
        {
            if (target < 0 || target >= matched) return;
            await EditAsync(new { op = "page", offset = target });
            Seek(start);
        }
        previousPage.Click += async (_, _) => await GuardAsync(() => PageAsync(offset - 250));
        nextPage.Click += async (_, _) => await GuardAsync(() => PageAsync(offset + 250));
        Task AddAfterAsync() => count == 0 && mediaPath != null ?
            EditAsync(new { op = "insert_here", position = Position() }) : EditAsync(new { op = "insert" });
        var cueList = Card(Column(document, summary,
            Row(ActionButton("Filter", () => FilterAsync(filter.Text)), filter, ActionButton("Clear", () => FilterAsync(""))),
            list, Across(previousPage, nextPage),
            Across(ActionButton("Add after", AddAfterAsync, true),
                ActionButton("Add here", () => EditAsync(new { op = "insert_here", position = Position() })), undo, redo)));
        var detail = Card(Column(editHeading, Across(begin, finish), original, translation, cueInfo,
            Across(ActionButton("Apply", () => RunEditorAsync(CommitAsync), true), ActionButton("Split", SplitAsync),
                ActionButton("Join next", () => EditAsync(new { op = "join" })),
                ActionButton("Delete", () => EditAsync(new { op = "delete" }))),
            Across(ActionButton("Play cue", () => PlayAsync(true)),
                ActionButton("Start here", () => { begin.Text = CueTime(Position()); return Task.CompletedTask; }),
                ActionButton("End here", () => { finish.Text = CueTime(Position()); return Task.CompletedTask; })),
            Across(ActionButton("−100 ms", () => NudgeAsync(-100)), ActionButton("+100 ms", () => NudgeAsync(100)),
                ActionButton("Next missing", MissingAsync)),
            Across(ActionButton("Translate", () => { GoTo(5); return Task.CompletedTask; }),
                ActionButton("Preview", () => { GoTo(4); return Task.CompletedTask; })),
            playback.Playhead, editState));
        var editor = new Grid { ColumnSpacing = 12, RowSpacing = 12 };
        editor.ColumnDefinitions.Add(new ColumnDefinition());
        editor.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        editor.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        editor.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(detail, 1);
        editor.Children.Add(cueList);
        editor.Children.Add(detail);
        editor.SizeChanged += (_, args) =>
        {
            bool wide = args.NewSize.Width >= 790;
            Grid.SetColumn(detail, wide ? 1 : 0);
            Grid.SetRow(detail, wide ? 0 : 1);
            detail.Width = wide ? 392 : double.NaN;
        };
        bool initialized = false;
        editorPage.Content = Column(cueSlot, editor);
        AddPage("Cues", "\uE7F0", editorPage, async () =>
        {
            playback.Place(cueSlot);
            if (!initialized) { await EditAsync(new { op = "state" }, false); initialized = true; }
        }, Across(create, open));
        string[] mediaTypes = [".wav", ".mp3", ".m4a", ".aac", ".flac", ".wma", ".mp4", ".mov", ".m4v", ".wmv",
            ".avi", ".mkv", ".webm", ".ogg", ".opus", ".3gp", ".mpg", ".mpeg", ".mts", ".m2ts"];
        async Task PickMediaAsync()
        {
            if (busy || await OpenFileAsync(mediaTypes) is not string path) return;
            GoTo(1);
            await ProcessAsync(new { op = "media", path }, true);
        }
        var loadMedia = ActionButton("Open media", PickMediaAsync, true);
        async Task ReviewInputAsync(string[] paths)
        {
            if (busy) throw new InvalidOperationException("Finish the active task before opening another input.");
            var kind = (await CallAsync(new { op = "review_input", paths })).GetString();
            if (kind == "document") await OpenDocumentAsync(paths[0]);
            else if (kind == "media")
            {
                GoTo(1);
                await ProcessAsync(new { op = "media", path = paths[0] }, true);
            }
        }
        ReceivePathsAsync = ReviewInputAsync;
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!busy && args.DataView.Contains(StandardDataFormats.StorageItems))
                args.AcceptedOperation = DataPackageOperation.Copy;
        };
        Root.Drop += async (_, args) =>
        {
            if (busy || !args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            await GuardAsync(async () =>
            {
                IReadOnlyList<IStorageItem> items;
                var deferral = args.GetDeferral();
                try { items = await args.DataView.GetStorageItemsAsync(); }
                finally { deferral.Complete(); }
                await ReviewInputAsync(items.Select(item => item.Path).ToArray());
            });
        };
        var engine = Options("Offline speech engine", "Windows speech", "Trusted local whisper.cpp");
        var cli = new TextBlock { Text = "No executable selected", TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        var model = new TextBlock { Text = "No model selected", TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        string? cliPath = null, modelPath = null;
        string[] spoken = ("auto en af sq am ar hy as az ba eu be bn bs br bg my yue ca zh hr cs da nl et fo fi fr gl ka de el gu ht ha haw " +
            "he hi hu is id it ja jw kn kk km ko lo la lv ln lt lb mk mg ms ml mt mi mr mn ne no nn oc ps fa pl pt pa ro ru sa sr sn sd si sk sl " +
            "so es su sw sv tl tg ta tt te th bo tr tk uk ur uz vi cy yi yo").Split(' ');
        var language = Options("Spoken language", spoken.Select(SpokenLanguage).ToArray());
        var translate = new CheckBox { Content = "Translate speech to English" };
        var fill = new CheckBox { Content = "Fill the translation track instead of replacing the document", IsEnabled = false };
        translate.Click += (_, _) =>
        {
            fill.IsEnabled = translate.IsChecked == true;
            if (!fill.IsEnabled) fill.IsChecked = false;
        };
        var risk = Caption("Optional: only use software you trust. A chosen CLI runs with your privileges and receives temporary WAV blocks. Nothing is bundled or downloaded. Open existing whisper.cpp JSON as subtitles instead to avoid running a program.");
        risk.TextWrapping = TextWrapping.Wrap;
        var whisper = Column(risk,
            ActionButton("Select whisper-cli.exe", async () =>
            {
                if (await OpenFileAsync(".exe") is string path) cli.Text = cliPath = path;
            }), cli,
            ActionButton("Select .bin model", async () =>
            {
                if (await OpenFileAsync(".bin") is string path) model.Text = modelPath = path;
            }), model, language, translate, fill,
            Caption("Match the recorded speech, or use automatic detection. Translation needs a multilingual non-turbo model."));
        whisper.Visibility = Visibility.Collapsed;
        var windows = Column(languages,
            Across(ActionButton("Refresh languages", async () =>
            {
                if (busy) return;
                string? previous = languages.SelectedItem as string;
                var items = (await CallAsync(new { op = "languages" })).Deserialize<string[]>() ?? [];
                languages.ItemsSource = items;
                languages.SelectedIndex = items.Length > 0 ? Math.Max(0, Array.IndexOf(items, previous)) : -1;
                if (items.Length == 0) Notify("No Microsoft desktop dictation language is installed.", InfoBarSeverity.Warning);
            })));
        engine.SelectionChanged += (_, _) =>
        {
            windows.Visibility = ShowIf(engine.SelectedIndex == 0);
            whisper.Visibility = ShowIf(engine.SelectedIndex == 1);
        };
        var speech = Card(Column(Heading("Generate captions from the first audio track"), engine, windows, whisper, lineWidth,
            Across(ActionButton("Generate", async () =>
            {
                if (busy) return;
                if (mediaPath == null || !double.IsFinite(lineWidth.Value)) throw new InvalidOperationException("Open reference media and enter a line width first.");
                if (engine.SelectedIndex == 1)
                {
                    if (cliPath == null || modelPath == null) throw new InvalidOperationException("Select a trusted whisper-cli.exe and its model.");
                    bool filling = translate.IsChecked == true && fill.IsChecked == true;
                    if (filling && count == 0) throw new InvalidOperationException("Open original subtitles to fill translations.");
                    var setup = new { executable = cliPath, model = modelPath, language = spoken[Math.Max(language.SelectedIndex, 0)], translate = translate.IsChecked == true };
                    var change = filling ? "Fill existing translations by estimated word timing; unmatched rows stay unchanged." : "Replace current cues and undo history only after success.";
                    var mode = setup.translate ? "Translate to English" : "Transcribe";
                    if (!await ConfirmAsync("Run the selected local program?", $"{mode} ({setup.language})\n\nAudio: {mediaPath}\nProgram: {cliPath}\nModel: {modelPath}\n\nThe program runs with your account's privileges and receives local audio. Use only trusted files.\n\n{change}", "Run once")) return;
                    await ProcessAsync(new { op = "generate", whisper = setup, width = (int)lineWidth.Value, fill = filling, approved = true, confirmed = true }, false, filling);
                    return;
                }
                if (languages.SelectedIndex < 0 || !double.IsFinite(lineWidth.Value)) throw new InvalidOperationException("Choose a language and line width.");
                if ((count > 0 || pending || dirty) && !await ConfirmAsync("Replace current cues?", "After successful recognition the generated track will replace this document and its undo history.", "Generate")) return;
                await ProcessAsync(new { op = "generate", language = languages.SelectedIndex, width = (int)lineWidth.Value, confirmed = true }, false);
            }, true), cancel), jobBar, activity));
        AddPage("Media & speech", "\uE714", new ScrollViewer
        {
            Content = Column(Card(Column(mediaName, preview, Across(
                ActionButton("Waveform & preview", () => { GoTo(4); return Task.CompletedTask; }), ActionButton("Unload", async () =>
            {
                await EditAsync(new { op = "unload" });
                await LoadPreviewAsync(null);
            })))), referenceSlot, speech)
        }, () => { playback.Place(referenceSlot); return Task.CompletedTask; }, loadMedia);
        object Timing(string op, bool preview) => new
        {
            op, preview, scope = Scope(), first = (int)first.Value, last = (int)last.Value,
            position = Position(), ms = (long)shift.Value, a = a.Text, b = b.Text, x = x.Text, y = y.Text
        };
        Task AdjustAsync(string op) => RunEditorAsync(async () =>
        {
            if (op == "shift" && !double.IsFinite(shift.Value)) throw new InvalidOperationException("Enter a shift in milliseconds.");
            await CommitAsync();
            var preview = await CallAsync(Timing(op, true));
            if (!await ConfirmAsync($"Adjust {preview.GetProperty("count")} cues?", $"New span: {preview.GetProperty("start")} – {preview.GetProperty("end")}. Use Undo on Cues to reverse.", "Apply")) return;
            Render(await CallAsync(Timing(op, false)));
            Notify("Timing updated.", InfoBarSeverity.Success);
        });
        Button Preset(string label, int from, int to) => ActionButton(label, () =>
        {
            a.Text = x.Text = CueTime(0);
            b.Text = CueTime(from);
            y.Text = CueTime(to);
            return Task.CompletedTask;
        });
        StackPanel Anchor(TextBox source, TextBox target) => Across(source,
            ActionButton("Cue start", () => { source.Text = begin.Text; return Task.CompletedTask; }),
            target, ActionButton("Playhead", () => { target.Text = CueTime(Position()); return Task.CompletedTask; }));
        var pairing = Options("Pair translation", "In cue order", "Align words by timestamp");
        var translationHelp = Caption("Open translated SRT, VTT or whisper.cpp JSON. Order needs the same number of cues. By time estimates word positions and keeps prior translations where nothing aligns.");
        translationHelp.TextWrapping = TextWrapping.Wrap;
        var sync = Column(syncSlot,
            Card(Column(Heading("Timing scope"), scope, range, Across(shift,
                ActionButton("First start → playhead", () => RunEditorAsync(async () =>
                {
                    await CommitAsync();
                    shift.Value = (await CallAsync(Timing("anchor", false))).GetInt64();
                })), ActionButton("Review offset", () => AdjustAsync("shift"), true)))),
            Card(Column(Heading("Two-point drift"), Caption("Use two known caption and media timestamps. Times between them are scaled linearly."),
                Anchor(a, x), Anchor(b, y),
                Across(Preset("24 → 25", 25000, 24000), Preset("25 → 24", 24000, 25000), Preset("23.976 → 25", 25025, 24000)),
                ActionButton("Review drift", () => AdjustAsync("drift")))));
        AddPage("Sync & drift", "\uE895", new ScrollViewer { Content = sync },
            () => { playback.Place(syncSlot); return Task.CompletedTask; },
            ActionButton("Reset form", () => { ResetTiming(); return Task.CompletedTask; }));

        var parallel = new Grid { ColumnSpacing = 16 };
        parallel.ColumnDefinitions.Add(new ColumnDefinition());
        parallel.ColumnDefinitions.Add(new ColumnDefinition());
        parallel.Children.Add(Column(Heading("Original"), new ScrollViewer { Content = sourceText, MaxHeight = 260 }));
        Grid.SetColumn(translatedText, 1);
        parallel.Children.Add(translatedText);
        translationPage.Content = Column(translationSlot,
            Card(Column(pairedStatus, parallel,
                Across(ActionButton("Previous", () => SelectAsync(selected - 1)),
                    ActionButton("Next", () => SelectAsync(selected + 1)), ActionButton("Next missing", MissingAsync),
                    ActionButton("Apply", () => RunEditorAsync(CommitAsync), true)),
                ActionButton("Preview both tracks", async () =>
                {
                    await RunEditorAsync(CommitAsync);
                    playback.Both();
                    Seek(start);
                    GoTo(4);
                }))),
            Card(Column(Heading("Import or generate translations"), translationHelp, pairing,
                Across(ActionButton("Import translated track", () => RunEditorAsync(async () =>
                {
                    if (count == 0) throw new InvalidOperationException("Open original subtitles first.");
                    if (await OpenFileAsync(".srt", ".vtt", ".json") is not string path) return;
                    bool align = pairing.SelectedIndex == 1;
                    if (!await ConfirmAsync("Fill translations?", align ? "Replace matched translation text using estimated timing. Undo restores the previous track." : "Replace translation text in cue order. Undo restores the previous track.", "Import")) return;
                    await CommitAsync();
                    var result = await CallAsync(new { op = "translations", path, align, confirmed = true });
                    Render(result.GetProperty("document"));
                    int distant = result.GetProperty("distant").GetInt32();
                    if (distant > 0) Notify($"{distant} words were more than two seconds from a cue. Review the alignment.", InfoBarSeverity.Warning);
                    else Notify("Translations filled. Use Undo on Cues to restore the previous track.", InfoBarSeverity.Success);
                })),
                ActionButton("Speech → English", () =>
                {
                    engine.SelectedIndex = 1;
                    translate.IsChecked = fill.IsEnabled = true;
                    fill.IsChecked = count > 0;
                    GoTo(1);
                    return Task.CompletedTask;
                })))));

        var errorsOnly = new CheckBox { Content = "Errors only" };
        Task ReviewAsync(int pageOffset = 0) => RunEditorAsync(async () =>
        {
            await CommitAsync();
            bool errorsFilter = errorsOnly.IsChecked == true;
            var result = await CallAsync(new { op = "review", track = Track(checkTrack), offset = pageOffset, errorsOnly = errorsFilter });
            reviewTotal = result.GetProperty("errors").GetInt32() + (errorsFilter ? 0 : result.GetProperty("warnings").GetInt32());
            reviewOffset = pageOffset;
            report.Text = count == 0 ? "No cues to check. Add or import subtitles first." :
                $"{result.GetProperty("errors")} errors · {result.GetProperty("warnings")} warnings" +
                (reviewTotal == 0 ? "" : $" · {reviewOffset + 1}–{Math.Min(reviewTotal, reviewOffset + 500)}");
            issues.Items.Clear();
            foreach (var issue in result.GetProperty("issues").EnumerateArray())
            {
                int index = issue.GetProperty("index").GetInt32();
                string kind = issue.GetProperty("error").GetBoolean() ? "Error" : "Warning";
                issues.Items.Add(new ListViewItem { Content = $"{kind} · Cue {index + 1} · {issue.GetProperty("message")}", Tag = index });
            }
        });
        errorsOnly.Click += async (_, _) => await GuardAsync(() => ReviewAsync());
        checkTrack.SelectionChanged += async (_, _) =>
        {
            if (!busy && count > 0 && checkTrack.SelectedIndex >= 0) await GuardAsync(() => ReviewAsync());
        };
        var review = Card(Column(Heading("Reading quality and timing"), Across(checkTrack, errorsOnly),
            Across(ActionButton("Run checks", () => ReviewAsync(), true),
                ActionButton("Sort by start", async () => { await EditAsync(new { op = "sort" }); await ReviewAsync(); }),
                ActionButton("Trim overlaps", async () => { await EditAsync(new { op = "trim" }); await ReviewAsync(); })),
            report, issues, Across(ActionButton("Previous 500", () => ReviewAsync(Math.Max(0, reviewOffset - 500))),
                ActionButton("Next 500", () => reviewOffset + 500 < reviewTotal ? ReviewAsync(reviewOffset + 500) : Task.CompletedTask))));
        var find = new TextBox { Header = "Exact text", MaxLength = 1024, Width = 215 };
        var replace = new TextBox { Header = "Replace with", MaxLength = 1024, Width = 215 };
        var findTrack = Options("Search track", "Original", "Translation", "Both");
        findTrack.SelectedIndex = 2;
        var search = Card(Column(Heading("Find and replace"), Across(find, replace), findTrack,
            Across(ActionButton("Find next", async () =>
            {
                await EditAsync(new { op = "find", query = find.Text, track = Track(findTrack) });
                GoTo(0);
                Seek(start);
            }), ActionButton("Replace all", () => RunEditorAsync(async () =>
            {
                if (find.Text.Length == 0) throw new InvalidOperationException("Enter exact text to find.");
                if (!await ConfirmAsync("Replace exact matches?", "Change every matching cue on the selected track. Undo in Cues restores the previous text.", "Replace")) return;
                await CommitAsync();
                var response = await CallAsync(new { op = "replace", query = find.Text, replacement = replace.Text, track = Track(findTrack), confirmed = true });
                Render(response.GetProperty("document"));
                Notify($"Replaced {response.GetProperty("matches")} matches.", InfoBarSeverity.Success);
            })))));
        var save = Card(Column(Heading("Save a new copy"),
            Caption("Projects keep incomplete edits, translation and WebVTT metadata. Exports never replace an existing file."),
            Across(format, exportTrack), fileName,
            ActionButton("Choose folder and save", () => RunEditorAsync(async () =>
            {
                await CommitAsync();
                if (await OpenFolderAsync() is not string folder) return;
                string extension = new[] { "rustysub", "srt", "vtt" }[format.SelectedIndex];
                var result = await CallAsync(new { op = "save", folder, name = fileName.Text, format = extension, track = Track(exportTrack) });
                Render(result.GetProperty("document"));
                saved.Text = $"Saved {result.GetProperty("path")}";
                Notify(dirty ? "Export saved. Save a project to keep all edits." : "Saved a new copy.", InfoBarSeverity.Success);
            }), true), saved));
        AddPage("Review & export", "\uE74E", new ScrollViewer { Content = Column(review, search, save) });
        AddPage("Preview", "\uE768", playback.Page, async () =>
        {
            playback.Place();
            await RunEditorAsync(async () =>
            {
                await CommitAsync();
                await playback.LoadTimelineAsync();
            });
        });
        AddPage("Translate", "\uE8C1", translationPage, async () =>
        {
            playback.Place(translationSlot);
            if (pending && !busy) await RunEditorAsync(CommitAsync);
        });
        static TextBlock Guide(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap };
        AddPage("Help & privacy", "\uE897", new ScrollViewer { Content = Column(
            Card(Column(Heading("Prepare a local subtitle track"),
                Guide("Open local media for the waveform, or work in silence. Add cues manually, open SRT, VTT or whisper.cpp JSON, or generate cues on Media & speech. Windows speech is offline dictation, not translation."),
                Guide("Select a cue, drag on the waveform and set Start here or End here. Split uses the original text caret and an interior playhead where possible. Sync & drift adjusts a range. Translate edits the second track alongside its source."),
                Guide("Run checks on Review & export. A project retains drafts and both tracks; a subtitle export is a new copy. Review every automatically generated timing and translation."))),
            Card(Column(Heading("Local processing"),
                Guide("No microphone, uploads, downloads or bundled model. Audio is decoded in memory. Windows codec support varies; try unprotected PCM WAV or H.264 MP4 with AAC audio."),
                Guide("Only run a trusted local whisper-cli.exe with a matching model. It receives working WAV blocks under the preview profile and runs with your account privileges. A crash may leave working files. You can import an existing timestamped transcript instead."))),
            Card(Column(Heading("Keyboard shortcuts"),
                Guide("Ctrl+N / O / M   ·   New, open subtitles, open media\nCtrl+S / F   ·   Save or export, search both tracks\nCtrl+Z / Y or Ctrl+Shift+Z   ·   Undo, redo\nCtrl+Space / Ctrl+Shift+Space   ·   Play or pause, play cue\nAlt+Up / Down   ·   Previous or next cue in Cues or Translate\nF2 / Alt+Left / Right   ·   Edit timing, move cue by 100 ms\nCtrl+I / Ctrl+Shift+Delete   ·   Add after, delete\nCtrl+Enter / Ctrl+J   ·   Split, join next\nEsc / Ctrl+B / F1   ·   Exit preview, toggle navigation, help"))))
        });
        void Shortcut(VirtualKey key, VirtualKeyModifiers modifiers, Func<Task> action, bool structural = false) =>
            AddAccelerator(key, modifiers, async () =>
            {
                if (!busy && (!structural || editorPage.Visibility == Visibility.Visible)) await GuardAsync(action);
            });
        const VirtualKeyModifiers ctrl = VirtualKeyModifiers.Control;
        const VirtualKeyModifiers alt = VirtualKeyModifiers.Menu;
        Shortcut(VirtualKey.N, ctrl, NewDocumentAsync);
        Shortcut(VirtualKey.Space, ctrl, () => PlayAsync(false));
        Shortcut(VirtualKey.Space, ctrl | VirtualKeyModifiers.Shift, () => PlayAsync(true));
        Task MoveAsync(int delta) => editorPage.Visibility == Visibility.Visible || translationPage.Visibility == Visibility.Visible
            ? SelectAsync(selected + delta) : Task.CompletedTask;
        Shortcut(VirtualKey.Up, alt, () => MoveAsync(-1));
        Shortcut(VirtualKey.Down, alt, () => MoveAsync(1));
        Shortcut(VirtualKey.Left, alt, () => NudgeAsync(-100), true);
        Shortcut(VirtualKey.Right, alt, () => NudgeAsync(100), true);
        Shortcut(VirtualKey.I, ctrl, AddAfterAsync, true);
        Shortcut(VirtualKey.Enter, ctrl, SplitAsync, true);
        Shortcut(VirtualKey.J, ctrl, () => EditAsync(new { op = "join" }), true);
        Shortcut(VirtualKey.Delete, ctrl | VirtualKeyModifiers.Shift, () => EditAsync(new { op = "delete" }), true);
        Shortcut(VirtualKey.Z, ctrl, () => EditAsync(new { op = "undo" }));
        Shortcut(VirtualKey.Y, ctrl, () => EditAsync(new { op = "redo" }));
        Shortcut(VirtualKey.Z, ctrl | VirtualKeyModifiers.Shift, () => EditAsync(new { op = "redo" }));
        AddAccelerator(VirtualKey.F2, VirtualKeyModifiers.None, () => { GoTo(0); begin.Focus(FocusState.Keyboard); begin.SelectAll(); });
        AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, () =>
        {
            if (playback.Page.Visibility == Visibility.Visible) { playback.Pause(); GoTo(0); }
        });
        AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () => await GuardAsync(PickDocumentAsync));
        AddAccelerator(VirtualKey.M, VirtualKeyModifiers.Control, async () => await GuardAsync(PickMediaAsync));
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () => { GoTo(0); filter.Focus(FocusState.Keyboard); filter.SelectAll(); });
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, () => { GoTo(3); fileName.Focus(FocusState.Keyboard); });
        AddAccelerator(VirtualKey.F1, VirtualKeyModifiers.None, () => GoTo(6));
    }
}
