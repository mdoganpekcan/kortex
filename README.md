<div align="center">

<img src="package/content/Assets/logo.png" width="88" alt="Kortex logo">

# Kortex

**A lightweight Rust Dynamic Island, glass dock, radial media toolkit, and hybrid AI command center for Windows 11.**

[![Licence: MIT](https://img.shields.io/badge/licence-MIT-blue)](LICENSE)
![Windows 11](https://img.shields.io/badge/Windows-11-0078D4)
![Built with Rust](https://img.shields.io/badge/Rust-pure-orange)

> Built on top of **[PixelPerch](https://github.com/Rover1218/PixelPerch)** (MIT License) by Rover1218, extended with ideas from **[Nashi](https://github.com/orkunisitmak/nashi-app)** and **[PhoneBox](https://github.com/ersinkoc/phonebox)**.

![Kortex Dynamic Island and glass dock preview](docs/pictures/film.webp)

</div>

Kortex sits at the top of your Windows 11 screen as a compact pill with the time. Hover or press a shortcut to open music controls, search, clipboard history, calendar, file shelf, task manager, quick settings, media tools, notifications, and an app-wide hybrid AI command center. It can also replace the Windows taskbar with a customizable glass dock.

- **Lightweight.** Single ~3.3 MB Rust binary with ~35 MB private idle memory and on-demand background polling.
- **Private & Local-First.** No accounts, no telemetry, and all settings live inside `data\config.toml` next to the executable.
- **Out of the Way.** Auto-hides in fullscreen games/videos and shrinks over maximized windows.

## Features

### Dynamic Island & Glass Dock
- **18 Built-in Themes:** Glass, Mono, Black, Graphite, Nashi Gold, Catppuccin, Tokyo Night, Nord, Dracula, Gruvbox, Light, Cream Light, Ocean, Forest, Sunset, Rose, Violet, and Wallpaper.
- **Independent Dock Styling:** Separate theme, accent color, opacity, height (`32–96` DIP), and icon size (`100–180%`).
- **Touch Keyboard Button:** Opens Windows 11's `TabTip.exe` (or `Win+Ctrl+O` fallback) directly from the dock.
- **Hidden Tray Overflow Tooltips:** Glass hover tooltips inside the `^` overflow popup.
- **Native Windows Notifications:** Embedded `Kortex.Personal` sparse MSIX package identity, swipe/dismiss controls, and clipped scroll hit-testing.
- **Multi-Language:** English plus 12 localized UI languages (`tr`, `de`, `es`, `fr`, `he`, `hi`, `ja`, `ko`, `pt-BR`, `ru`, `vi`, `zh-CN`).

### Global Radial Drag Wheel *(inspired by Nashi)*
Drag files from Explorer or the desktop while holding a modifier key to open a Per-Monitor DPI-scaled, per-pixel transparent Direct2D radial wheel:
- **Shift:** Format conversion across 46 formats (images, audio, video, PDF, documents).
- **Ctrl:** 27 built-in media/photo/PDF/archive/QR/metadata tools (FFmpeg, yt-dlp, ExifTool managed on demand via `data/tools/`).
- **Alt:** Quick file actions (copy path, open folder, shelf, archive, etc.).

### Hybrid AI Command Layer, Sessions & Quota *(inspired by PhoneBox)*
- **Global Shortcut (`Ctrl+Shift+A`):** Opens the central AI command bar inside **Beyin → AI**, or use **`+ AI`** directly inside the **Apps / Control Deck** tab.
- **Configurable Engine Routing (`[ai_assistant]`):**
  - `auto` *(default)*: Tries Antigravity (`agy` CLI) first, falls back to local Ollama.
  - `hybrid`: Routes simple commands to Ollama and complex prompts to `agy`.
  - `agy` / `ollama`: Lock to one engine.
- **Smart Approval:** Safe actions (theme, volume, mic mute, note/task capture) run immediately; shell/script deck actions, automation rules, and file tools show a preview with **Confirm / Cancel**.
- **Live AI Monitoring:** Watches local Antigravity, Claude Code, Codex, and Copilot sessions (metadata only), shows a live badge on the closed island, notifies when a task finishes, and renders live Antigravity 5-hour/weekly quota bars via `agy`.

### Control Deck (`Apps` Tab)
Go beyond `.exe`, `.lnk`, and URLs with **`+ Action`** (`Name=target` shorthand):
- Keyboard macros: `Mute=keys:ctrl+shift+m`
- Hidden CMD / PowerShell commands: `Lock=cmd:rundll32.exe user32.dll,LockWorkStation` / `EmptyBin=ps:Clear-RecycleBin -Force`
- OBS triggers: `Record=obs:record` or `Record=obs:keys:ctrl+alt+r`

### Local Webhook, Automation Rules & Enhanced Task Manager
- **Local Webhook:** Listens strictly on `127.0.0.1:18765` (`GET /health`, `POST /notify`, `GET /notify?title=...&detail=...`) to drop Dynamic Island popups from builds, scripts, or CI.
- **Foreground Automation Rules:** Zero-polling hooks via `WM_APP_FOREGROUND` change volume, mic mute, or theme once per app switch.
- **Task Manager Widgets:** CPU, RAM, GPU (utilization, temperature, VRAM via NVML / `nvidia-smi` fallback), Disk throughput + `C:` usage %, and Network throughput + `1.1.1.1:443` TCP ping — polled only while the tab is open.

### Optional Second Brain (`Beyin`) Integration
Connect a local markdown/CLI vault (`[beyin] vault = "..."`) for quick capture, search, tasks, sync, and a native Direct2D graph visualizer directly from the island.

## Configuration Examples (`data\config.toml`)

```toml
[webhook]
enabled = true
port = 18765

[ai_assistant]
backend = "auto" # "auto" | "hybrid" | "agy" | "ollama"
mode = "single"  # "single" | "chat"
ollama_url = "http://127.0.0.1:11434"
ollama_model = "qwen2.5:1.5b"
key = "ctrl+shift+a"

[automation]
enabled = true

[[automation.rules]]
app = "cs2.exe"
volume = 35
mute_mic = false
theme = "nashi"
notify = true

[beyin]
vault = "" # Optional path to your local vault folder
```

Test the local webhook from PowerShell:
```powershell
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:18765/notify" -ContentType "application/json" -Body '{"title":"Build","detail":"Finished successfully"}'
```

## Build from Source

Requirements: Windows 11, Rust (stable, MSVC toolchain), and Visual Studio Build Tools.

```powershell
# Run unit tests
cargo test --quiet

# Build optimized release binary (~3.3 MB)
cargo build --release
```

The compiled executable will be at `target\release\kortex.exe`.

## Credits & Attribution

Kortex stands on the shoulders of awesome open-source work:

- **[PixelPerch](https://github.com/Rover1218/PixelPerch)** by **Rover1218** ([MIT License](LICENSE)) — Kortex is a heavily modified derivative built directly on top of PixelPerch's lightweight Rust Dynamic Island, Windows composition renderer, settings framework, and glass dock. Huge thanks to Rover1218 for the original foundation!
- **[Nashi](https://github.com/orkunisitmak/nashi-app)** — inspiration for the global radial drag wheel, extension-aware tool suggestions, and file/media workflow.
- **[PhoneBox](https://github.com/ersinkoc/phonebox)** — inspiration for local AI coding session/quota tracking, localhost webhook popups, Control Deck actions, and GPU VRAM / Disk / Ping widgets.

## Licence

Licensed under the [MIT License](LICENSE). Original copyright notices from PixelPerch are preserved in `LICENSE`.
