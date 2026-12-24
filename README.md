<p align="center">
  <img src="build/icon.png" alt="ZFlow" width="96" />
</p>

<h1 align="center">ZFlow</h1>

<p align="center">
  Local-first voice dictation for Windows, built with Tauri and Rust.
</p>

## Features

- **Push-to-talk & hands-free dictation** — Global hotkey, floating status overlay, and auto-paste into the active app (with optional clipboard restore).
- **Local speech-to-text** — Transcribes audio locally using Whisper (`whisper-cli`, `faster-whisper`, etc.).
- **Local text refinement** — Optional cleanup for punctuation, filler words, and formatting via `llama-server` / `llama-cli` (GGUF) or any OpenAI-compatible local server (Ollama, LM Studio).
- **Writing styles & Command Mode** — Switch styles, define custom prompts, or use a wake phrase (`Hey ZFlow, …`) to edit and write.
- **Dictionary, snippets & history** — Fix recurring terms, expand spoken triggers into full text, and search or export past dictations.

## Prerequisites

- Windows
- [Rust](https://www.rust-lang.org/tools/install) (stable)
- [Tauri CLI](https://v2.tauri.app/start/prerequisites/) (`cargo install tauri-cli`)
- [Node.js](https://nodejs.org/) 22+ *(only needed to run frontend tests)*
- A local Whisper binary (e.g. `whisper-cli.exe`) configured in **Settings**
- *(Optional)* A local LLM (`llama-server.exe`, Ollama, or LM Studio) for text refinement and Command Mode

## Development

```powershell
# Run in development mode
cargo tauri dev

# Build the standalone executable only
.\build.ps1

# Build the executable and the Windows NSIS installer
.\build.ps1 -Installer
```

## Testing

```powershell
# Rust unit tests
cargo test --manifest-path src-tauri/Cargo.toml

# Clippy lints
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings

# Frontend unit tests
node --test tests/frontend/*.test.mjs
```
