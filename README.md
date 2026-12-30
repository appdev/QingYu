<h1 align="center">QingYu</h1>

<p align="center">
  <b>Fast, quiet notes that live on your computer.</b><br>
  A native notes app built with Rust + GPUI: real folders, Markdown that formats itself, and a whiteboard inside your notes. Free and open source.
</p>

<p align="center">
  English · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/readme/README.zh-TW.md">繁體中文</a> · <a href="docs/readme/README.ja.md">日本語</a> · <a href="docs/readme/README.ko.md">한국어</a> · <a href="docs/readme/README.es.md">Español</a> · <a href="docs/readme/README.fr.md">Français</a>
</p>

<p align="center">
  <a href="https://github.com/appdev/QingYu/releases/latest"><img src="https://img.shields.io/github/v/release/appdev/QingYu?label=release&color=2f6feb" alt="Latest release"></a>
  <a href="https://github.com/appdev/QingYu/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/appdev/QingYu/ci.yml?branch=main&event=push&label=CI" alt="CI status"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey" alt="macOS, Windows and Linux">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20GPUI-dea584?logo=rust" alt="Built with Rust and GPUI">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/appdev/QingYu?color=green" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/status-beta-orange" alt="Beta">
</p>

<p align="center">
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg"><img src="docs/images/download-macos.svg" height="56" alt="Download for macOS"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe"><img src="docs/images/download-windows.svg" height="56" alt="Download for Windows"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage"><img src="docs/images/download-linux.svg" height="56" alt="Download for Linux"></a>
</p>

<p align="center">
  <a href="https://qynotes.com/en/"><b>Website</b></a> ·
  <a href="https://demo.qynotes.com/?lib=en"><b>Live Demo</b></a> ·
  <a href="#download"><b>Download</b></a> ·
  <a href="#features">Features</a> ·
  <a href="#performance">Performance</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <img src="docs/images/readme-home.webp" width="100%" alt="QingYu on a pixel-art meadow: the sidebar lists folders, and the top-level folder's page shows each folder as a stack of note cards with pictures.">
</p>

