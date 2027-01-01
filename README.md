<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Subtitle: Generate, edit, translate and sync subtitles"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Subtitle</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Subtitle/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Subtitle/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Subtitle/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Subtitle/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#open-media-and-generate-cues">Open media and generate cues</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Subtitle/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Rusty Subtitle is a Windows subtitle editor for local audio, video, SubRip and WebVTT files. Generate timed cues with offline speech recognition, edit and synchronize them against an audio waveform, review reading quality, and export original, translated or bilingual subtitles. A local project format preserves both tracks and unfinished edits.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Subtitle/releases/latest/download/Subtitle-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Subtitle/releases/latest/download/Subtitle-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Subtitle/releases/latest/download/Subtitle-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Subtitle/releases/latest/download/Subtitle-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Subtitle** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Subtitle.exe`. Keep `rusty-subtitle-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Subtitle.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Subtitle-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Subtitle/releases/latest/download/SHA256SUMS.txt) from the same release.

## Open media and generate cues

1. Open `Subtitle.exe`. Use **Media…** or drop one local audio or video file. Windows Media Foundation decodes the first audio track. Loading media leaves open subtitles intact and does not start playback or recognition.
2. On **Media & speech**, select **Windows speech** and an installed Microsoft desktop dictation language. The language must match the speaker. Alternatively, choose a trusted local whisper.cpp CLI and model as described below.
3. Set the generated line width and choose **Generate cues**. Existing cues are replaced only after confirmation and successful recognition. Cancel to keep the current document unchanged.
4. Read the result on **Cues**, listen to uncertain sections and run **Review** before exporting. Generation uses phrase timestamps, prefers quieter block boundaries and wraps long phrases into timed cues. Review splits and timing manually.

To work without recognition, use **Open…** or drop an `.srt`, `.vtt` or `.rustysub` file. **New** starts an empty document without unloading media. **Add first cue** starts a manual track. **Unload** on Media & speech releases the current audio.

## Edit and preview

Select a cue to seek to its start. Edit its text directly, including line breaks. Click its time range or press **F2** to set both times using `HH:MM:SS.mmm`. **Start here** and **End here** use the playhead; **−100 ms / +100 ms** move the selected cue.

- **Add after** creates a cue at the selected end. **Add at playhead** inserts at the current time.
- **Split** divides text at the caret or near a word boundary. An interior playhead sets the split time when it leaves at least 100 ms on each side. Otherwise timing follows the text split. Translation text is divided proportionally.
- **Join next** combines both tracks and the time span, keeping the first identifier and settings. **Delete** removes the selected cue.
- **Undo / Redo** cover text, timing, split/join, insertion, deletion, translation fills and bulk changes. History is bounded to 200 edits and a memory budget, and resets on document replacement.

Click or drag the waveform to seek, or click the time readout to type a position. Choose a timeline span for a closer view. **Play** uses the default Windows output; **Cue** plays just the selected interval. **Silent** or working without media gives a timed text rehearsal. **Preview** expands the active caption and lets you choose the displayed track. Video files provide audio playback, not video frames.

## Sync, drift and validation

On **Sync & drift**, choose all cues, the selected cue, a range of cue numbers or everything from the selection onward.

- **Constant shift:** enter signed milliseconds. Positive values delay subtitles. **First start → playhead** computes the shift to align the first start in the range with the playhead.
- **Two-point drift:** enter two original subtitle times A and B and their correct media times. Use **Cue start** and **Playhead** to copy positions. The editor applies a linear offset and scale to both ends of every selected cue, including extrapolation outside the two points. Frame-rate presets set common ratios.
- Inspect the resulting span and choose **Apply**. Negative timestamps, reversed anchors and collapsed intervals reject the entire change, not just the affected cue. Use Undo if the result sounds wrong.

**Review** checks the chosen track for missing text, invalid timings, overlaps, order, media bounds, long lines, reading speed and short or long durations. Select a result to edit it. **Sort by start**, **Trim overlaps** and exact **Find & replace** are undoable. Trimming shortens earlier ends and requires distinct increasing starts. Rerun checks after editing. Errors prevent subtitle export; warnings require judgment.

## Translation

For automatic speech translation, load the original media and choose **Translate → Speech → English**. Select a trusted local `whisper-cli.exe`, its matching multilingual `ggml-*.bin` model and the spoken language or automatic detection. The executable must support whisper.cpp JSON output (`-oj`) with millisecond offsets. Keep its supporting DLLs accessible. Do not use an English-only `.en` or turbo model for translation.

**Translate speech to English** invokes native `-tr` mode. Disable it to transcribe instead. Generate an English document or, when original cues are open, select **Fill the translation track**. Filling requires sorted, nonoverlapping valid intervals. Word times are estimated within translated segments and assigned to the nearest original cue. Check alignment carefully; rows with no new words retain prior text.

