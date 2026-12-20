# DockNotes

[![CI](https://github.com/vinny/DockNotes/actions/workflows/ci.yml/badge.svg)](https://github.com/vinny/DockNotes/actions/workflows/ci.yml)
[![Release](https://github.com/vinny/DockNotes/actions/workflows/release.yml/badge.svg)](https://github.com/vinny/DockNotes/actions/workflows/release.yml)
[![VirusTotal](https://img.shields.io/badge/VirusTotal-Scanned_on_Release-394EFF?logo=virustotal&logoColor=white)](https://github.com/vinny/DockNotes/releases/latest)

A small Windows desktop app for keeping quick notes right on the taskbar. Hover over the widget to open your list of notes, click a note to edit it, and keep everything stored locally with AES-256-GCM encryption.

![DockNotes widget sitting on the Windows 11 taskbar next to the system tray](img/print1.png)

## Features

- **Taskbar widget:** Attaches to the Windows 11 taskbar next to the system tray, showing the active note count and color bars for your top notes. It leaves room beside other taskbar widgets so it does not overlap them.
- **Hover deck:** Moving the mouse over the widget opens a compact list of your active notes with a staggered animation. If you prefer a screen-edge strip, you can switch between the taskbar, right edge, and left edge from the right-click menu.
- **Borderless note editor:** Click any note to open a rounded, borderless window with 8 muted color options, always-on-top pinning, copy, archive, delete, and basic formatting buttons (`**bold**`, `*italic*`, and `- [ ]` checklists). Changes save as you type.
- **Drag to reorder and scroll:** Drag notes by the grip handle to reorder the deck, and use the mouse wheel when you have more than 8 active notes.
- **Search and archive:** Archiving removes a note from the deck without deleting it. The search drawer filters across all notes, active notes, or archived notes as you type.
- **Local encryption:** Notes live in `%LOCALAPPDATA%\DockNotes\notes.db` (SQLite in WAL mode). Titles and bodies are encrypted with AES-256-GCM using a 256-bit key protected by Windows DPAPI (`master.key`).
- **Export and plain Markdown sync:** Export all notes to `.md`, `.txt`, or `.docknotes.json`, or turn on optional folder sync to mirror one Markdown file per note in `Documents\DockNotesSync`.
- **Global shortcuts:**
  - `Win + Shift + N` creates and opens a new note.
  - `Win + Shift + F` toggles the search and archive drawer.
  - `Win + Shift + D` hides or shows the dock.
- **Multi-monitor and theme support:** Follows your Windows light or dark taskbar theme automatically and can either stay on the primary monitor or follow the cursor across monitors.
- **Languages:** Follows your Windows display language (English, Portuguese, Spanish, French, and German) or lets you pick one manually from the right-click menu.
- **GitHub Releases updater:** Checks `vinny/DockNotes` over WinHTTP and can replace the running executable in place.

![DockNotes expanded note deck above the taskbar](img/print2.png)

## Requirements

- Windows 10 or Windows 11 (x64 or ARM64).
- No runtime installers needed. SQLite is bundled statically and fonts/icons are compiled into the binary.

## Installation

### Option 1: Microsoft Store
Install the signed version directly from the Microsoft Store:

<a href="https://apps.microsoft.com/detail/9mtzjll3qnsf?referrer=appbadge&mode=full" target="_blank" rel="noopener noreferrer">
	<img src="https://get.microsoft.com/images/en-us%20light.svg" width="200" alt="Get it from Microsoft" />
</a>

### Option 2: Standalone executable (GitHub)
1. Download `docknotes.exe` (or `docknotes-arm64.exe` for Windows on ARM) from the [latest release](https://github.com/vinny/DockNotes/releases/latest).
2. Move it to a permanent folder, for example:
   ```text
   %LOCALAPPDATA%\Programs\DockNotes\
   ```
   The app registers itself to start with Windows from its current path, so avoid running it directly from `Downloads`.
3. Double-click `docknotes.exe`. The widget appears on the taskbar next to the system tray.

> [!NOTE]
> Because the standalone GitHub executable is not signed with a paid code-signing certificate, Windows SmartScreen may show a warning on first launch, and a few heuristic/ML antivirus engines on VirusTotal may flag it as a false positive (for example, `Suspicious.low.ml.score`). You can verify the file against `SHA256SUMS.txt` or build it from source below. The Microsoft Store version is signed with Microsoft's certificate and does not have this issue.

## Usage

- **Hover** over the taskbar widget to open the note list.
- **Click** a note row to open the editor.
- **Middle-click** the taskbar widget to create a new note right away.
- **Right-click** the widget or tray icon to change position (taskbar, right edge, left edge), switch monitor behavior, export notes, toggle folder sync, pick a language, toggle autostart, check for updates, copy diagnostics, or exit.

## Data and privacy

Everything stays on your machine by default:

- Encrypted database: `%LOCALAPPDATA%\DockNotes\notes.db`
- DPAPI-protected key: `%LOCALAPPDATA%\DockNotes\master.key`
- Diagnostics log: `%LOCALAPPDATA%\DockNotes\diagnostics.log`
- Settings: `HKCU\Software\DockNotes`

If you enable **Sync Folder**, DockNotes writes unencrypted `.md` files to `Documents\DockNotesSync` so external tools like OneDrive or Dropbox can sync them. Leave folder sync off if you want notes to stay encrypted only.

See [PRIVACY.md](PRIVACY.md) for the full privacy policy.

## Uninstall

1. Right-click the widget, uncheck **Start with Windows**, and click **Exit**.
2. Delete `docknotes.exe`.
3. Optionally remove stored data and registry keys:
   ```cmd
   reg delete HKCU\Software\DockNotes /f
   reg delete HKCU\Software\Classes\AppUserModelId\DockNotes /f
   rmdir /s /q "%LOCALAPPDATA%\DockNotes"
   ```

## Build from source

Requirements: [Rust](https://rustup.rs) (stable) and Visual Studio C++ Build Tools (MSVC) with the Windows SDK.

```sh
git clone https://github.com/vinny/DockNotes
cd DockNotes
./build.ps1
```

`build.ps1` compiles the release binary, copies `docknotes.exe` to the project root, removes `target/` and temporary build artifacts, and launches the app.

If you prefer running Cargo commands directly:

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

For a **Microsoft Store** compliant build (disables taskbar injection and the built-in self-updater, using the system tray icon and screen-edge dock instead):

```sh
cargo build --release --no-default-features --features store
```

### CLI flags

- `--list` prints notes stored in the local encrypted database (debug builds show console output).
- `--seed-demo` replaces the current database with 6 English sample notes.
- `--check-update` checks GitHub Releases for a newer version.

### Project layout

```text
src/
├── main.rs      entry point, panic handler, and CLI flags
├── widget.rs    taskbar child window, edge dock, hover loop, hotkeys, and context menu
├── render.rs    32-bpp UpdateLayeredWindow renderer, color tokens, Geist fonts, and Lucide icons
├── editor.rs    borderless note editor window and search/archive drawer
├── notes.rs     SQLite store with AES-256-GCM encryption, DPAPI key sealing, export, and sync
├── settings.rs  registry settings, autostart, theme detection, and monitor/edge options
├── i18n.rs      translations (EN, PT, ES, FR, DE)
├── updater.rs   GitHub Releases checker and self-updater over WinHTTP
├── notify.rs    WinRT toast notifications
└── diag.rs      local diagnostics log
assets/
├── icon.svg     application icon rendered to .ico and .png at compile time
├── fonts/       Geist font files embedded into the binary
└── icons/       Lucide SVG icons pre-rasterized into alpha masks by build.rs
img/
├── print1.png   taskbar widget screenshot
└── print2.png   expanded note deck screenshot
build.rs         compile-time asset pipeline and Windows resource/manifest embedding
build.ps1        release build script with post-build cache cleanup
```

## Contributing

Bug reports and pull requests are welcome. If you report a crash or rendering issue, attach the output of right-click → **Copy diagnostics** when possible.

Before opening a pull request, run:

```sh
cargo clippy --all-targets -- -D warnings
cargo test
```

## Credits

- Icons from [Lucide](https://lucide.dev/) (ISC License).
- Typeface: [Geist](https://github.com/vercel/geist-font) by Vercel (SIL Open Font License).
- Taskbar integration pattern based on [windows-taskbar-audio](https://github.com/vinny/windows-taskbar-audio).

## Support

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/J3J51IS0BE)

## License

[MIT](LICENSE) © 2026 Vinny