> [!NOTE]
> QingYu is in **beta** and changing quickly. If you hit a bug or have an idea, please [open an issue](https://github.com/appdev/QingYu/issues). For now we prefer issues over pull requests: our bandwidth for reviewing PRs is limited.

## Why QingYu

**📁 Your notes are just files.** No account, no cloud, and nothing goes over the network by default, apart from the optional update check, anonymous daily usage counts from the app and the `qingyu` command line tool (only counts such as how often the app was opened; turn them off in Settings › Network & Privacy › Anonymous usage statistics), and font downloads you cause: the handwriting font for Chinese, Japanese and Korean the first time a whiteboard needs it, and a downloadable document font when you pick one. Every folder in the sidebar is a real folder on your disk, and every note is a file named after its title: `.md` for Markdown, `.xml` for rich documents. Sync them with iCloud, Git or anything you like. If you ever stop using QingYu, your files stay right where they are.

The desktop app and CLI send anonymous daily counts to QingYu's TelemetryDeck app. Each report includes the UTC date, app version, platform, architecture and a hash of the random installation ID. The CLI also includes counts by command name and the number of failed runs.

**⚡ Native, and fast.** The whole interface is drawn on the GPU by Rust and [GPUI](https://www.gpui.rs/). No Electron, no WebView. In a one-million-character note, typing takes about 5 ms a frame, and a 120 Hz display allows 8.3.

**✍️ Write and draw in one place.** Type `#`, `-`, `[]` or `>` and Markdown formats itself. When words are not enough, put a whiteboard right in the note. Rich notes are stored in the Feishu (Lark) DocxXML format, so pasting from Feishu or a web page keeps its structure.

## Features

### Write

<p align="center">
  <img src="docs/images/readme-write.webp" width="100%" alt="A long note open in QingYu, with headings, inline math and a table of ion concentrations.">
</p>

Headings, lists, to-dos, quotes, callouts, columns, tables with merged cells, code with syntax highlighting, LaTeX math, images, files and covers. Markdown shortcuts work as you type, and the `/` menu has everything else. Mention another note to link it; the other note lists its backlinks. Databases keep records with select, date, number, formula, lookup and link fields, in views you filter, sort and group; each cell of a Notes column is a real note. The … menu has Focus Mode and Typewriter Mode, ⌘⇧F turns on Paragraph Focus, and View › Zoom In enlarges the text alone.

### Draw

<p align="center">
  <img src="docs/images/readme-board.webp" width="100%" alt="A board in QingYu: pictures and maps laid out with handwritten labels, boxes and connecting arrows.">
</p>

Boards are a whiteboard ported from Excalidraw: shapes, arrows that stay attached, freehand, text, sticky notes, frames and pictures. Put one inside a note, or keep it as an `.excalidraw` file that excalidraw.com opens. Zoom with a trackpad pinch; a board with 10,000 shapes stays smooth.

### Organize in real folders

The desktop sidebar shows one note library at a time. Switch to another folder in **Settings → Storage & Sync → Storage**. QingYu opens its files where they are. Folder pages show subfolders as stacks of their pages, and the list view sorts by any column. Hold a note over a folder to open it while dragging. Notes and folders can be moved within the library, and every move can be undone. Pin notes to the top of the sidebar, search every title and line from the search icon or `⌘ J`, and find and replace within a note, with regular expressions if you like. Deleted notes wait in the Trash for as many days as you choose. A Markdown file opened on its own is edited in its own window, right where it is.

### Bring your notes

Import from Another App… (in the File menu) finds your Obsidian, Logseq, iA Writer and Typora libraries and SiYuan workspaces on this computer and copies them in, leaving the originals alone. Obsidian `[[wikilinks]]` keep working: click one to open the note it points to. Later, drag Markdown files and folders onto a folder's page or straight into a sidebar folder. Notes go out again as Markdown or PDF, or straight to the printer.

### Work with agents

The `qingyu` command line tool lets an AI agent (Claude Code, Codex and others) read, search and edit the same library you write in. It finds blocks by outline, edits through the same engine as the app, rewrites links when notes move, adds rows to databases and draws on boards, and refuses to overwrite what you changed since it read. A note you have open takes in the agent's edit as it lands, every save keeps the previous text as a version, and `qingyu run` takes a whole JavaScript script as one change that is written in full or not at all. Settings › Agent gives your agent one line to paste and, on macOS, installs the command. The [QingYu agent skill](#use-with-ai-agents) teaches Claude Code, Codex and other agents to reach for `qingyu` whenever you ask about your notes. `qingyu` counts which of its commands run each day, under a random id and never with your notes, and sends the counts once a day; `qingyu telemetry off`, `DO_NOT_TRACK=1` or turning off Settings › Network & Privacy › Anonymous usage statistics stops it.

`qingyu` ships inside the app. On macOS, put it on your PATH with `ln -s /Applications/Quiet.app/Contents/MacOS/qingyu /usr/local/bin/qingyu`; on Windows it sits beside `quiet_md.exe` in the install folder. See [docs/design/CLI.md](docs/design/CLI.md).

### And more

- **Version history**: every note keeps snapshots as it saves (20 by default, up to 30). Open one to see what changed in place, restore it in one click, or give it a name.
- **Quick notes**: on macOS, a global shortcut (`⌥ Space` by default) opens a small note window over any app.
- **Your look**: four built-in styles — Craft, Feishu, Notion and Obsidian — each with a dark look worked out from its colours, or your own CSS ([docs/THEMES.md](docs/THEMES.md)). Choose the interface and document fonts.
- **Your keys**: press `⌘ /` to see every shortcut, and rebind or clear any of them. On Windows and Linux, Ctrl stands in for ⌘ and Alt for ⌥.
- **Your language**: English, Simplified Chinese, Traditional Chinese, Japanese, Korean, Spanish, French, Arabic and Turkish. Arabic text joins its letters and runs right to left.
- **Housekeeping**: Each folder’s ⋯ in Settings › Storage & Sync finds images and files no note uses any more and moves them out once you confirm.
- **Updates**: new versions install from inside the app after their signature is verified. Automatic checks can be turned off.

## Roadmap

- [x] Rich documents: headings, lists, callouts, tables, columns, code, math, images and files
- [x] Markdown files, opened and edited in place
- [x] Boards: hand-drawn diagrams and sketches, inside notes or on their own
- [x] Open a local folder in place as the note library
- [x] Import from Obsidian, Logseq, SiYuan (its databases as data tables), Typora, iA Writer and any Markdown folder
- [x] Writing modes: focus, typewriter and paragraph focus
- [x] Themes, dark mode and nine languages
- [x] A `qingyu` CLI and skill for AI agents
- [ ] Databases (in progress)
- [ ] Mermaid diagrams (in progress)
- [ ] Mobile support: iPhone, iPad and Android (in progress)
- [ ] Sync across devices (in progress)
- [x] Document properties
- [ ] Web clipper

## Download

Want to try it without installing? Open the **[Live Web Demo](https://demo.qynotes.com/?lib=en)** in your browser (runs locally in memory, resets on refresh).

<p align="center">
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg"><img src="docs/images/download-macos.svg" height="56" alt="Download for macOS"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe"><img src="docs/images/download-windows.svg" height="56" alt="Download for Windows"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage"><img src="docs/images/download-linux.svg" height="56" alt="Download for Linux"></a>
</p>

| Platform | Package | Requirements |
|---|---|---|
| **macOS** (Apple Silicon) | [QingYu-macos-arm64.dmg](https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg) | macOS 13 or later |
| **Windows** (x64) | [QingYu-windows-x64-setup.exe](https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe) | Windows 10 version 1809 or later |
| **Linux** (x86_64, experimental) | [QingYu-x86_64.AppImage](https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage) | glibc 2.35 or later (Ubuntu 22.04 and newer) |
| **macOS** (Intel) | [QingYu-macos-x86_64.dmg](https://download.qynotes.com/qingyu/latest/QingYu-macos-x86_64.dmg) | macOS 13 or later |

- **macOS**: install with Homebrew (recommended). It clears the first-launch block for you and puts `qingyu` on your PATH:
  ```sh
  brew install --cask appdev/tap/qingyu
  ```
  Upgrade with `brew upgrade --cask qingyu`, or let the app update itself; remove it with `brew uninstall --cask qingyu`. To install by hand, download the `.dmg` for your chip, open it and drag the app onto the Applications shortcut beside it. The app is not notarized by Apple yet, so if macOS refuses to open it the first time, run `xattr -dr com.apple.quarantine /Applications/Quiet.app` once in Terminal; versions installed by the in-app updater don't need this. The `.zip` on the Releases page holds the same app; it is what in-app updates download.
- **Windows**: run the installer. By default it installs for the current user only, and uninstalling never deletes your notes. If SmartScreen appears on first launch, click **More info → Run anyway**.
- **Linux** (experimental): `chmod +x QingYu-*.AppImage` and run it; without FUSE, add `--appimage-extract-and-run`. AppImage 0.1.10 and later support in-app updates; older Linux versions need a one-time manual install. Interactive testing so far covers Omarchy on Wayland; see the [Linux notes](CONTRIBUTING.md#linux-experimental).

You can also download from [qynotes.com](https://qynotes.com/en/). Every release and its SHA-256 checksums are on [GitHub Releases](https://github.com/appdev/QingYu/releases).

On first launch, QingYu opens straight into a **Quiet Notes** folder in your Documents (or the `Quiet.md` folder an earlier version made there) with a **Getting started** guide — a ten-minute tour of the main features. Existing notes are never overwritten. Add other folders or bring notes from other apps whenever you like, from the File menu.

## Use with AI agents

> **The desktop CLI requires QingYu 0.2.0 or later.** If Settings has no Agent page, [update QingYu](https://qynotes.com) or use an existing QingYu MCP connection.

The [QingYu skill](skills/qingyu/SKILL.md) teaches your agent to work with your notes through the desktop CLI or an existing QingYu MCP connection.

1. **Install the skill** with the [skills](https://github.com/vercel-labs/skills) CLI (needs Node.js):

   ```sh
   npx skills add appdev/QingYu
   ```

2. **For local CLI access**, put `qingyu` on your PATH. On macOS, a Homebrew install already has it; otherwise Settings › Agent › Install Command (设置 › Agent › 安装命令行工具) links `qingyu` into `~/.local/bin`. On Windows, open a new terminal after installation. On Linux, use `bin/qingyu` in the `.tar.gz` or a link named `qingyu` to the AppImage.

3. **Check the connection** with `qingyu help` or list the tools on your QingYu MCP server. In a new session, try asking your agent to find unfinished tasks in this week's meeting notes and cite the source notes.

An agent can do all of this for you. Tell it: *Install the QingYu skill and CLI by following https://github.com/appdev/QingYu/blob/main/docs/AGENT_INSTALL.md*. That page gives each agent (Claude Code, Codex, others) the exact commands.

## Sync with custom S3

Open **Settings › Storage & Sync › Custom S3 Server** and enter your S3-compatible endpoint, bucket, region, prefix and access keys. Connect, then set an encryption key for a new vault or unlock an existing vault with its key. Bind the local note library to sync Markdown notes and images. Use the same prefix and encryption key on other devices.

## Performance

Frame processing time over 100 consecutive operations in a mixed document of **1 million characters** and 549 chapters:

| Operation | P50 | P95 |
|---|---:|---:|
| ⌨️ Typing | **5.06 ms** | 5.78 ms |
| ⌫ Backspace | **4.99 ms** | 5.55 ms |
| 🖱️ Scrolling | **2.08 ms** | 4.14 ms |

A 120 Hz display gives each frame 8.3 ms. Even at P95 on a million-character document, there is headroom left.

| | |
|---|---|
| macOS download | ~18 MB |
| Windows installer | ~14 MB |
| Runtime | No WebView, no Electron, no background services |

<sub>Apple M5 Pro / 48 GiB, macOS 26.5, release build. Methodology and scripts to reproduce: [docs/PERFORMANCE.md](docs/PERFORMANCE.md).</sub>

## Contributors

Thanks to everyone who has helped build QingYu. Issues are welcome; for now we prefer them over pull requests. Building, testing and code conventions are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

The code is licensed under [MIT](LICENSE). Third-party code, fonts and assets are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

The following are not covered by the MIT license and should be replaced in forks:

- The Nucleo icons in `assets/icons/` (82) and `assets/editor-icons/` (24) are under a commercial Nucleo license. Do not extract or redistribute them on their own.
- The name "Quiet" and the app icon.