For any language, use the **Translate** workspace to edit translations alongside the source, jump to missing rows, import an equal-count translated SRT/VTT in cue order, or preview both tracks. Import copies text only, not timing. Windows speech does not translate. Automatic translation works from speech, not from imported subtitle text alone. Neither whisper.cpp nor models are bundled or downloaded.

## Save and export

Choose **Export / save…** and a new local filename. Existing files are never overwritten.

- **Project** (`.rustysub`) stores the editable cue times, original and translated text, WebVTT metadata and incomplete drafts. It does not embed media or undo history. Reopen the media separately for playback.
- **SRT** and **WebVTT** export UTF-8 subtitles with millisecond timestamps. Choose original, translation or both lines. Fill all required text and correct invalid times first. SRT cues are renumbered; SRT cannot retain WebVTT identifiers, placement settings or metadata.
- Exporting a subset or flattening translations does not replace saving the full editable project. The editor warns before discarding unsaved changes. There is no automatic recovery copy.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+N / Ctrl+O / Ctrl+M | New document / open subtitles / load media |
| Ctrl+S / Ctrl+F | Export or save / find text across both tracks |
| Ctrl+Z / Ctrl+Y or Ctrl+Shift+Z | Undo / redo |
| Ctrl+Space / Ctrl+Shift+Space | Play or pause / play selected cue |
| Alt+Up / Alt+Down | Previous / next cue in Cues or Translate |
| F2 / Alt+Left / Alt+Right | Edit times / shift earlier or later by 100 ms |
| Ctrl+I / Ctrl+Shift+Delete | Insert after / delete selected cue |
| Ctrl+Enter / Ctrl+J | Split / join next |
| Esc / Ctrl+B / F1 | Exit expanded preview / toggle navigation / help |

Structural editing shortcuts apply on **Cues**. Drop one file at a time.

## Privacy

The editor does not use a microphone, capture desktop audio, upload files or require an internet service. Decoded speech audio is held in memory. Original files are read only. The app keeps appearance settings and a session lock under `%LOCALAPPDATA%\Rusty\Subtitle.WinUI`.

Optional whisper.cpp runs with your privileges. It receives temporary WAV blocks and produces JSON and diagnostics inside `speech-` working folders under the app data directory. These folders are removed on normal completion or cancellation. A crash or locked file can leave a folder behind; check after closing the app. Use only trusted local programs and models. The editor cannot control third-party software, clipboard history or synchronization of folders where you save files.

## Limitations

Use Windows 10 or 11 x64 or ARM64 with Media Foundation. Windows N editions require media components. Supported media depends on installed codecs; common choices include PCM WAV, MP3, M4A and MP4 with AAC. Protected streams, playlists and network paths are not supported. Preview uses the first audio track converted to 16 kHz mono. Audio is limited to four hours, approximately 115 MB of decoded samples per hour.

Subtitle imports accept UTF-8 and BOM-marked UTF-16, up to 24 MiB. Projects are limited to 64 MiB, 50,000 cues, 16 MiB of cue content and 64 KiB per cue field. Times reach `999:59:59.999`. SRT coordinate extensions are not supported. WebVTT headers, cue identifiers, settings and metadata blocks are retained on VTT export; preview shows text and markup without CSS, positioning or full script shaping. Font coverage depends on installed Windows fonts.

Recognition accuracy and translation quality depend on language, model, noise and source timing. Speech blocks may split words. Cancellation waits for the current native decoder call to return. Review automated output before relying on it.

## Troubleshooting

- **Cannot decode or no audio:** verify the first audio track, Windows media support and file permissions. Try an unprotected PCM WAV.
- **No Windows speech language:** check installed Microsoft desktop speech recognizers, then use **Refresh languages**, or select whisper.cpp.
- **CLI fails:** check executable architecture, required DLLs, model compatibility, disk space and JSON support. Try a smaller model.
- **Preview is silent:** check the Silent control, default output and whether the cue falls inside the audio. Use silent preview when no output is available.
- **Import fails:** check the reported line, time syntax, encoding and blank lines between cues. WebVTT starts with `WEBVTT` followed by a blank line.
- **Cannot export:** fix blocking issues or save a project, and select an unused filename with the correct extension in a writable local folder.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Subtitle.exe --handoff "C:\Example\Interview.vtt"` uses the same import flow as a drop. Open a single subtitle, project or media file. No speech recognition starts automatically.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Subtitle.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustySubtitle.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Subtitle.exe` in the build output. Keep `rusty-subtitle-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK resource compiler. Install the Rust target and MSVC libraries for each architecture. The included `ui` package is the only local path dependency. No external speech model or CLI is needed to compile.

```powershell
cargo fmt --all
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1 -Architecture x64
.\release.ps1 -Architecture arm64
```

Release builds use the static CRT. Tests decode synthetic AVI and WAV data in memory and exercise editing, timing and subtitle formats without playing audio. The English integration check uses an installed US English desktop voice and recognizer to generate cues from synthetic speech.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
