using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using System.Diagnostics;
using System.Text.Json;
using Windows.Media.Playback;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record SubtitleLine(int Index, long Start, long End, string Text, string Translation);

    private sealed class SubtitlePlayback
    {
        private readonly MainWindow owner;
        private readonly Stopwatch silentClock = new();
        private readonly Slider scrub = new() { Minimum = 0, Maximum = 10_000, StepFrequency = 1 };
        private readonly ComboBox zoom = Options("Timeline span", "Full length", "15 seconds", "1 minute", "5 minutes");
        private readonly ComboBox track = Options("Display", "Original", "Translation", "Both");
        private readonly CheckBox silent = new() { Content = "Silent rehearsal" };
        private readonly TextBlock timestamp = RustyUi.Cell("00:00:00.000", numeric: true, muted: true);
        private readonly Grid transport = new();
        private readonly Grid expanded = new();
        private readonly Button active, play, playCue;
        private readonly Border waveArea;
        private readonly TextBlock compact = new() { TextTrimming = TextTrimming.CharacterEllipsis };
        private readonly Expander display;
        private readonly Border highlight = new()
        {
            HorizontalAlignment = HorizontalAlignment.Left, IsHitTestVisible = false, Opacity = .24
        };
        private readonly TextBlock caption = new()
        {
            TextWrapping = TextWrapping.Wrap, HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center, FontSize = 26, TextAlignment = TextAlignment.Center,
            Foreground = new SolidColorBrush(Microsoft.UI.Colors.White), IsTextSelectionEnabled = true
        };
        private readonly Polyline wave = new()
        {
            Stroke = (Brush)Application.Current.Resources["PreviewAccent"], StrokeThickness = 1.5,
            Stretch = Stretch.Fill, Height = 68, IsHitTestVisible = false
        };
        private readonly Border marker = new()
        {
            HorizontalAlignment = HorizontalAlignment.Left, Width = 2, IsHitTestVisible = false
        };
        private readonly Grid waveform = new() { Height = 68, Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
        private int[] peaks = [];
        private SubtitleLine[] cues = [];
        private long[] latestEnd = [];
        private long left, right, cursor, limit = 10_000, step = 40;
        private (long Serial, long Revision) key = (-1, -1);
        private SubtitleLine? selected;
        private int current = -1;
        private long? stopAt;
        private bool internalChange, dragging;
        private MediaPlayer? Player => owner.cuePlayer;
        private bool Native => Player?.Source != null && silent.IsChecked != true;
        public TextBlock Playhead { get; } = Caption("Playhead · 00:00:00.000");
        public FrameworkElement Page { get; }
        public long Position => Math.Clamp(Native ? (long)(Player?.PlaybackSession.Position.TotalMilliseconds ?? cursor)
            : cursor + silentClock.ElapsedMilliseconds, 0, limit);

        public Func<bool, Task>? PlayRequested { get; set; }
        public Func<int, Task>? SelectRequested { get; set; }

        public SubtitlePlayback(MainWindow owner)
        {
            this.owner = owner;
            AutomationProperties.SetName(scrub, "Caption playhead in milliseconds");
            var time = StampBox("Jump to");
            timestamp.TextWrapping = TextWrapping.Wrap;
            marker.SetBinding(Border.BackgroundProperty, new Microsoft.UI.Xaml.Data.Binding
            {
                Source = timestamp, Path = new PropertyPath(nameof(TextBlock.Foreground))
            });
            highlight.Background = wave.Stroke;
            waveform.Children.Add(highlight);
            waveform.Children.Add(wave);
            waveform.Children.Add(marker);
            waveArea = RustyUi.Inset(waveform);
            waveArea.Padding = new Thickness(0);
            waveArea.Visibility = Visibility.Collapsed;
            AutomationProperties.SetName(waveArea, "Timeline. The shaded range is the selected cue.");
            waveform.SizeChanged += (_, _) => MarkSelection();
            void Move(double x) => Seek(left + (long)(Math.Clamp(x / Math.Max(1, waveform.ActualWidth), 0, 1) * (right - left)));
            waveform.PointerPressed += (_, args) =>
            {
                dragging = waveform.CapturePointer(args.Pointer);
                Move(args.GetCurrentPoint(waveform).Position.X);
            };
            waveform.PointerMoved += (_, args) =>
            {
                if (dragging) Move(args.GetCurrentPoint(waveform).Position.X);
            };
            waveform.PointerReleased += (_, args) =>
            {
                dragging = false;
                waveform.ReleasePointerCapture(args.Pointer);
            };
            waveform.PointerCaptureLost += (_, _) => dragging = false;
            scrub.ValueChanged += (_, args) => { if (!internalChange) Seek((long)args.NewValue); };
            zoom.SelectionChanged += (_, _) => DrawWave();
            track.SelectionChanged += (_, _) => Tick();
            silent.Click += (_, _) =>
            {
                long at = silent.IsChecked == true ? (long)(Player?.PlaybackSession.Position.TotalMilliseconds ?? cursor + silentClock.ElapsedMilliseconds)
                    : cursor + silentClock.ElapsedMilliseconds;
                Pause();
                if (Player != null) Player.IsMuted = silent.IsChecked == true;
                Seek(at);
            };
            var picture = new Border
            {
                Background = new SolidColorBrush(Microsoft.UI.Colors.Black),
                Child = new ScrollViewer { Content = caption, MaxHeight = 320 },
                CornerRadius = new CornerRadius(8), Padding = new Thickness(18), MinHeight = 172
            };
            active = owner.ActionButton("No active cue", () => current < 0 ? Task.CompletedTask :
                SelectRequested?.Invoke(current) ?? Task.CompletedTask);
            AutomationProperties.SetName(active, "Edit the cue at the playhead");
            var seek = owner.ActionButton("Seek", async () =>
            {
                var target = await owner.CallAsync(new { op = "position", time = time.Text });
                Seek(target.GetInt64());
            });
            var copyPosition = owner.ActionButton("Use playhead", () => { time.Text = CueTime(Position); return Task.CompletedTask; });
            var seekButtons = RustyUi.Toolbar(seek, copyPosition);
            seekButtons.VerticalAlignment = VerticalAlignment.Bottom;
            display = new Expander
            {
                Header = "Display, zoom and precise seek", HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = Column(RustyUi.Pair(track, zoom, 314),
                    RustyUi.Pair(time, seekButtons, 360, .8),
                    Note("Click or drag the waveform to seek. The shaded interval marks the selected cue. Without media the rehearsal is silent."))
            };
            play = owner.ActionButton("Play", () => PlayRequested?.Invoke(false) ?? Task.CompletedTask, true);
            play.MinWidth = 68;
            playCue = owner.ActionButton("Play cue", () => PlayRequested?.Invoke(true) ?? Task.CompletedTask);
            ToolTipService.SetToolTip(play, "Play or pause (Ctrl+Space)");
            ToolTipService.SetToolTip(playCue, "Play selection (Ctrl+Shift+Space)");
            var panel = Column(RustyUi.Toolbar(play, playCue, silent, active), timestamp, waveArea, scrub, compact, display);
            panel.Spacing = 5;
            transport.Children.Add(Card(panel));
            Page = new ScrollViewer
            {
                Content = Column(picture, expanded)
            };
            owner.cueTimer.Tick += (_, _) => Tick();
        }

        public void Place(Grid? slot = null)
        {
            var target = slot ?? expanded;
            if (transport.Parent == target) return;
            if (transport.Parent is Grid previous) previous.Children.Remove(transport);
            compact.Visibility = ShowIf(slot != null);
            display.IsExpanded = slot == null;
            target.Children.Add(transport);
        }

        public void Both() => track.SelectedIndex = 2;

        public void ReferenceReady()
        {
            if (Player == null) return;
            Player.IsMuted = silent.IsChecked == true;
            if (cursor > 0 && !silentClock.IsRunning) Seek(cursor);
        }

        public void UseSilent()
        {
            Pause();
            silent.IsChecked = true;
            if (Player != null) Player.IsMuted = true;
        }

        public void Reset(long serial, long revision, long end, long duration, SubtitleLine? choice)
        {
            Pause();
            limit = Math.Max(end, duration);
            if (limit == 0) limit = 10_000;
            cursor = Math.Min(cursor, limit);
            selected = choice;
            playCue.IsEnabled = choice != null;
            waveArea.Visibility = ShowIf(choice != null || duration > 0);
            if (duration == 0) peaks = [];
            if (key != (serial, revision))
            {
                cues = [];
                latestEnd = [];
                if (serial != key.Serial) track.SelectedIndex = 0;
                key = (serial, revision);
            }
            internalChange = true;
            scrub.Maximum = limit;
            internalChange = false;
            DrawWave();
            Tick();
            owner.cueTimer.Start();
        }

        public async Task LoadWaveAsync()
        {
            var result = await owner.CallAsync(new { op = "waveform" });
            peaks = result.GetProperty("samples").Deserialize<int[]>() ?? [];
            step = result.GetProperty("step").GetInt64();
            DrawWave();
        }

        public async Task LoadTimelineAsync()
        {
            if (cues.Length > 0) return;
            var requested = key;
            var timeline = await owner.CallAsync(new { op = "timeline" });
            if (requested != key || owner.editorClosed) return;
            cues = timeline.Deserialize<SubtitleLine[]>() ?? [];
            long end = 0;
            latestEnd = cues.Select(cue => end = Math.Max(end, cue.End)).ToArray();
            DrawWave();
            Tick();
        }

        public void Pause()
        {
            cursor = Position;
            silentClock.Reset();
            Player?.Pause();
            stopAt = null;
        }

        public void Seek(long ms)
        {
            stopAt = null;
            cursor = Math.Clamp(ms, 0, limit);
            if (silentClock.IsRunning) silentClock.Restart();
            if (Player?.PlaybackSession.CanSeek == true)
                Player.PlaybackSession.Position = TimeSpan.FromMilliseconds(Math.Min(cursor, Player.PlaybackSession.NaturalDuration.TotalMilliseconds));
            if (!dragging && (cursor < left || cursor > right)) DrawWave();
            Tick();
        }

        public void Play(long? from = null, long? to = null)
        {
            if (!from.HasValue && (silentClock.IsRunning || Player?.PlaybackSession.PlaybackState == MediaPlaybackState.Playing))
            {
                Pause();
                return;
            }
            if (from.HasValue && to <= from) throw new InvalidOperationException("Select a cue with a valid interval.");
            var until = to ?? limit;
            if (Native)
            {
                var session = Player?.PlaybackSession;
                if (session?.CanSeek != true) throw new InvalidOperationException("Media is not ready. Choose Silent rehearsal to continue.");
                until = Math.Min(until, (long)session.NaturalDuration.TotalMilliseconds);
                if (until <= from) throw new InvalidOperationException("Cue is beyond this media. Choose Silent rehearsal.");
            }
            Pause();
            Seek(from ?? (cursor >= until ? 0 : cursor));
            stopAt = until;
            if (Native) Player?.Play();
            else silentClock.Restart();
        }

        private void DrawWave()
        {
            long span = Math.Min(limit, zoom.SelectedIndex switch { 1 => 15_000, 2 => 60_000, 3 => 300_000, _ => limit });
            left = Math.Clamp(Position - span / 2, 0, limit - span);
            right = left + span;
            var points = new PointCollection();
            const int columns = 600;
            int cue = 0;
            for (int i = 0; i < columns; i++)
            {
                long t = left + i * span / columns;
                long end = left + (i + 1) * span / columns;
                double h = 0;
                if (peaks.Length != 0)
                {
                    long stop = Math.Min(peaks.Length, (end + step - 1) / step);
                    for (long j = t / step; j < stop; j++) h = Math.Max(h, peaks[j]);
                    h = Math.Sqrt(h / 255) * 32;
                }
                else
                {
                    while (cue < cues.Length && cues[cue].End <= t) cue++;
                    if (cue < cues.Length && cues[cue].Start < end) h = 14;
                }
                points.Add(new Windows.Foundation.Point(i, 34 - h));
                points.Add(new Windows.Foundation.Point(i, 34 + h));
            }
            wave.Points = points;
            MarkSelection();
        }

        private void MarkSelection()
        {
            double width = waveform.ActualWidth;
            long start = Math.Max(left, selected?.Start ?? 0), end = Math.Min(right, selected?.End ?? 0);
            if (end <= start || width <= 0)
            {
                highlight.Visibility = Visibility.Collapsed;
                return;
            }
            highlight.Margin = new Thickness(width * (start - left) / (right - left), 0, 0, 0);
            highlight.Width = Math.Max(1, width * (end - start) / (right - left));
            highlight.Visibility = Visibility.Visible;
        }

        private void Tick()
        {
            long now = Position;
            if (stopAt is long until && now >= until)
            {
                Pause();
                now = cursor = until;
            }
            string action = silentClock.IsRunning || Player?.PlaybackSession.PlaybackState == MediaPlaybackState.Playing ? "Pause" : "Play";
            if (!Equals(play.Content, action)) play.Content = action;
            if (!dragging && (now < left || now > right)) DrawWave();
            if (right > left)
                marker.Margin = new Thickness(Math.Clamp((now - left) / (double)(right - left), 0, 1) * waveform.ActualWidth, 0, 0, 0);
            internalChange = true;
            scrub.Value = now;
            internalChange = false;
            Playhead.Text = $"Playhead · {CueTime(now)}";
            timestamp.Text = $"{CueTime(now)} / {CueTime(limit)}" +
                (left == 0 && right == limit ? "" : $"   ·   View {CueTime(left)} – {CueTime(right)}");
            int lo = 0, hi = cues.Length;
            while (lo < hi)
            {
                int mid = (lo + hi) / 2;
                if (latestEnd[mid] <= now) lo = mid + 1;
                else hi = mid;
            }
            SubtitleLine? line = cues.Length == 0 && selected is { } cue && cue.Start <= now && now < cue.End ? cue : null;
            for (int i = lo; i < cues.Length && cues[i].Start <= now; i++)
                if (cues[i].End > now) line = cues[i];
            int index = line?.Index ?? -1;
            if (index != current || active.IsEnabled != (index >= 0))
            {
                current = index;
                active.IsEnabled = index >= 0;
                active.Content = index >= 0 ? $"Edit cue {index + 1}" : "No active cue";
            }
            string visible = line == null ? "" : track.SelectedIndex switch
                {
                    1 => line.Translation, 2 => $"{line.Text}\n{line.Translation}", _ => line.Text
                };
            if (string.IsNullOrWhiteSpace(visible)) visible = line == null ? "No cue at this time" : "No text on this track";
            if (caption.Text != visible)
            {
                caption.Text = visible;
                compact.Text = visible.ReplaceLineEndings("  /  ");
            }
        }
    }
}
