# prime-video-rpc

Lightweight native Windows Discord Rich Presence for Amazon Prime Video — **no browser extension**, no CDP flags, no Node/Python runtime.

Built in pure Rust (~264 KB binary, ~1 MB private RAM while idle).

## Features

- **Zero browser extensions** — reads show, season, episode number, episode title, and direct URL via Windows UI Automation (Firefox, Chrome, Edge, Brave, Opera).
- **Accurate playback timer & pause detection** — syncs exact elapsed/remaining time and play/pause state from Windows Media Control, hiding the progress bar when paused.
- **Ultra-low idle footprint** — COM, UI Automation, and Discord IPC are only loaded while Prime Video is open and automatically unloaded when closed (~1 MB private RAM at idle).
- **Automatic posters** — fetches show/movie cover art automatically via TVMaze and iTunes Search APIs (no API keys required).
- **Background tab support** — keeps tracking even after switching to another browser tab.
- **Silent single-instance background app** — no console window; safe to add to Windows Startup.

## Discord Display Format

```text
Watching Prime Video
The Mentalist             (show / movie title)
Season 1 Episode 19       (appends "• Paused" when paused)
Hover on poster:          A Dozen Red Roses (episode title)
```

## Setup

1. Create an application at [Discord Developer Portal](https://discord.com/developers/applications) named `Prime Video` and copy its **Application ID**.
2. Copy `config.example.json` to `config.json` and set your `client_id`.
3. Build the native binary:

```powershell
cd native
cargo build --release
copy target\release\prime-video-rpc.exe ..\prime-video-rpc.exe
```

4. Run `baslat.bat` (or double-click `prime-video-rpc.exe`). Stop anytime with `durdur.bat`.

### Auto-start on Windows login

Press `Win + R`, type `shell:startup`, and create a shortcut pointing to `prime-video-rpc.exe` (with its folder set as "Start in").

## Configuration (`config.json`)

| Key | Description | Default |
|---|---|---|
| `client_id` | Discord Application ID | `""` |
| `use_watching_type` | Use Discord `Watching` activity (`type: 3`) | `true` |
| `fetch_posters` | Auto-fetch cover art from TVMaze / iTunes | `true` |
| `show_browsing` | Show status while browsing Prime Video pages | `true` |
| `default_large_image` | Fallback asset key or HTTPS image URL | `""` |
| `small_image` | Optional small corner icon key/URL | `""` |
| `show_button` | Show link button to the current show/movie | `true` |
| `button_label` | Button text | `"Watch on Prime Video"` |
| `button_url` | Fallback button URL | `"https://www.primevideo.com"` |
| `poll_interval_ms` | Polling interval while active (ms) | `2000` |
