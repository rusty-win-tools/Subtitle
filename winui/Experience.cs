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

    private static TextBlock Note(string text)
    {
        var note = Caption(text);
        note.TextWrapping = TextWrapping.Wrap;
        note.TextTrimming = TextTrimming.None;
        return note;
    }

    private static StackPanel Column(params UIElement[] children)
    {
        var panel = new StackPanel { Spacing = 10 };
        foreach (var item in children) panel.Children.Add(item);
        return panel;
    }

    private static TextBox StampBox(string label, string value = "00:00:00.000") =>
        new() { Header = label, Text = value, MaxLength = 13 };

    private static string CueTime(long ms) =>
        $"{ms / 3_600_000:00}:{ms / 60_000 % 60:00}:{ms / 1000 % 60:00}.{ms % 1000:000}";

    private static ComboBox Options(string label, params string[] values) =>
        new() { Header = label, ItemsSource = values, SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };

    private static Grid WorkArea(FrameworkElement main, FrameworkElement side, double weight = 1, double breakpoint = 780)
    {
        main.VerticalAlignment = side.VerticalAlignment = VerticalAlignment.Top;
        var area = RustyUi.Pair(main, side, breakpoint, weight);
        area.Padding = new Thickness(0, 0, 6, 2);
        return area;
    }

    private static Border TableHeading(Grid row)
    {
        var heading = RustyUi.Inset(row);
        heading.Padding = new Thickness(12, 5, 14, 5);
        return heading;
    }

    private static Grid CueRow(string number, string start, string length, string text, bool header = false)
    {
        var snippet = RustyUi.Cell(text, muted: header);
        snippet.TextWrapping = TextWrapping.Wrap;
        snippet.MaxLines = 2;
        return RustyUi.Cells((RustyUi.Cell(number, true, header), .8), (RustyUi.Cell(start, true, header), 1.65),
            (RustyUi.Cell(length, true, header), 1.1), (snippet, 2));
    }

    private static FrameworkElement CueRow(string summary)
    {
        // Snapshot rows are display strings. Keep unrecognized formats intact and select via the original indices.
        var parts = summary.Split("   ", 5, StringSplitOptions.None);
        if (parts.Length != 5 || parts[2] != "·") return Note(summary);
        var row = CueRow(parts[0], parts[1], parts[3], parts[4]);
        AutomationProperties.SetName(row, summary);
        return row;
    }

    private static Grid IssueRow(string kind, string number, string details, bool header = false)
    {
        var message = RustyUi.Cell(details, muted: header);
        message.TextWrapping = TextWrapping.Wrap;
        return RustyUi.Cells((RustyUi.Cell(kind, muted: header), 1), (RustyUi.Cell(number, true, header), .7), (message, 3));
    }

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
        var unsaved = RustyUi.Badge("Unsaved");
        unsaved.Visibility = Visibility.Collapsed;
        var summary = Note("");
        var list = new ListView
        {
            MaxHeight = 272, SelectionMode = ListViewSelectionMode.Single, ItemContainerStyle = StyleFor("ResultItem"),
            Header = TableHeading(CueRow("Cue", "Start", "Length", "Original", true))
        };
        list.ContainerContentChanging += (_, args) =>
        {
            if (args.InRecycleQueue || args.Item is not string row) return;
            args.ItemContainer.Content = CueRow(row);
            args.Handled = true;
        };
        AutomationProperties.SetName(list, "Subtitle cues");
        var filter = new TextBox { PlaceholderText = "Search both tracks   ·   Ctrl+F", MaxLength = 1024 };
        AutomationProperties.SetName(filter, "Filter original and translated cue text");
        var nextPage = new Button { Content = "Next 250" };
        var previousPage = new Button { Content = "Previous 250" };
        var insert = new Button { Content = "Add first cue", Style = StyleFor("AccentButtonStyle") };
        ToolTipService.SetToolTip(insert, "Insert a cue after the selection (Ctrl+I)");
        var pageButtons = RustyUi.Toolbar(previousPage, nextPage);
        var noCue = RustyUi.Empty("\uE7F0", "Start a subtitle track",
            "Add a first cue, open an SRT, VTT or project, or generate captions from audio on Media & speech.");
        var editing = new Grid();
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
        preview.SizeChanged += (_, args) =>
        {
            if (args.NewSize.Width > 0) preview.Height = Math.Clamp(args.NewSize.Width * 9 / 16, 158, 384);
        };
        AutomationProperties.SetName(preview, "Reference media");
        var playback = new SubtitlePlayback(this);
        var mediaName = Heading("No media loaded");
        mediaName.TextTrimming = TextTrimming.CharacterEllipsis;
        var noMedia = RustyUi.Empty("\uE714", "No reference media",
            "Open local audio or video (Ctrl+M) for playback, the waveform and offline speech recognition.");
        var reference = new Grid();
        var languages = new ComboBox { Header = "Offline Windows dictation language", HorizontalAlignment = HorizontalAlignment.Stretch, PlaceholderText = "Refresh languages to choose" };
        var lineWidth = new NumberBox { Header = "Characters per line", Minimum = 20, Maximum = 60, Value = 42, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var activity = Note("Only the selected file’s audio is analyzed. No microphone or upload.");
        var jobBar = new ProgressBar { Maximum = 100, Visibility = Visibility.Collapsed };
        AutomationProperties.SetName(jobBar, "Media processing");
        var scope = Options("Change", "All cues", "Selected cue", "From selection onward", "Range of cue numbers");
        NumberBox Number(string label) => new()
        {
            Header = label, Minimum = 1, Maximum = 50_000, Value = 1,
            SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact
        };
        var first = Number("First");
        var last = Number("Last");
        var range = RustyUi.Pair(first, last, 280);
        range.Visibility = Visibility.Collapsed;
        scope.SelectionChanged += (_, _) => range.Visibility = ShowIf(scope.SelectedIndex == 3);
        var shift = new NumberBox { Header = "Offset in ms (+ later)", Value = 0, SmallChange = 100, Minimum = -3599999999d, Maximum = 3599999999d, SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Compact };
        var a = StampBox("Original A");
        var x = StampBox("Correct A");
        var b = StampBox("Original B", "00:01:00.000");
        var y = StampBox("Correct B", "00:01:00.000");
        var checkTrack = Options("Review track", "Original", "Translation", "Both");
        var issues = new ListView
        {
            MaxHeight = 390, IsItemClickEnabled = true, Visibility = Visibility.Collapsed,
            Header = TableHeading(IssueRow("Level", "Cue", "Issue", true))
        };
        var reviewPages = RustyUi.Toolbar();
        reviewPages.Visibility = Visibility.Collapsed;
        AutomationProperties.SetName(issues, "Select an issue to edit the cue");
        var report = Note("Run checks to find timing, reading speed or text problems.");
        var format = Options("Save as", "Project · .rustysub", "SubRip · .srt", "WebVTT · .vtt");
        var exportTrack = Options("Export track", "Original", "Translation", "Both");
        exportTrack.IsEnabled = false;
        format.SelectionChanged += (_, _) => exportTrack.IsEnabled = format.SelectedIndex > 0;
        var fileName = new TextBox { Header = "New filename, without extension", Text = "Subtitles", MaxLength = 200 };
        var saved = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true, Visibility = Visibility.Collapsed };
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
            unsaved.Visibility = ShowIf(pending || dirty);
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
                pageButtons.Visibility = ShowIf(matched > 250);
                first.Maximum = last.Maximum = Math.Max(1, count);
                if (scope.SelectedIndex != 3) last.Value = Math.Max(1, count);
                if (replaced)
                {
                    ResetTiming();
                    saved.Text = "";
                    saved.Visibility = Visibility.Collapsed;
                    string? stem = System.IO.Path.GetFileNameWithoutExtension(state.GetProperty("name").GetString());
                    fileName.Text = string.IsNullOrWhiteSpace(stem) || stem == "Untitled" ? "Subtitles" : $"{stem} - edited";
                }
                dirty = state.GetProperty("dirty").GetBoolean();
                document.Text = state.GetProperty("name").ToString();
                ToolTipService.SetToolTip(document, document.Text);
                unsaved.Visibility = ShowIf(dirty);
                noCue.Visibility = ShowIf(count == 0);
                editing.Visibility = ShowIf(count > 0);
                list.Visibility = ShowIf(matched > 0);
                insert.Content = count == 0 ? "Add first cue" : "Add after";
                summary.Text = count == 0 ? "Drop a subtitle file here or start at the playhead." :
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
                reference.Visibility = ShowIf(mediaPath != null);
                noMedia.Visibility = ShowIf(mediaPath == null);
                playback.Reset(serial, revision, documentEnd, mediaPath == null ? 0 : media.GetProperty("duration").GetInt64(),
                    count == 0 ? null : new SubtitleLine(selected, start, end, original.Text, translation.Text));
                committed = fields.Select(field => field.Text).ToArray();
                pending = false;
                editState.Text = "Changes apply before moving to another cue.";
                if (changed || previousMedia != mediaPath)
                {
                    reviewOffset = reviewTotal = 0;
                    issues.Items.Clear();
                    issues.Visibility = reviewPages.Visibility = Visibility.Collapsed;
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
            cancel.StartBringIntoView();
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
        insert.Click += async (_, _) => await GuardAsync(AddAfterAsync);
        var cueList = Card(Column(Row(unsaved, document, RustyUi.Toolbar(undo, redo)), summary,
            Row(ActionButton("Filter", () => FilterAsync(filter.Text)), filter, ActionButton("Clear", () => FilterAsync(""))),
            list, pageButtons, RustyUi.Toolbar(insert,
                ActionButton("Add here", () => EditAsync(new { op = "insert_here", position = Position() })),
                ActionButton("Translate", () => { GoTo(5); return Task.CompletedTask; }),
                ActionButton("Preview", () => { GoTo(4); return Task.CompletedTask; }))));
        var detail = Card(Column(Row(editHeading, new Grid(), ActionButton("Apply", () => RunEditorAsync(CommitAsync), true)),
            RustyUi.Pair(begin, finish, 302),
            RustyUi.Toolbar(ActionButton("Start here", () => { begin.Text = CueTime(Position()); return Task.CompletedTask; }),
                ActionButton("End here", () => { finish.Text = CueTime(Position()); return Task.CompletedTask; }),
                ActionButton("−100 ms", () => NudgeAsync(-100)), ActionButton("+100 ms", () => NudgeAsync(100))),
            playback.Playhead, original, translation, cueInfo,
            RustyUi.Toolbar(ActionButton("Split", SplitAsync),
                ActionButton("Join next", () => EditAsync(new { op = "join" })),
                ActionButton("Delete", () => EditAsync(new { op = "delete" }))),
            RustyUi.Toolbar(ActionButton("Play cue", () => PlayAsync(true)), ActionButton("Next missing", MissingAsync)),
            editState));
        editing.Children.Add(detail);
        bool initialized = false;
        editorPage.Content = WorkArea(Column(cueList, cueSlot), new Grid { Children = { editing, noCue } }, 1.14, 782);
        editorPage.SizeChanged += (_, args) => list.MaxHeight = Math.Clamp(args.NewSize.Height - 418, 184, 780);
        AddPage("Cues", "\uE7F0", editorPage, async () =>
        {
            playback.Place(cueSlot);
            if (!initialized) { await EditAsync(new { op = "state" }, false); initialized = true; }
        }, RustyUi.Toolbar(create, open));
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
        var fill = new CheckBox
        {
            Content = new TextBlock { Text = "Fill the translation track instead of replacing the document", TextWrapping = TextWrapping.Wrap },
            IsEnabled = false
        };
        translate.Click += (_, _) =>
        {
            fill.IsEnabled = translate.IsChecked == true;
            if (!fill.IsEnabled) fill.IsChecked = false;
        };
        var risk = Note("Use only trusted software. The selected CLI runs with your privileges and receives temporary WAV blocks. Nothing is bundled or downloaded. Open existing whisper.cpp JSON as subtitles to avoid running a program.");
        var whisper = Column(RustyUi.Inset(risk),
            ActionButton("Select whisper-cli.exe", async () =>
            {
                if (await OpenFileAsync(".exe") is string path) cli.Text = cliPath = path;
            }), cli,
            ActionButton("Select .bin model", async () =>
            {
                if (await OpenFileAsync(".bin") is string path) model.Text = modelPath = path;
            }), model, language, translate, fill,
            Note("Match the recorded speech, or use automatic detection. Translation needs a multilingual non-turbo model."));
        whisper.Visibility = Visibility.Collapsed;
        var windows = Column(languages,
            ActionButton("Refresh languages", async () =>
            {
                if (busy) return;
                string? previous = languages.SelectedItem as string;
                var items = (await CallAsync(new { op = "languages" })).Deserialize<string[]>() ?? [];
                languages.ItemsSource = items;
                languages.SelectedIndex = items.Length > 0 ? Math.Max(0, Array.IndexOf(items, previous)) : -1;
                if (items.Length == 0) Notify("No Microsoft desktop dictation language is installed.", InfoBarSeverity.Warning);
            }));
        engine.SelectionChanged += (_, _) =>
        {
            windows.Visibility = ShowIf(engine.SelectedIndex == 0);
            whisper.Visibility = ShowIf(engine.SelectedIndex == 1);
        };
        var speech = Card(Column(Heading("Generate captions"), activity, jobBar, cancel,
            RustyUi.Pair(engine, lineWidth, 450, 1.4), windows, whisper,
            ActionButton("Generate", async () =>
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
            }, true)));
        reference.Children.Add(Card(Column(mediaName, preview, RustyUi.Toolbar(
            ActionButton("Waveform & preview", () => { GoTo(4); return Task.CompletedTask; }),
            ActionButton("Unload", async () =>
            {
                await EditAsync(new { op = "unload" });
                await LoadPreviewAsync(null);
            })))));
        AddPage("Media & speech", "\uE714", new ScrollViewer
        {
            Content = WorkArea(Column(noMedia, reference, referenceSlot), speech, 1.23, 792)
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
        Grid Anchor(TextBox source, TextBox target)
        {
            var fromCue = ActionButton("Cue start", () => { source.Text = begin.Text; return Task.CompletedTask; });
            var fromHead = ActionButton("Playhead", () => { target.Text = CueTime(Position()); return Task.CompletedTask; });
            AutomationProperties.SetName(fromCue, $"Use cue start for {source.Header}");
            AutomationProperties.SetName(fromHead, $"Use playhead for {target.Header}");
            return RustyUi.Pair(Column(source, fromCue), Column(target, fromHead), 308);
        }
        var pairing = Options("Pair translation", "In cue order", "Align words by timestamp");
        var translationHelp = Caption("Open translated SRT, VTT or whisper.cpp JSON. Order needs the same number of cues. By time estimates word positions and keeps prior translations where nothing aligns.");
        translationHelp.TextWrapping = TextWrapping.Wrap;
        var offsetPanel = Card(Column(Heading("Timing scope"), scope, range,
            Note("The selected range applies to both offset and drift."), Heading("Constant offset"), shift,
            RustyUi.Toolbar(ActionButton("First start → playhead", () => RunEditorAsync(async () =>
            {
                await CommitAsync();
                shift.Value = (await CallAsync(Timing("anchor", false))).GetInt64();
            })), ActionButton("Review offset", () => AdjustAsync("shift"), true))));
        var driftPanel = Card(Column(Heading("Two-point drift"),
            Note("Match two caption times to the media. Times between them are scaled linearly."),
            Anchor(a, x), Anchor(b, y),
            RustyUi.Toolbar(Preset("24 → 25", 25000, 24000), Preset("25 → 24", 24000, 25000), Preset("23.976 → 25", 25025, 24000)),
            ActionButton("Review drift", () => AdjustAsync("drift"))));
        var sync = Column(syncSlot, WorkArea(offsetPanel, driftPanel, .85, 740));
        AddPage("Sync & drift", "\uE895", new ScrollViewer { Content = sync },
            () => { playback.Place(syncSlot); return Task.CompletedTask; },
            ActionButton("Reset form", () => { ResetTiming(); return Task.CompletedTask; }));

        var parallel = RustyUi.Pair(Column(Heading("Original"),
            RustyUi.Inset(new ScrollViewer { Content = sourceText, MinHeight = 108, MaxHeight = 260 })), translatedText, 590);
        translationPage.Content = Column(
            Card(Column(pairedStatus, parallel,
                RustyUi.Toolbar(ActionButton("Previous", () => SelectAsync(selected - 1)),
                    ActionButton("Next", () => SelectAsync(selected + 1)), ActionButton("Next missing", MissingAsync),
                    ActionButton("Apply", () => RunEditorAsync(CommitAsync), true),
                    ActionButton("Preview both tracks", async () =>
                    {
                        await RunEditorAsync(CommitAsync);
                        playback.Both();
                        Seek(start);
                        GoTo(4);
                    })))), translationSlot,
            Card(Column(Heading("Import or generate translations"), RustyUi.Pair(translationHelp, pairing, 674, 1.35),
                RustyUi.Toolbar(ActionButton("Import translated track", () => RunEditorAsync(async () =>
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
            issues.Visibility = ShowIf(result.GetProperty("issues").GetArrayLength() > 0);
            reviewPages.Visibility = ShowIf(reviewTotal > 500);
            foreach (var issue in result.GetProperty("issues").EnumerateArray())
            {
                int index = issue.GetProperty("index").GetInt32();
                string kind = issue.GetProperty("error").GetBoolean() ? "Error" : "Warning";
                string message = issue.GetProperty("message").ToString();
                var row = new ListViewItem
                {
                    Style = StyleFor("ResultItem"), Tag = index,
                    Content = IssueRow(kind, $"{index + 1}", message)
                };
                AutomationProperties.SetName(row, $"{kind}, cue {index + 1}, {message}");
                issues.Items.Add(row);
            }
        });
        errorsOnly.Click += async (_, _) => await GuardAsync(() => ReviewAsync());
        checkTrack.SelectionChanged += async (_, _) =>
        {
            if (!busy && count > 0 && checkTrack.SelectedIndex >= 0) await GuardAsync(() => ReviewAsync());
        };
        reviewPages.Children.Add(ActionButton("Previous 500", () => ReviewAsync(Math.Max(0, reviewOffset - 500))));
        reviewPages.Children.Add(ActionButton("Next 500", () => reviewOffset + 500 < reviewTotal ? ReviewAsync(reviewOffset + 500) : Task.CompletedTask));
        var review = Card(Column(Heading("Reading quality and timing"), RustyUi.Pair(checkTrack, errorsOnly, 328, 1.4),
            RustyUi.Toolbar(ActionButton("Run checks", () => ReviewAsync(), true),
                ActionButton("Sort by start", async () => { await EditAsync(new { op = "sort" }); await ReviewAsync(); }),
                ActionButton("Trim overlaps", async () => { await EditAsync(new { op = "trim" }); await ReviewAsync(); })),
            report, issues, reviewPages));
        var find = new TextBox { Header = "Exact text", MaxLength = 1024 };
        var replace = new TextBox { Header = "Replace with", MaxLength = 1024 };
        var findTrack = Options("Search track", "Original", "Translation", "Both");
        findTrack.SelectedIndex = 2;
        var search = Card(Column(Heading("Find and replace"), RustyUi.Pair(find, replace, 328), findTrack,
            RustyUi.Toolbar(ActionButton("Find next", async () =>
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
            Note("Projects keep drafts, translations and WebVTT metadata. Exports never replace an existing file."),
            RustyUi.Pair(format, exportTrack, 358, 1.2), fileName,
            ActionButton("Choose folder and save", () => RunEditorAsync(async () =>
            {
                await CommitAsync();
                if (await OpenFolderAsync() is not string folder) return;
                string extension = new[] { "rustysub", "srt", "vtt" }[format.SelectedIndex];
                var result = await CallAsync(new { op = "save", folder, name = fileName.Text, format = extension, track = Track(exportTrack) });
                Render(result.GetProperty("document"));
                saved.Text = $"Saved {result.GetProperty("path")}";
                saved.Visibility = Visibility.Visible;
                Notify(dirty ? "Export saved. Save a project to keep all edits." : "Saved a new copy.", InfoBarSeverity.Success);
            }), true), saved));
        var reviewPage = new ScrollViewer { Content = WorkArea(review, Column(save, search), 1.15, 780) };
        reviewPage.SizeChanged += (_, args) => issues.MaxHeight = Math.Clamp(args.NewSize.Height - 272, 190, 880);
        AddPage("Review & export", "\uE74E", reviewPage);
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
        static Grid KeyGuide(string keys, string action) => RustyUi.Cells((Note(keys), 1), (Guide(action), 1.25));
        var preparation = Card(Column(Heading("Prepare a local subtitle track"),
            Guide("Open local media for the waveform, or work in silence. Add cues manually, open SRT, VTT or whisper.cpp JSON, or generate cues on Media & speech. Windows speech is offline dictation, not translation."),
            Guide("Select a cue, drag on the waveform and set Start here or End here. Split uses the original text caret and an interior playhead where possible. Sync & drift adjusts a range. Translate edits the second track alongside its source."),
            Guide("Run checks on Review & export. A project retains drafts and both tracks; a subtitle export is a new copy. Review every automatically generated timing and translation.")));
        var privacy = Card(Column(Heading("Local processing"),
            Guide("No microphone, uploads, downloads or bundled model. Audio is decoded in memory. Windows codec support varies; try unprotected PCM WAV or H.264 MP4 with AAC audio."),
            Guide("Only run a trusted local whisper-cli.exe with a matching model. It receives working WAV blocks under the local app profile and runs with your account privileges. A crash may leave working files. You can import an existing timestamped transcript instead.")));
        var shortcuts = Card(Column(Heading("Keyboard shortcuts"),
            KeyGuide("Ctrl+N / O / M", "New, open subtitles, open media"),
            KeyGuide("Ctrl+S / F", "Save or export, search both tracks"),
            KeyGuide("Ctrl+Z / Y or Ctrl+Shift+Z", "Undo, redo"),
            KeyGuide("Ctrl+Space / Ctrl+Shift+Space", "Play or pause, play cue"),
            KeyGuide("Alt+Up / Down", "Previous or next cue in Cues or Translate"),
            KeyGuide("F2 / Alt+Left / Right", "Edit timing, move cue by 100 ms"),
            KeyGuide("Ctrl+I / Ctrl+Shift+Delete", "Add after, delete"),
            KeyGuide("Ctrl+Enter / Ctrl+J", "Split, join next"),
            KeyGuide("Esc / Ctrl+B / F1", "Exit preview, toggle navigation, help")));
        AddPage("Help & privacy", "\uE897", new ScrollViewer { Content = WorkArea(Column(preparation, privacy), shortcuts) });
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
