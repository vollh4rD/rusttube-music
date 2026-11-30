# RustTube Music

A lightweight desktop client for **YouTube Music**, written in Rust, with a frosted-glass interface.

All content comes from YouTube Music's own servers (your Home, Listen again, mixes, charts, artists, albums, playlists, library, radio), personalised to your account. The interface, playback and sign-in are the app's own: no YouTube web code runs inside it.

> Unofficial project, not affiliated with or endorsed by Google or YouTube. It uses YouTube Music's private web API, which can change at any time. Third-party clients are not permitted by YouTube's Terms of Service; use it for personal use at your own risk.

## Features

- **Your YouTube Music:** Home with mood chips, Explore, Charts, Moods & genres, Liked songs, and every Library tab (Playlists, Songs, Albums, Artists, Subscriptions, History)
- **Artist, album and playlist pages** with Play, Shuffle and Radio
- **Search** across songs, albums, artists, videos and playlists, with filter chips
- **Radio and autoplay:** the queue keeps filling with YouTube Music's own suggestions
- **Up next** queue: play next, add to queue, remove, jump
- **Synced lyrics** (from [LRCLIB](https://lrclib.net), falling back to YouTube Music's own lyrics), highlighted line by line; click a line to seek
- **Like / dislike**, create playlists, switch between the Google accounts signed in to your browser
- **Fast playback:** songs usually start in under a second, and almost instantly if you hover over them first
- **Keyboard shortcuts:** `Space`/`K` play/pause, `J`/`L` ±10 s, `Shift+N`/`Shift+P` next/previous, `/` search, `⌘[` / `⌘]` back/forward

## How it works

| Part | What it does |
|---|---|
| `src/ytm.rs` | Talks to YouTube Music's InnerTube API. One generic parser turns any page (Home, artist, album, search…) into sections, so new shelves appear without code changes. |
| `src/audio.rs` | Finds the audio stream (YouTube's iOS player API first, `yt-dlp` as a fallback), downloads it in parallel 1 MB chunks and starts playing from the first chunk. Decoded with `rodio` / `symphonia`. |
| `src/login.rs` | Signs in through your default browser: opens Google sign-in there, then reads the YouTube session from that browser's cookie store (Arc, Chrome, Brave, Edge, Vivaldi, Opera directly; Safari and Firefox via `yt-dlp`). |
| `src/web.rs` + `src/ui.html` | The default interface: a native window using the system WebKit view (`wry`), with the glass UI in HTML/CSS/JS. The page only exchanges small JSON messages with Rust. |
| `src/main.rs` | Entry point, plus an alternative fully native interface (`egui`) and a debug probe. |

## Requirements

- macOS (the browser sign-in and WebKit window are macOS-only for now)
- [Rust](https://rustup.rs) 1.80 or newer
- [yt-dlp](https://github.com/yt-dlp/yt-dlp), used as the playback fallback: `brew install yt-dlp`

## Build and run

```bash
git clone https://github.com/vollh4rD/rusttube-music.git
cd rusttube-music/ytm-lite
cargo run --release
```

On first launch, click **Sign in with <your browser>**. If your browser is already signed in to YouTube Music, you're in straight away; otherwise sign in there and the app continues on its own. For Chromium-based browsers macOS asks once for Keychain access to the browser's cookie key: choose **Always Allow**.

If you're signed in to several Google accounts, the app picks the one with a YouTube Music library; switch any time from the account menu.

### Options

```bash
cargo run --release -- --egui                       # fully native interface (lower memory)
cargo run --release -- --probe "search:daft punk"   # print how a page parses
cargo run --release -- --probe play:VIDEO_ID        # time how fast a song starts
```

## Privacy

- Your session is stored only on your computer, in `~/Library/Application Support/ytm-lite/`, readable only by your user account. Signing out deletes it.
- The app talks only to YouTube / Google servers, and to LRCLIB for lyrics (song title, artist and duration only).
- No analytics, no telemetry.

## Memory use

Measured on macOS with Home loaded:

| | Memory |
|---|---|
| YouTube Music website in a WebKit window (playing) | ~630 MB |
| RustTube Music, glass UI (playing) | ~400 MB |
| RustTube Music, `--egui` native UI | ~185 MB |

## Troubleshooting

- **Songs won't play:** update yt-dlp (`brew upgrade yt-dlp`). YouTube changes its stream protection now and then.
- **Home looks generic / library empty:** you may be on the wrong Google account; switch it from the account menu.
- **Keychain prompt denied:** sign in again and choose *Always Allow*.

## License

MIT
