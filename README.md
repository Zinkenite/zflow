<p align="center">
  <img src="build/icon.png" alt="ZFlow" width="96" />
</p>

<h1 align="center">ZFlow</h1>

<p align="center">
  Local-first voice dictation for Windows, built with Tauri and Rust.
</p>

<p align="center">
  <a href="https://github.com/Zinkenite/ZFlow/releases/latest"><img src="https://img.shields.io/github/v/release/Zinkenite/ZFlow?style=flat-square" alt="Latest Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square" alt="License: GPL-3.0" /></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6?style=flat-square" alt="Platform: Windows" />
</p>

<p align="center">
  <img src="docs/screenshots/home.png" alt="ZFlow Dictation view" width="840" />
</p>

## Features

- **Push-to-talk & hands-free dictation** — Hold a customizable global talk key to dictate, or quick-tap to lock hands-free recording (`Esc` cancels). Includes a floating status overlay, live audio waveform, optional audio cues, and auto-paste into the active app with clipboard restore.
- **Local speech-to-text** — Transcribes audio locally through any OpenAI-compatible server (Lemonade, `whisper-server`, Speaches, etc.) with automatic `/models` discovery and background model preloading.
- **Optional local AI refinement** — Removes filler words, handles self-corrections and spoken lists, and polishes punctuation through any OpenAI-compatible local LLM server (Lemonade, Ollama, LM Studio, `llama-server`, etc.), with built-in presets for OpenWhispr and S1-mini cleanup models. Can also be switched off for raw transcription.
- **Writing styles & Command Mode** — Switch between **Clean**, **Email**, **Chat**, **AI prompt**, **Notes**, and **Custom** prompts. Enable Command Mode with a customizable wake phrase (`Hey ZFlow, …`) to generate text or rewrite your current selection in place.
- **Dictionary & dynamic snippets** — Add domain terms for accurate spelling, and expand spoken triggers into reusable templates with dynamic variables (`{{clipboard}}`, `{{date}}`, `{{date_iso}}`, `{{date_long}}`, `{{time}}`, `{{datetime}}`, `{{weekday}}`, `{{timezone}}`).
- **History, stats & system tray** — Search, copy, or export past dictations as JSON, track weekly word count, WPM, and time saved, pick your microphone, close to the system tray, and optionally launch minimized on Windows startup.

## Screenshots

<table>
  <tr>
    <td><img src="docs/screenshots/style.png" alt="Writing styles and Command Mode" /></td>
    <td><img src="docs/screenshots/snippets.png" alt="Snippets with dynamic variables" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Writing styles &amp; Command Mode</sub></td>
    <td align="center"><sub>Voice snippets &amp; live variable preview</sub></td>
  </tr>
</table>

<p align="center">
  <img src="docs/screenshots/settings.png" alt="ZFlow Settings" width="840" />
  <br />
  <sub>Local server configuration, talk key binding, microphone selection, and behaviour toggles</sub>
</p>

## Quick Start

1. Download the latest installer (`ZFlow_*_x64-setup.exe`) or standalone executable (`ZFlow.exe`) from [GitHub Releases](https://github.com/Zinkenite/ZFlow/releases/latest).
2. Run a local OpenAI-compatible speech-to-text server (for example [Lemonade](https://lemonade-server.ai/) or `whisper-server`).
3. Open **Settings** in ZFlow, enter your **Speech-to-text** Server URL, click **Refresh**, and pick a model.
4. *(Optional)* Configure a local **Text refinement** server and model to enable writing styles and Command Mode.
5. Hold or quick-tap your talk key (default `Left Ctrl + Left Alt`) to dictate anywhere on Windows.

## Building from Source

### Prerequisites

- Windows
- [Rust](https://www.rust-lang.org/tools/install) (stable)
- [Tauri CLI](https://v2.tauri.app/start/prerequisites/) (`cargo install tauri-cli`)
- [Node.js](https://nodejs.org/) 22+ *(only needed to run frontend tests)*

### Development & Build

```powershell
# Run in development mode
cargo tauri dev

# Build the standalone executable (src-tauri\target\release\ZFlow.exe)
.\build.ps1

# Build the executable and the Windows NSIS installer
.\build.ps1 -Installer
```

### Testing

```powershell
# Rust unit tests
cargo test --manifest-path src-tauri/Cargo.toml

# Clippy lints
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings

# Frontend unit tests
node --test tests/frontend/*.test.mjs
```

## License

ZFlow is licensed under the [GNU General Public License v3.0](LICENSE).
