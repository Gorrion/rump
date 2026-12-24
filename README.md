# Rump

**English** | [Русский](#russian)

> Headless-first music player for desktop Linux, Windows, and macOS in Rust with a compact egui desktop frontend.

![Rump desktop app](src/docs/screenshot.png)

*Rump playing Yandex Music's My Wave with playback controls, playlist, and live visualizer.*

---

<a id="english"></a>
## English

Rump is a headless-first Rust audio player for desktop Linux, with Windows and macOS builds. A display-free daemon (`rumpd`) owns decoding, audio output, the queue, providers, caching, FFT analysis, and external interfaces, while an optional compact `egui` frontend (`rump-ui`) mirrors its state over a local Unix socket (a loopback port file on Windows). Rump ports the practical feature set of `yaamp` — local playback, Yandex Music, radio, likes, playlists, lyrics, history, search, and caching — without Winamp `.wsz` skins or Winamp-style bitmap UI clones.

### Highlights

- **Local and streaming playback** — MP3, AAC/M4A, FLAC, OGG/Vorbis, and WAV; local files/directories plus Yandex Music.
- **Yandex Music** — search tree (artists, albums, songs, local results), My Wave, wave by song, radio stations, liked tracks, user playlists, like/dislike, playlist creation and adding tracks, timed/plain lyrics, and cover metadata.
- **Queue and history** — cursor-based queue, next/previous, repeat modes (`off`, `all`, `one`), persistent history, and local/remote search.
- **Visualizer** — real-time 64-band logarithmic spectrum, 128-point waveform, peak line, resizable panel, and optional lyrics overlay (timed LRC or plain text; Yandex timed lyrics, local `.lrc`/`.txt` sidecars and embedded tags).
- **10-band equalizer** — Winamp-style graphic EQ with preamp, 60 Hz–16 kHz bands at ±12 dB, presets (Flat, Rock, Pop, Jazz, Classical, Dance, Bass, Treble), bypass/reset, processed in the core and persisted in `settings.json`.
- **Minimal UI** — one compact window with hideable Controls, Playlist, Visualizer, and Equalizer widgets; window size and widget visibility are restored between runs.
- **Desktop integration** — StatusNotifierItem tray, MPRIS D-Bus service, in-app shortcuts, configurable X11 global hotkeys, optional always-on-top mode, and automatic user `.desktop` entry installation.
- **Automation** — Unix-socket NDJSON IPC, optional `yaamp`-compatible `127.0.0.1` HTTP API, a full CLI (`rump`), and a stdio MCP server (`rump-mcp`) with world-chart import into Yandex Music.
- **Headless-friendly** — `rump-core` and `rump-cli` have no GUI or display dependency; audio backends (ALSA on Linux, WinMM on Windows, CoreAudio on macOS) fall back to a realtime-paced Null output when unavailable.

### Architecture

```text
src/
  Cargo.toml
  crates/
    rump-core/   # headless engine: decode, audio, equalizer, queue, providers, cache,
                 # FFT tap, MPRIS, IPC, optional HTTP API
    rump-cli/    # `rumpd` daemon, `rump` CLI client, and `rump-mcp` MCP stdio server (no GUI)
    rump-ui/     # compact eframe/egui frontend: controls, playlist, visualizer, EQ, lyrics
  docs/
    screenshot.png
```

`rump-core` and `rump-cli` compile and run with `DISPLAY` and `WAYLAND_DISPLAY` unset. The UI never duplicates playback logic: it submits commands to `rumpd` and renders the daemon's state and event stream.

Core modules under `crates/rump-core/src`:

| Module | Responsibility |
| --- | --- |
| `audio/decoder.rs` | Symphonia decoding (MP3, AAC/M4A, FLAC, OGG/Vorbis, WAV) |
| `audio/output.rs`, `audio/alsa.rs`, `audio/winmm.rs`, `audio/coreaudio.rs` | `AudioOutput` trait; dynamic `dlopen` of `libasound.so.2` (Linux), WinMM `waveOut` (Windows), CoreAudio `AudioQueue` (macOS), plus realtime-paced Null fallback |
| `audio/worker.rs` | Audio thread: decode → equalizer → visualization analysis → PCM output; seek/pause/stop |
| `audio/equalizer.rs` | RBJ peaking biquad 10-band EQ DSP applied to decoded PCM |
| `audio/viz.rs` | 2048-point Hamming-windowed FFT (hop 1024), 64 log-spaced bands (40–16000 Hz), 128-point waveform, peak |
| `providers/` | `MusicProvider` trait; `LocalProvider` (files/dirs/lyrics/search) and Yandex Music provider |
| `cache.rs` | Remote stream cache under `$XDG_CACHE_HOME/rump/streams` with atomic `.part` → rename |
| `engine.rs` | Playback state machine, queue, repeat, history, events, radio/wave refill, browser login |
| `commands.rs` | Single dispatcher for all IPC and HTTP actions |
| `ipc.rs` | Newline-delimited JSON over a private Unix socket (0600) with event subscriptions |
| `http_api.rs` | Optional `127.0.0.1` HTTP API compatible with `yaamp`, plus a small control page |
| `mpris.rs` | MPRIS D-Bus service (`org.mpris.MediaPlayer2.rump`) |
| `settings.rs`, `paths.rs`, `history.rs` | XDG paths, persisted settings/history, private token storage |

### Requirements and build

Requires Rust (the toolchain is pinned by `rust-toolchain.toml`). Linux, Windows (MinGW target), and macOS builds are supported. On Linux, real audio output needs the runtime library `libasound.so.2`; ALSA headers are not required at build time. Windows uses WinMM and macOS links the system `AudioToolbox` framework, so no extra audio dependencies are needed there.

```sh
cargo build --workspace
# or an optimized build:
cargo build --release --workspace
```

### Running

```sh
# Headless daemon (no GUI, works without a display server)
./target/debug/rumpd
./target/debug/rumpd --null-audio             # paced Null output, no audio hardware
./target/debug/rumpd --http-port 8080         # enable the yaamp-compatible HTTP API
./target/debug/rumpd --audio-device default   # ALSA PCM device
./target/debug/rumpd --socket /tmp/rump.sock
./target/debug/rumpd --no-mpris               # disable the MPRIS D-Bus service

# Desktop UI (spawns a sibling/PATH rumpd when no daemon is reachable)
./target/debug/rump-ui
./target/debug/rump-ui --no-spawn --always-on-top
./target/debug/rump-ui --no-tray --no-global-hotkeys
```

`rumpd` options: `--socket PATH`, `--http-port PORT` (`0` picks an ephemeral port), `--audio-device DEVICE`, `--null-audio`, `--no-mpris`, and `--exit-with-parent` (used when spawned by the UI).

`rump-ui` options: `--socket PATH`, `--no-spawn`, `--always-on-top`, `--no-tray`, and `--no-global-hotkeys`.

Environment variables: `RUMP_SOCKET`, `RUMP_AUDIO_DEVICE`, `RUMP_AUDIO_NULL=1` (force Null output), `RUMP_YM_TOKEN` / `YANDEX_MUSIC_TOKEN` (Yandex token), `RUMP_LOGIN_BROWSER` (browser binary for login).

Audio backend selection: dynamic ALSA using `--audio-device` / `$RUMP_AUDIO_DEVICE` on Linux, WinMM on Windows, and CoreAudio on macOS; if the native backend is unavailable, or `--null-audio` / `RUMP_AUDIO_NULL=1` is set, playback falls back to a realtime-paced Null output so the queue, position, events, equalizer, and visualizer still work.

The UI reconnects automatically if the daemon restarts, shuts down a daemon it spawned when the UI exits, and leaves an independently started `rumpd` running. On startup `rump-ui` installs or updates the user desktop entry (`~/.local/share/applications/rump.desktop`).

### Desktop UI

`rump-ui` opens a single compact window (app id `rump`) with widgets stacked vertically and persisted visibility:

- **Toolbar** — app icon/name, connection LED, widget toggles (`Controls`, `EQ`, `Playlist`, `Viz`, `Lyrics`), and a settings icon that opens a separate window with interface language selection and the hotkey reference.
- **Controls** — LCD-style time and track readout with status, seek bar, previous/play-pause/stop/next, repeat mode, volume, Like/Dislike, Yandex connection indicator, and error/status notices. Like/Dislike are enabled only for Yandex tracks when Yandex is configured.
- **Playlist** — `Yandex` / `Local` service switch. The Yandex section provides login/logout, a filterable playlist picker (My Wave, Liked, recent song-seeded waves, user playlists), and refresh. Tabs:
  - **Queue** — click to play, `x` to remove, automatically follows the current track.
  - **Search** — expandable tree of artists (with albums), albums (with tracks), songs, and local results; click to play.
  - **History** — click an entry to replay it without replacing the current queue.
  - Right-clicking a song (Yandex) opens a context menu with **Add to the playlist** (choose an existing playlist or create a new one) and **Wave by the song**.
- **Visualizer** — 64 spectrum bars, waveform, peak line, and optional synchronized/plain lyrics overlay. Drag the divider above it to resize; double-click the divider to reset the height.
- **Equalizer** — `EQ ON/OFF`, preset selector, `RESET`, and vertical sliders for preamp (`PRE`) and ten bands (60, 170, 310, 600, 1K, 3K, 6K, 12K, 14K, 16K Hz).

Each widget can be hidden from the toolbar or its own `−` hide button; showing it grows the window height to fit, hiding it shrinks the window. Window size, widget visibility, selected playlist, recent waves, and the lyrics toggle are stored in `ui-state.json`.

### Keyboard shortcuts

In-app shortcuts work while the window is focused and no text field is active:

| Keys | Action |
| --- | --- |
| `Space` / `MediaPlayPause` | Play / pause |
| `N` / `MediaTrackNext` / `Ctrl+Right` | Next track |
| `P` / `MediaTrackPrevious` / `Ctrl+Left` | Previous track |
| `Left` / `Right` | Seek back / forward 5 seconds |
| `Up` / `Down` / media volume keys | Volume +5 / −5 |
| `S` / `MediaStop` | Stop |
| `R` | Cycle repeat mode |

Configurable global X11 hotkeys are enabled by default in `settings.json` under `hotkeys` (defaults: `Ctrl+Alt+Space`, `Ctrl+Alt+Right`, `Ctrl+Alt+Left`, `Ctrl+Alt+S`, `Ctrl+Alt+R`, `Ctrl+Alt+Up`, `Ctrl+Alt+Down`, `Ctrl+Alt+Shift+Right`, `Ctrl+Alt+Shift+Left`). Combos accept `Ctrl`, `Alt`, `Shift`, `Super`, key names, `F1`–`F35`, media keys, or single characters. Invalid or already-taken bindings are logged and skipped. On Wayland, X11 grabs only reach XWayland windows, so use in-app shortcuts or desktop keybindings there. Disable global grabs with `--no-global-hotkeys` or `hotkeys.enabled: false`.

### Tray and MPRIS

With a StatusNotifier host available, the tray icon shows a now-playing tooltip and a dynamic play/pause icon. Left-click toggles the window, middle-click toggles playback, and scrolling changes volume. The menu includes Play/Pause, Previous, Next, Stop, Like, Dislike, position, Seek backward/forward 10 s, Seek to, Repeat, Volume ±5%, Show/Hide Window, and Quit Rump. Use `--no-tray` if no host is available.

`rumpd` registers `org.mpris.MediaPlayer2.rump` on the session bus, exposing playback status, loop status, metadata (track id, title, artists, album, length, art URL), volume, position, and controls for play/pause/stop/next/previous/seek/set-position. `Quit`, `OpenUri`, `TrackList`, and `Playlists` are not implemented. Disable MPRIS with `--no-mpris`.

### Yandex Music authentication

- **Browser login (recommended)** — click **Login** in the UI or run `rump auth login`. Rump launches a Chromium-family browser (`google-chrome`, `chromium`, `brave-browser`, `microsoft-edge`, `vivaldi`, or `yandex-browser`; `/Applications` app bundles on macOS; override with `RUMP_LOGIN_BROWSER`) using a private profile under `$XDG_CONFIG_HOME/rump/browser-login-profile` (`0700`). After sign-in, the `#access_token=...` redirect is captured automatically, the token is saved atomically to the private token file (`0600`), and the provider reloads. The UI shows **Waiting for browser sign-in...** with a **Cancel** button while waiting.
- **Paste / manual fallback** — use **Paste** in the UI or `rump auth set` with a `music.yandex.ru` redirect URL containing `#access_token=...` or a raw token. `rump auth set` reads stdin when no argument is given, avoiding shell history.

Token resolution order:

1. `RUMP_YM_TOKEN`
2. `YANDEX_MUSIC_TOKEN`
3. `$XDG_CONFIG_HOME/rump/token` (default `~/.config/rump/token`)

Tokens are never logged and are not included in `auth status` output, which reports only whether a token is configured and its source. Use **Log out** or `rump auth clear` before signing in with another account; clearing removes the token file but does not affect environment variables.

### CLI

All commands accept `--socket PATH` and `--json`, and honor `RUMP_SOCKET`.

```sh
rump status
rump play ~/Music/album/
rump play                       # resume the current queue
rump pause | rump toggle | rump next | rump prev | rump stop
rump seek 1:30                  # also accepts 90, 2.5s, 1500ms
rump volume 70
rump repeat one                 # off | all | one | toggle
rump queue
rump play-index 3
rump remove 2
rump search "some track" --limit 10
rump mywave
rump liked
rump radio user:onyourwave
rump artist <id>
rump album <id>
rump playlist <uid> <kind>
rump like | rump dislike
rump history | rump clear-history
rump stations | rump playlists | rump artists | rump albums
rump auth login
rump auth set                   # reads token or redirect URL from stdin
rump auth status | rump auth clear
```

### MCP server (`rump-mcp`)

`rump-mcp` is a stdio Model Context Protocol server (newline-delimited JSON-RPC 2.0) that lets AI agent harnesses (Claude Code, Codex, Qoder, etc.) control a running `rumpd` through the existing IPC socket. It has no GUI dependencies and shares the same dispatcher as the CLI and HTTP API. MCP access is opt-in: enable **Settings → MCP → Enable MCP** (or `"mcp": {"enabled": true}` in `settings.json`); while disabled, `rump-mcp` tool calls return an error until the setting is turned on.

```sh
rump-mcp                             # default socket or $RUMP_SOCKET
rump-mcp --socket /tmp/rump.sock
```

Example MCP client configuration:

```json
{
  "mcpServers": {
    "rump": {
      "command": "rump-mcp",
      "env": { "RUMP_SOCKET": "/run/user/1000/rump/rumpd.sock" }
    }
  }
}
```

Playback tools: `get_status`, `get_queue`, `get_history`, `search`, `play_query` (searches Yandex Music — or local files when Yandex is not configured — and plays the top matches for requests such as "play some christmas music"), `play`, `pause`, `toggle`, `stop`, `next`, `previous`, `seek`, `set_volume`, `set_repeat`, `set_shuffle`, `play_queue_index`, `remove_queue_index`, `like_current`, `dislike_current`, and `yandex_chart` (native Yandex chart `world` or `russia`).

World chart tools:

- `list_chart_sources` — supported external chart providers, regions, and limits.
- `get_chart` — fetch a chart song list without touching the queue. Sources: `apple` (official Apple Music Top Songs RSS for a two-letter storefront code such as `us`, `gb`, `de`, `ru`, `jp`; default `us`) and `deezer` (public global top tracks). `limit` is 1–100 (default 25). Spotify has no public charts API (charts.spotify.com is client-rendered and needs authenticated internal endpoints), so Apple Music and Deezer are used instead.
- `import_chart` — fetch a chart, resolve every song in the Yandex Music catalog, and add the chart to the queue. `mode` is `append` (default), `load` (replace the queue without playing), or `play` (replace and start playback). Songs that cannot be found in Yandex Music stay in the queue as disabled placeholders in chart order and are skipped during playback. Returns `matched` tracks and `unresolved` songs; matching is conservative, deduplicated, and runs up to 4 searches concurrently, so a few unmatchable entries never fail the whole import.
- `queue_song_list` — resolve an arbitrary song list (for example one copied from a Spotify chart) in Yandex Music and apply it with the same `mode` values; unmatched songs are kept as disabled placeholders. `songs` accepts objects `{"title": "...", "artist": "..."}` or strings `"Artist - Title"`.

Matching normalizes case, Latin accents, and Cyrillic `ё`, strips bracketed suffixes, ignores noise tokens such as `Remastered` or `feat`, and rejects candidates with a clearly different title or artist. Importing charts requires Yandex Music authentication.

### IPC protocol

Socket: `$XDG_RUNTIME_DIR/rump/rumpd.sock` (falls back to `/tmp/rump-<uid>/rumpd.sock`); override with `--socket` / `RUMP_SOCKET`. The socket is created with mode `0600`.

Request (one JSON object per line):

```json
{"id": 1, "action": "play", "params": {"paths": ["/music/song.flac"]}}
```

Response:

```json
{"id": 1, "ok": true, "data": {...}}
{"id": 1, "ok": false, "error": "..."}
```

Supported actions include: `ping`, `state`/`status`, `queue`, `history`, `clear_history`, `viz`, `play`, `play_paths`, `pause`, `toggle`/`playpause`, `stop`, `next`, `prev`/`previous`, `seek`, `volume`, `repeat`, `equalizer`/`eq`, `play_tracks`, `queue_play`, `queue_remove`, `queue_append`/`append_tracks`, `search`, `liked`/`myloved`, `mywave`, `wave`, `radio`/`station`, `artist`/`setArtist`, `album`/`setAlbum`, `artist_albums`, `album_tracks`, `playlist`/`setPlaylist`, `playlists`, `playlist_add_track`/`add_to_playlist`, `playlist_create`/`create_playlist`, `artists`, `albums`, `stations`, `like`/`setLike`, `dislike`/`setDislike`, `lyrics`, `auth_set`, `auth_clear`, `auth_status`, `auth_login_start`/`auth_login`, `auth_login_status`, `auth_login_cancel`, `mcp_enabled`/`mcp_status`, `play_query`, `chart_sources`, `chart_fetch`, `chart_import`, `queue_song_list`, and `subscribe`.

`subscribe` returns an `ok` response and then streams events on the same connection: initial `state`, `queue`, `history`, and `viz` snapshots, followed by updates (`state`, `queue`, `history`, `viz` at roughly 25 Hz) and `message` notifications. Unknown actions return an error response, never crash the daemon.

### HTTP API

Enabled with `rumpd --http-port <PORT>` or `settings.json` (`http.enabled` / `http.port`). It binds to `127.0.0.1` only; port `0` selects an ephemeral port (logged at startup).

Routes: `/`, `/status`, `/state`, `/api/state`, `/api/queue`, `/playlist`, `/queue`, `/api/viz`, `/api/history`, `/next`, `/prev`, `/play`, `/pause`, `/playpause`, `/toggle`, `/stop`, `/volume?value=0..100`, `/seek?ms=N`, `/repeat?mode=off|all|one|toggle`, `/mywave`, `/myloved`, `/search?query=...`, `/setArtist?id=...`, `/setAlbum?id=...`, `/setPlaylist?uid=...&kind=...`, `/radio?id=...`, `/wave?track_id=...`, `/like`, `/dislike`, and `POST /api/action` with `{"action": "...", "params": {...}}`.

Responses use the `yaamp` envelope `{"success": bool, "message"?: string, "error"?: string, ...}`. `/play` and `/pause` are explicit actions; `/toggle` and `/playpause` toggle. Invalid parameters return `400`; provider/internal failures return `500`.

### Configuration and data

- `$XDG_CONFIG_HOME/rump/settings.json` — volume, `music_dirs`, `audio_device`, `http.{enabled,port}`, `mcp.enabled`, `hotkeys.*`, `equalizer.{enabled,preamp_db,bands}`
- `$XDG_CONFIG_HOME/rump/ui-state.json` — window size, widget visibility, last selected playlist, recent waves, lyrics toggle
- `$XDG_CONFIG_HOME/rump/history.json` — play history
- `$XDG_CONFIG_HOME/rump/token` — Yandex Music token (`0600`)
- `$XDG_CONFIG_HOME/rump/browser-login-profile/` — private browser profile used during login (`0700`)
- `$XDG_CACHE_HOME/rump/streams/` — cached remote track downloads (atomic `.part` write then rename)
- `$XDG_RUNTIME_DIR/rump/rumpd.sock` — IPC socket (`0600`, removed on clean shutdown)

On Windows these live under `%APPDATA%\Rump` and `%LOCALAPPDATA%\Rump` (IPC via `rumpd.port` in the temp directory); on macOS under `~/Library/Application Support/Rump` and `~/Library/Caches/Rump` (IPC socket at `/tmp/rump-<uid>/rumpd.sock` or the system temp directory).

### Visualization pipeline

The audio worker pushes decoded PCM through the equalizer, then updates a circular analysis window. Every 1024 samples it computes a 2048-point Hamming-windowed FFT, maps magnitudes into 64 logarithmic bands (40–16000 Hz), derives a 128-point waveform and peak, and publishes the frame through the engine's throttled `viz` event. `rump-ui` renders directly from those events; the same snapshot is exposed through IPC (`viz`) and HTTP (`/api/viz`).

### Testing

```sh
cargo test --workspace
cargo check -p rump-core -p rump-cli
cargo check -p rump-ui
# Headless check with no display server:
env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p rump-core
```

Integration tests (`crates/rump-core/tests/playback_ipc_http.rs`) exercise the engine end-to-end with the Null output: local playback, waveform/FFT data, history, IPC roundtrip and event subscription, and HTTP compatibility endpoints. Unit tests cover equalizer DSP and presets, MPRIS property/seek mapping, token storage, settings persistence, CLI formatting, and UI state.

Manual UI smoke test on a headless X server:

```sh
Xvfb :99 -screen 0 1280x1024x24 &
DISPLAY=:99 RUMP_AUDIO_NULL=1 ./target/debug/rumpd --http-port 18080 &
DISPLAY=:99 ./target/debug/rump-ui --no-spawn
```

### Packaging and releases

Build all release assets (Linux `.deb`, `.rpm`, `.tar.gz`, `.AppImage`; Windows portable `.zip` and NSIS `-setup.exe`; macOS `.zip` and `.dmg` containing `Rump.app`):

```sh
./packaging/build-all.sh
```

`build-all.sh` builds Linux and Windows assets on Linux; on macOS it runs the macOS builder.

Individual builders: `./packaging/linux/build-linux.sh`, `./packaging/windows/build-windows.sh`, and `./packaging/macos/build-macos.sh` (set `SKIP_BUILD=1` to reuse existing release binaries, or `DIST_DIR` to change the output directory). The macOS builder must run on macOS (it uses `lipo`, `sips`, `iconutil`, `codesign`, `hdiutil`); it defaults to the host architecture and produces `Rump-<version>-macos-<arch>.{zip,dmg}`, or a universal build when `MACOS_TARGETS="aarch64-apple-darwin x86_64-apple-darwin"`. It ad-hoc signs the bundle unless `CODESIGN_IDENTITY` is set, and bundles `rump-ui`, `rumpd`, `rump`, and `rump-mcp` inside `Rump.app/Contents/MacOS`. Artifacts are written to `dist/`. Pushing a `v*` tag triggers `.github/workflows/release.yml`, which builds the same assets on Ubuntu (Linux, Windows) and macOS runners and attaches them to a GitHub Release.

### Linux notes and limitations

- Wayland compositors intentionally ignore client-requested window positions; tile or stack the window with compositor rules using app id `rump`. `--always-on-top` works where the compositor supports it.
- Global hotkeys use X11 key grabs and are skipped when `DISPLAY` is unset; on Wayland they only reach XWayland windows.
- The tray uses the freedesktop StatusNotifierItem D-Bus protocol and disappears gracefully when no host is available.
- MPRIS does not implement `Quit`, `OpenUri`, `TrackList`, or `Playlists`; it focuses on playback control and now-playing metadata.
- No Winamp `.wsz` skin support or Winamp-style UI clones. No Milkdrop/plugin visualizations, Discord Rich Presence, TouchBar, or updater.
- Remote streams are cached by URL digest on disk; partial-range streaming is not implemented. Streams for Yandex Music are resolved for the configured account and cached locally.
- Playback truth stays in the core; the UI mirrors snapshots and events. Queue selection in the UI is interaction-only.

### macOS notes

- Audio uses CoreAudio `AudioQueue` via the system `AudioToolbox` framework; the `--audio-device` value is currently ignored and the default output device is used.
- The tray, X11 global hotkeys, MPRIS, and `.desktop` integration are Linux-only; on macOS those are disabled and the window works as a regular app with in-app shortcuts.
- The app bundle is ad-hoc signed unless `CODESIGN_IDENTITY` is provided, so macOS Gatekeeper may require right-click → **Open** on first launch (or clearing the quarantine attribute).
- Config and cache live in `~/Library/Application Support/Rump` and `~/Library/Caches/Rump`.

---

<a id="russian"></a>
## Русский

Rump — это headless-first аудиоплеер на Rust для настольных Linux, Windows и macOS. Демон без графической зависимости (`rumpd`) отвечает за декодирование, звуковой вывод, очередь, провайдеров, кеширование, FFT-анализ и внешние интерфейсы, а опциональный компактный фронтенд на `egui` (`rump-ui`) отражает его состояние через локальный Unix-сокет (на Windows — через файл с loopback-портом). Rump переносит практичную функциональность `yaamp` — локальное воспроизведение, Yandex Music, радио, лайки, плейлисты, тексты песен, историю, поиск и кеширование — без скинов Winamp `.wsz` и клонов растрового интерфейса Winamp.

### Возможности

- **Локальное воспроизведение и стриминг** — MP3, AAC/M4A, FLAC, OGG/Vorbis и WAV; локальные файлы и каталоги, а также Yandex Music.
- **Yandex Music** — дерево поиска (исполнители, альбомы, треки, локальные результаты), «Моя волна», волна по треку, радиостанции, любимые треки, пользовательские плейлисты, лайки/дизлайки, создание плейлистов и добавление треков, синхронизированные и обычные тексты песен, метаданные обложек.
- **Очередь и история** — курсорная очередь, переходы вперёд/назад, режимы повтора (`off`, `all`, `one`), сохраняемая история, локальный и удалённый поиск.
- **Визуализация** — 64 полосы логарифмического спектра в реальном времени, 128-точечная форма волны, линия пика, панель изменяемой высоты и опциональный оверлей текста песни (LRC с таймингами или обычный текст; тайминги Yandex, локальные `.lrc`/`.txt` и встроенные теги).
- **10-полосный эквалайзер** — графический эквалайзер в стиле Winamp: предусилитель, полосы 60 Гц–16 кГц с диапазоном ±12 дБ, пресеты (Flat, Rock, Pop, Jazz, Classical, Dance, Bass, Treble), bypass/сброс; обработка выполняется в ядре и сохраняется в `settings.json`.
- **Минималистичный интерфейс** — одно компактное окно со скрываемыми виджетами Controls, Playlist, Visualizer и Equalizer; размер окна и видимость виджетов сохраняются между запусками.
- **Интеграция с рабочим столом** — трей StatusNotifierItem, сервис MPRIS D-Bus, горячие клавиши внутри окна, настраиваемые глобальные X11-хоткеи, режим «поверх всех окон» и автоматическая установка пользовательского `.desktop`-файла.
- **Автоматизация** — IPC через Unix-сокет в формате NDJSON, опциональный HTTP API на `127.0.0.1`, совместимый с `yaamp`, полноценный CLI (`rump`) и stdio MCP-сервер (`rump-mcp`) с импортом мировых чартов в Yandex Music.
- **Работа без дисплея** — `rump-core` и `rump-cli` не зависят от GUI; аудиобэкенды (ALSA в Linux, WinMM в Windows, CoreAudio в macOS) при недоступности переключаются на Null-выход с реальным темпом воспроизведения.

### Архитектура

```text
src/
  Cargo.toml
  crates/
    rump-core/   # headless-ядро: декодер, аудио, эквалайзер, очередь, провайдеры, кеш,
                 # FFT-анализ, MPRIS, IPC, опциональный HTTP API
    rump-cli/    # демон `rumpd`, CLI-клиент `rump` и stdio MCP-сервер `rump-mcp` (без GUI)
    rump-ui/     # компактный фронтенд eframe/egui: управление, плейлист, визуализация, EQ, тексты
  docs/
    screenshot.png
```

`rump-core` и `rump-cli` собираются и работают без переменных `DISPLAY` и `WAYLAND_DISPLAY`. UI не дублирует логику воспроизведения: он отправляет команды в `rumpd` и отображает состояние и поток событий демона.

Основные модули в `crates/rump-core/src`:

| Модуль | Назначение |
| --- | --- |
| `audio/decoder.rs` | Декодирование Symphonia (MP3, AAC/M4A, FLAC, OGG/Vorbis, WAV) |
| `audio/output.rs`, `audio/alsa.rs`, `audio/winmm.rs`, `audio/coreaudio.rs` | Трейт `AudioOutput`; динамическая загрузка `libasound.so.2` через `dlopen` (Linux), WinMM `waveOut` (Windows), CoreAudio `AudioQueue` (macOS) и Null-выход с реальным темпом времени |
| `audio/worker.rs` | Аудиопоток: декодирование → эквалайзер → анализ визуализации → PCM-вывод; seek/pause/stop |
| `audio/equalizer.rs` | DSP 10-полосного эквалайзера на пиковых биквадрах RBJ для декодированного PCM |
| `audio/viz.rs` | 2048-точечный FFT с окном Хэмминга (шаг 1024), 64 логарифмические полосы (40–16000 Гц), 128-точечная форма волны, пик |
| `providers/` | Трейт `MusicProvider`; `LocalProvider` (файлы/каталоги/тексты/поиск) и провайдер Yandex Music |
| `cache.rs` | Кеш удалённых потоков в `$XDG_CACHE_HOME/rump/streams` с атомарной записью `.part` → rename |
| `engine.rs` | Состояние воспроизведения, очередь, повтор, история, события, пополнение радио/волны, вход через браузер |
| `commands.rs` | Единый диспетчер всех IPC- и HTTP-действий |
| `ipc.rs` | JSON, по одному объекту на строку, через приватный Unix-сокет (0600), с подпиской на события |
| `http_api.rs` | Опциональный HTTP API на `127.0.0.1`, совместимый с `yaamp`, и небольшая страница управления |
| `mpris.rs` | Сервис MPRIS D-Bus (`org.mpris.MediaPlayer2.rump`) |
| `settings.rs`, `paths.rs`, `history.rs` | XDG-пути, сохранение настроек и истории, приватное хранение токена |

### Требования и сборка

Требуется Rust (версия инструментария закреплена в `rust-toolchain.toml`). Поддерживаются сборки под Linux, Windows (цель MinGW) и macOS. В Linux для реального звука нужна библиотека `libasound.so.2` во время выполнения; заголовки ALSA для сборки не требуются. В Windows используется WinMM, в macOS подключается системный фреймворк `AudioToolbox`, поэтому дополнительных аудиозависимостей нет.

```sh
cargo build --workspace
# или оптимизированная сборка:
cargo build --release --workspace
```

### Запуск

```sh
# Headless-демон (без GUI, работает без сервера отображения)
./target/debug/rumpd
./target/debug/rumpd --null-audio             # Null-выход с реальным темпом, без звукового оборудования
./target/debug/rumpd --http-port 8080         # включить HTTP API, совместимый с yaamp
./target/debug/rumpd --audio-device default   # ALSA PCM-устройство
./target/debug/rumpd --socket /tmp/rump.sock
./target/debug/rumpd --no-mpris               # отключить сервис MPRIS D-Bus

# Настольный UI (запускает соседний rumpd или rumpd из PATH, если демон недоступен)
./target/debug/rump-ui
./target/debug/rump-ui --no-spawn --always-on-top
./target/debug/rump-ui --no-tray --no-global-hotkeys
```

Параметры `rumpd`: `--socket PATH`, `--http-port PORT` (`0` выбирает свободный порт), `--audio-device DEVICE`, `--null-audio`, `--no-mpris` и `--exit-with-parent` (используется при запуске из UI).

Параметры `rump-ui`: `--socket PATH`, `--no-spawn`, `--always-on-top`, `--no-tray` и `--no-global-hotkeys`.

Переменные окружения: `RUMP_SOCKET`, `RUMP_AUDIO_DEVICE`, `RUMP_AUDIO_NULL=1` (принудительный Null-выход), `RUMP_YM_TOKEN` / `YANDEX_MUSIC_TOKEN` (токен Yandex), `RUMP_LOGIN_BROWSER` (браузер для входа).

Выбор аудиовыхода: динамический ALSA с использованием `--audio-device` / `$RUMP_AUDIO_DEVICE` в Linux, WinMM в Windows и CoreAudio в macOS; если нативный бэкенд недоступен или задан `--null-audio` / `RUMP_AUDIO_NULL=1`, воспроизведение переключается на Null-выход с реальным темпом, поэтому очередь, позиция, события, эквалайзер и визуализация продолжают работать.

UI автоматически переподключается при перезапуске демона, завершает запущенный им `rumpd` при выходе и оставляет работать `rumpd`, запущенный отдельно. При старте `rump-ui` устанавливает или обновляет пользовательский `.desktop`-файл (`~/.local/share/applications/rump.desktop`).

### Настольный интерфейс

`rump-ui` открывает одно компактное окно (app id `rump`) с вертикально расположенными виджетами, видимость которых сохраняется:

- **Панель инструментов** — иконка и название приложения, индикатор подключения, переключатели виджетов (`Controls`, `EQ`, `Playlist`, `Viz`, `Lyrics`) и иконка настроек, открывающая отдельное окно с выбором языка интерфейса и списком горячих клавиш.
- **Controls (управление)** — LCD-индикатор времени и трека со статусом, полоса перемотки, кнопки «предыдущий / плей-пауза / стоп / следующий», режим повтора, громкость, Like/Dislike, индикатор подключения Yandex и сообщения об ошибках/статусе. Like/Dislike доступны только для треков Yandex при настроенном аккаунте.
- **Playlist (плейлист)** — переключатель сервисов `Yandex` / `Local`. В разделе Yandex есть вход/выход, фильтруемый выбор плейлиста («Моя волна», «Мне нравится», недавние волны по трекам, пользовательские плейлисты) и обновление списка. Вкладки:
  - **Queue** — клик запускает трек, `x` удаляет его из очереди; список автоматически следит за текущим треком.
  - **Search** — раскрывающееся дерево исполнителей (с альбомами), альбомов (с треками), песен и локальных результатов; клик запускает воспроизведение.
  - **History** — клик по записи воспроизводит трек заново, не заменяя текущую очередь.
  - Контекстное меню по правому клику на треке Yandex содержит пункты **Add to the playlist** (выбрать существующий плейлист или создать новый) и **Wave by the song**.
- **Visualizer (визуализация)** — 64 полосы спектра, форма волны, линия пика и опциональный оверлей текста песни (синхронизированный по времени или обычный). Перетаскивайте разделитель над панелью, чтобы менять высоту; двойной клик сбрасывает высоту.
- **Equalizer (эквалайзер)** — переключатель `EQ ON/OFF`, выбор пресета, кнопка `RESET` и вертикальные ползунки предусилителя (`PRE`) и десяти полос (60, 170, 310, 600, 1K, 3K, 6K, 12K, 14K, 16K Гц).

Каждый виджет можно скрыть через панель инструментов или его кнопку `−`; при показе высота окна увеличивается, при скрытии — уменьшается. Размер окна, видимость виджетов, выбранный плейлист, недавние волны и включение текстов сохраняются в `ui-state.json`.

### Горячие клавиши

Горячие клавиши внутри приложения работают, когда окно в фокусе и не редактируется текстовое поле:

| Клавиши | Действие |
| --- | --- |
| `Space` / `MediaPlayPause` | Воспроизведение / пауза |
| `N` / `MediaTrackNext` / `Ctrl+Right` | Следующий трек |
| `P` / `MediaTrackPrevious` / `Ctrl+Left` | Предыдущий трек |
| `Left` / `Right` | Перемотка назад / вперёд на 5 секунд |
| `Up` / `Down` / медиа-клавиши громкости | Громкость +5 / −5 |
| `S` / `MediaStop` | Стоп |
| `R` | Переключение режима повтора |

Настраиваемые глобальные X11-хоткеи включены по умолчанию в `settings.json` в разделе `hotkeys` (по умолчанию: `Ctrl+Alt+Space`, `Ctrl+Alt+Right`, `Ctrl+Alt+Left`, `Ctrl+Alt+S`, `Ctrl+Alt+R`, `Ctrl+Alt+Up`, `Ctrl+Alt+Down`, `Ctrl+Alt+Shift+Right`, `Ctrl+Alt+Shift+Left`). Комбинации поддерживают `Ctrl`, `Alt`, `Shift`, `Super`, названия клавиш, `F1`–`F35`, медиа-клавиши и отдельные символы. Некорректные или уже занятые комбинации пропускаются с записью в лог. В Wayland X11-перехват работает только для окон XWayland, поэтому там используйте встроенные горячие клавиши или привязки рабочего стола. Отключить глобальный перехват можно через `--no-global-hotkeys` или `hotkeys.enabled: false`.

### Трей и MPRIS

При наличии StatusNotifier-хоста иконка в трее показывает всплывающую подсказку с текущим треком и динамическую иконку play/pause. Левый клик скрывает/показывает окно, средний клик переключает воспроизведение, прокрутка меняет громкость. В меню есть Play/Pause, Previous, Next, Stop, Like, Dislike, позиция, перемотка на ±10 с, подменю Seek to, Repeat, громкость ±5%, Show/Hide Window и Quit Rump. Если хоста нет, используйте `--no-tray`.

`rumpd` регистрирует в сессионной шине `org.mpris.MediaPlayer2.rump`, предоставляя статус воспроизведения, режим повтора, метаданные (id трека, название, исполнители, альбом, длительность, URL обложки), громкость, позицию и управление play/pause/stop/next/previous/seek/set-position. `Quit`, `OpenUri`, `TrackList` и `Playlists` не реализованы. Отключить MPRIS можно через `--no-mpris`.

### Авторизация в Yandex Music

- **Вход через браузер (рекомендуется)** — нажмите **Login** в UI или выполните `rump auth login`. Rump запускает браузер на движке Chromium (`google-chrome`, `chromium`, `brave-browser`, `microsoft-edge`, `vivaldi` или `yandex-browser`; в macOS — приложения из `/Applications`; переопределяется через `RUMP_LOGIN_BROWSER`) с приватным профилем в `$XDG_CONFIG_HOME/rump/browser-login-profile` (`0700`). После входа редирект с `#access_token=...` перехватывается автоматически, токен атомарно сохраняется в приватный файл (`0600`), а провайдер перезагружается. Во время ожидания UI показывает **Waiting for browser sign-in...** и кнопку **Cancel**.
- **Ручной ввод / запасной вариант** — кнопка **Paste** в UI или команда `rump auth set` с редирект-ссылкой `music.yandex.ru`, содержащей `#access_token=...`, либо с самим токеном. Если аргумент не указан, `rump auth set` читает токен из stdin, чтобы он не попал в историю shell.

Порядок получения токена:

1. `RUMP_YM_TOKEN`
2. `YANDEX_MUSIC_TOKEN`
3. `$XDG_CONFIG_HOME/rump/token` (по умолчанию `~/.config/rump/token`)

Токены никогда не пишутся в лог и не выводятся в `auth status`; команда показывает только, настроен ли токен и из какого он источника. Перед входом в другой аккаунт используйте **Log out** или `rump auth clear`; очистка удаляет файл токена, но не затрагивает переменные окружения.

### CLI

Все команды поддерживают `--socket PATH` и `--json`, а также учитывают `RUMP_SOCKET`.

```sh
rump status
rump play ~/Music/album/
rump play                       # продолжить текущую очередь
rump pause | rump toggle | rump next | rump prev | rump stop
rump seek 1:30                  # также принимает 90, 2.5s, 1500ms
rump volume 70
rump repeat one                 # off | all | one | toggle
rump queue
rump play-index 3
rump remove 2
rump search "some track" --limit 10
rump mywave
rump liked
rump radio user:onyourwave
rump artist <id>
rump album <id>
rump playlist <uid> <kind>
rump like | rump dislike
rump history | rump clear-history
rump stations | rump playlists | rump artists | rump albums
rump auth login
rump auth set                   # читает токен или редирект-ссылку из stdin
rump auth status | rump auth clear
```

### MCP-сервер (`rump-mcp`)

`rump-mcp` — stdio-сервер Model Context Protocol (JSON-RPC 2.0, по одному сообщению на строку), позволяющий ИИ-агентам (Claude Code, Codex, Qoder и другим) управлять запущенным `rumpd` через существующий IPC-сокет. Он не зависит от GUI и использует тот же диспетчер команд, что CLI и HTTP API. Доступ по MCP включается явно: **Настройки → MCP → Включить MCP** (или `"mcp": {"enabled": true}` в `settings.json`); пока он выключен, вызовы инструментов `rump-mcp` возвращают ошибку.

```sh
rump-mcp                             # сокет по умолчанию или $RUMP_SOCKET
rump-mcp --socket /tmp/rump.sock
```

Пример конфигурации MCP-клиента:

```json
{
  "mcpServers": {
    "rump": {
      "command": "rump-mcp",
      "env": { "RUMP_SOCKET": "/run/user/1000/rump/rumpd.sock" }
    }
  }
}
```

Инструменты управления воспроизведением: `get_status`, `get_queue`, `get_history`, `search`, `play_query` (ищет в Yandex Music — или в локальных файлах, если Yandex не настроен — и запускает лучшие совпадения по запросу вроде «включи рождественскую музыку»), `play`, `pause`, `toggle`, `stop`, `next`, `previous`, `seek`, `set_volume`, `set_repeat`, `set_shuffle`, `play_queue_index`, `remove_queue_index`, `like_current`, `dislike_current` и `yandex_chart` (нативный чарт Yandex `world` или `russia`).

Инструменты мировых чартов:

- `list_chart_sources` — доступные внешние источники чартов, регионы и лимиты.
- `get_chart` — получить список песен чарта, не изменяя очередь. Источники: `apple` (официальный RSS Apple Music Top Songs для двухбуквенного кода страны: `us`, `gb`, `de`, `ru`, `jp`; по умолчанию `us`) и `deezer` (публичный глобальный топ). `limit` — от 1 до 100 (по умолчанию 25). У Spotify нет публичного API чартов (charts.spotify.com рендерится на клиенте и требует внутренних эндпоинтов с авторизацией), поэтому используются Apple Music и Deezer.
- `import_chart` — получить чарт, найти каждую песню в каталоге Yandex Music и добавить чарт в очередь. `mode`: `append` (по умолчанию), `load` (заменить очередь без запуска) или `play` (заменить очередь и запустить). Не найденные в Yandex Music песни остаются в очереди как отключённые заглушки в порядке чарта и пропускаются при воспроизведении. Возвращает `matched` и `unresolved`; сопоставление консервативное, с дедупликацией и до 4 параллельных поисков, поэтому отдельные ненайденные песни не срывают весь импорт.
- `queue_song_list` — найти произвольный список песен (например, скопированный из чарта Spotify) в Yandex Music и применить его с теми же значениями `mode`; ненайденные песни сохраняются как отключённые заглушки. `songs` принимает объекты `{"title": "...", "artist": "..."}` или строки `"Исполнитель - Название"`.

Сопоставление нормализует регистр, латинские акценты и `ё`, убирает текст в скобках, игнорирует шумовые слова вроде `Remastered` и `feat` и отклоняет кандидатов с явно другим названием или исполнителем. Для импорта чартов нужна авторизация в Yandex Music.

### Протокол IPC

Сокет: `$XDG_RUNTIME_DIR/rump/rumpd.sock` (или `/tmp/rump-<uid>/rumpd.sock`, если переменная не задана); переопределяется через `--socket` / `RUMP_SOCKET`. Сокет создаётся с правами `0600`.

Запрос (один JSON-объект на строку):

```json
{"id": 1, "action": "play", "params": {"paths": ["/music/song.flac"]}}
```

Ответ:

```json
{"id": 1, "ok": true, "data": {...}}
{"id": 1, "ok": false, "error": "..."}
```

Поддерживаемые действия: `ping`, `state`/`status`, `queue`, `history`, `clear_history`, `viz`, `play`, `play_paths`, `pause`, `toggle`/`playpause`, `stop`, `next`, `prev`/`previous`, `seek`, `volume`, `repeat`, `equalizer`/`eq`, `play_tracks`, `queue_play`, `queue_remove`, `queue_append`/`append_tracks`, `search`, `liked`/`myloved`, `mywave`, `wave`, `radio`/`station`, `artist`/`setArtist`, `album`/`setAlbum`, `artist_albums`, `album_tracks`, `playlist`/`setPlaylist`, `playlists`, `playlist_add_track`/`add_to_playlist`, `playlist_create`/`create_playlist`, `artists`, `albums`, `stations`, `like`/`setLike`, `dislike`/`setDislike`, `lyrics`, `auth_set`, `auth_clear`, `auth_status`, `auth_login_start`/`auth_login`, `auth_login_status`, `auth_login_cancel`, `mcp_enabled`/`mcp_status`, `play_query`, `chart_sources`, `chart_fetch`, `chart_import`, `queue_song_list` и `subscribe`.

`subscribe` возвращает ответ `ok`, после чего передаёт события по тому же соединению: начальные снимки `state`, `queue`, `history`, `viz`, затем обновления (`state`, `queue`, `history`, `viz` примерно с частотой 25 Гц) и уведомления `message`. Неизвестное действие возвращает ошибку и не приводит к падению демона.

### HTTP API

Включается через `rumpd --http-port <PORT>` или `settings.json` (`http.enabled` / `http.port`). Слушает только `127.0.0.1`; порт `0` выбирает свободный порт (записывается в лог при старте).

Маршруты: `/`, `/status`, `/state`, `/api/state`, `/api/queue`, `/playlist`, `/queue`, `/api/viz`, `/api/history`, `/next`, `/prev`, `/play`, `/pause`, `/playpause`, `/toggle`, `/stop`, `/volume?value=0..100`, `/seek?ms=N`, `/repeat?mode=off|all|one|toggle`, `/mywave`, `/myloved`, `/search?query=...`, `/setArtist?id=...`, `/setAlbum?id=...`, `/setPlaylist?uid=...&kind=...`, `/radio?id=...`, `/wave?track_id=...`, `/like`, `/dislike` и `POST /api/action` с телом `{"action": "...", "params": {...}}`.

Ответы используют конверт `yaamp` `{"success": bool, "message"?: string, "error"?: string, ...}`. `/play` и `/pause` выполняют явные действия, `/toggle` и `/playpause` переключают состояние. При неверных параметрах возвращается `400`, при ошибках провайдера/внутренних ошибках — `500`.

### Конфигурация и данные

- `$XDG_CONFIG_HOME/rump/settings.json` — громкость, `music_dirs`, `audio_device`, `http.{enabled,port}`, `mcp.enabled`, `hotkeys.*`, `equalizer.{enabled,preamp_db,bands}`
- `$XDG_CONFIG_HOME/rump/ui-state.json` — размер окна, видимость виджетов, выбранный плейлист, недавние волны, показ текстов
- `$XDG_CONFIG_HOME/rump/history.json` — история воспроизведения
- `$XDG_CONFIG_HOME/rump/token` — токен Yandex Music (`0600`)
- `$XDG_CONFIG_HOME/rump/browser-login-profile/` — приватный профиль браузера для входа (`0700`)
- `$XDG_CACHE_HOME/rump/streams/` — кеш удалённых треков (атомарная запись `.part`, затем rename)
- `$XDG_RUNTIME_DIR/rump/rumpd.sock` — IPC-сокет (`0600`, удаляется при штатном завершении)

В Windows эти файлы находятся в `%APPDATA%\Rump` и `%LOCALAPPDATA%\Rump` (IPC через `rumpd.port` во временном каталоге); в macOS — в `~/Library/Application Support/Rump` и `~/Library/Caches/Rump` (IPC-сокет в `/tmp/rump-<uid>/rumpd.sock` или системном временном каталоге).

### Конвейер визуализации

Аудиопоток пропускает декодированный PCM через эквалайзер и обновляет кольцевое окно анализа. Каждые 1024 сэмпла вычисляется 2048-точечный FFT с окном Хэмминга, магнитуды раскладываются по 64 логарифмическим полосам (40–16000 Гц), формируются 128-точечная форма волны и пик, после чего кадр публикуется через троттлинг-событие `viz`. `rump-ui` рисует визуализацию непосредственно по этим событиям; тот же снимок доступен через IPC (`viz`) и HTTP (`/api/viz`).

### Тестирование

```sh
cargo test --workspace
cargo check -p rump-core -p rump-cli
cargo check -p rump-ui
# Проверка headless-сборки без сервера отображения:
env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p rump-core
```

Интеграционные тесты (`crates/rump-core/tests/playback_ipc_http.rs`) проверяют движок end-to-end с Null-выходом: локальное воспроизведение, данные формы волны/FFT, историю, IPC-обмен и подписку на события, а также HTTP-эндпоинты совместимости. Модульные тесты покрывают DSP эквалайзера и пресеты, маппинг свойств и seek в MPRIS, хранение токена, сохранение настроек, форматирование CLI и состояние UI.

Ручная проверка UI на headless X-сервере:

```sh
Xvfb :99 -screen 0 1280x1024x24 &
DISPLAY=:99 RUMP_AUDIO_NULL=1 ./target/debug/rumpd --http-port 18080 &
DISPLAY=:99 ./target/debug/rump-ui --no-spawn
```

### Упаковка и релизы

Сборка всех релизных артефактов (Linux `.deb`, `.rpm`, `.tar.gz`, `.AppImage`; Windows переносимый `.zip` и установщик NSIS `-setup.exe`; macOS `.zip` и `.dmg` с `Rump.app`):

```sh
./packaging/build-all.sh
```

В Linux `build-all.sh` собирает Linux- и Windows-пакеты; в macOS запускает сборщик для macOS.

Отдельные сборщики: `./packaging/linux/build-linux.sh`, `./packaging/windows/build-windows.sh` и `./packaging/macos/build-macos.sh` (`SKIP_BUILD=1` переиспользует уже собранные release-бинарники, `DIST_DIR` меняет каталог вывода). Сборщик для macOS должен запускаться на macOS (использует `lipo`, `sips`, `iconutil`, `codesign`, `hdiutil`); по умолчанию он собирает под архитектуру хоста и создаёт `Rump-<version>-macos-<arch>.{zip,dmg}`, либо универсальную сборку при `MACOS_TARGETS="aarch64-apple-darwin x86_64-apple-darwin"`. Без заданного `CODESIGN_IDENTITY` бандл подписывается ad-hoc; внутрь `Rump.app/Contents/MacOS` кладутся `rump-ui`, `rumpd` и `rump`. Артефакты складываются в `dist/`. Пуш тега `v*` запускает `.github/workflows/release.yml`, который собирает те же ассеты на раннерах Ubuntu (Linux, Windows) и macOS и прикрепляет их к GitHub Release.

### Особенности Linux и ограничения

- Композиторы Wayland намеренно игнорируют запрошенную приложением позицию окна; размещайте окно правилами композитора с app id `rump`. `--always-on-top` работает там, где композитор это поддерживает.
- Глобальные горячие клавиши используют X11 key grabs и пропускаются без `DISPLAY`; в Wayland они работают только для окон XWayland.
- Трей использует протокол freedesktop StatusNotifierItem через D-Bus и корректно отключается, если хост недоступен.
- MPRIS не реализует `Quit`, `OpenUri`, `TrackList` и `Playlists`; акцент сделан на управлении воспроизведением и метаданных текущего трека.
- Нет поддержки скинов Winamp `.wsz` и клонов интерфейса Winamp. Нет Milkdrop/плагинов визуализации, Discord Rich Presence, TouchBar и автообновления.
- Удалённые потоки кешируются на диске по хешу URL; потокового чтения частями (range/partial) нет. Потоки Yandex Music разрешаются для настроенного аккаунта и кешируются локально.
- Источник истины о воспроизведении находится в ядре; UI отражает снимки и события. Выбор элементов в очереди в UI является только взаимодействием.

### Особенности macOS

- Звук выводится через CoreAudio `AudioQueue` с использованием системного фреймворка `AudioToolbox`; значение `--audio-device` пока игнорируется и используется устройство вывода по умолчанию.
- Трей, глобальные X11-хоткеи, MPRIS и интеграция с `.desktop` есть только в Linux; в macOS они отключены, а окно работает как обычное приложение с горячими клавишами внутри него.
- Бандл подписывается ad-hoc, если не задан `CODESIGN_IDENTITY`, поэтому при первом запуске Gatekeeper может потребовать выбрать **Open** через контекстное меню (или снять атрибут карантина).
- Конфигурация и кеш находятся в `~/Library/Application Support/Rump` и `~/Library/Caches/Rump`.

---

## License / Лицензия

MIT
