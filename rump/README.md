# Rump

A headless-first Rust audio player for Linux with a minimal single-window visual layer.
It ports the useful feature set of `yaamp` (local playback, Yandex Music, radio, likes, history,
search, caching, a compatibility HTTP API) onto a clean split between a display-free core and an
optional egui frontend.

No Winamp `.wsz` skins, no Winamp-era bitmap UI clones.

## Architecture

```text
rump/
  Cargo.toml
  crates/
    rump-core/   # headless engine: decode, audio, queue, providers, cache, FFT tap, IPC, HTTP API
    rump-cli/    # `rumpd` daemon + `rump` command-line client (no GUI)
    rump-ui/     # minimal eframe/egui frontend: controls, playlist, visualizer
```

`rump-core` and `rump-cli` have **no GUI or display dependencies** and run fine with
`DISPLAY`/`WAYLAND_DISPLAY` unset. The UI only talks to `rumpd` over the Unix-socket IPC API and
mirrors its state/event stream; it does not duplicate playback logic.

### Core modules (`crates/rump-core/src`)

| Module | Responsibility |
| --- | --- |
| `audio/decoder.rs` | Symphonia decoding (MP3, AAC/M4A, FLAC, OGG/Vorbis, WAV) |
| `audio/output.rs`, `audio/alsa.rs` | `AudioOutput` trait; dynamic `dlopen` of `libasound.so.2` (no compile-time ALSA headers), plus realtime-paced Null output fallback |
| `audio/worker.rs` | Audio thread: decode → resample-free playback, seek/pause/stop, feeds the analyzer |
| `audio/viz.rs` | Lock-free bounded ring buffer → 2048-pt FFT (Hamming, hop 1024), 64 log-spaced bands (40–16000 Hz), 128-pt waveform, peak |
| `providers/` | `MusicProvider` trait; `LocalProvider` (files/dirs) and Yandex Music provider (search, My Wave/rotor radio, likes, playlists, artists, albums, collections) |
| `cache.rs` | Download cache under `$XDG_CACHE_HOME/rump` with atomic `.part` → rename |
| `engine.rs` | Playback state machine, queue, repeat modes, history, events, radio batch refill |
| `commands.rs` | Single dispatcher for all IPC/HTTP actions |
| `ipc.rs` | Newline-delimited JSON over a private Unix socket (0600) |
| `http_api.rs` | Optional `127.0.0.1` HTTP API compatible with `yaamp` plus a small control page |
| `settings.rs`, `paths.rs`, `history.rs` | XDG paths, persisted settings/history/token location |

### IPC protocol

Socket: `$XDG_RUNTIME_DIR/rump/rumpd.sock` (falls back to `/tmp/rump-<uid>/rumpd.sock`).
Override with `--socket` / `RUMP_SOCKET`.

Request (one JSON object per line):

```json
{"id": 1, "action": "play", "params": {"paths": ["/music/song.flac"]}}
```

Response:

```json
{"id": 1, "ok": true, "data": {...}}
{"id": 1, "ok": false, "error": "..."}
```

Actions: `ping`, `state`, `queue`, `history`, `clear_history`, `play`, `pause`, `toggle`, `stop`,
`next`, `prev`, `seek {ms}`, `volume {value}`, `repeat {mode}`, `play_tracks`, `queue_play {index}`,
`queue_remove {index}`, `search {query, limit?}`, `mywave`, `liked`, `radio {id}`, `artist {id}`,
`album {id}`, `playlist {uid, kind}`, `playlists`, `artists`, `albums`, `stations`, `like`,
`dislike`, `auth_set {token}`, `auth_clear`, `auth_status`.

`subscribe` returns an `ok` response and then streams events on the same connection: initial
`state`, `queue`, `history`, `viz` snapshots followed by `state`, `queue`, `history`, `viz`
(≈30 Hz) and `message` notifications. Unknown actions return an error response, never a crash.

### HTTP API (optional, `127.0.0.1` only)

Enabled via `rumpd --http-port <PORT>` or `settings.json` (`http.enabled`/`http.port`). Port `0`
picks an ephemeral port (logged at startup).

Endpoints: `/`, `/status`, `/state`, `/api/state`, `/api/queue`, `/playlist`, `/queue`,
`/api/viz`, `/api/history`, `/next`, `/prev`, `/play`, `/pause`, `/playpause`, `/toggle`, `/stop`,
`/volume?value=0..100`, `/seek?ms=N`, `/repeat?mode=off|all|one|toggle`, `/mywave`, `/myloved`,
`/search?query=...`, `/setArtist?id=...`, `/setAlbum?id=...`, `/setPlaylist?uid=...&kind=...`,
`/radio?id=...`, `/like`, `/dislike`, and `POST /api/action` with `{"action": "...", "params": {...}}`.

Responses use the `yaamp` envelope `{ "success": bool, "message"?: string, "error"?: string, ... }`.

## Build and run

Requires Rust (pinned in `rust-toolchain.toml`) and Linux. ALSA is loaded dynamically; only the
runtime `libasound.so.2` is needed for real audio output.

```sh
cargo build --workspace

# Headless daemon (spawns no GUI; works without a display server)
./target/debug/rumpd
./target/debug/rumpd --null-audio             # force the paced Null output
./target/debug/rumpd --http-port 8080         # enable the yaamp-compatible HTTP API
./target/debug/rumpd --audio-device default   # ALSA PCM device
./target/debug/rumpd --socket /tmp/rump.sock

# Minimal UI (spawns a sibling/PATH rumpd if none is reachable, unless --no-spawn)
./target/debug/rump-ui
./target/debug/rump-ui --no-spawn --always-on-top
./target/debug/rump-ui --no-tray --no-global-hotkeys   # disable tray / X11 global hotkeys
```

Audio backend selection: dynamic ALSA on `$RUMP_AUDIO_DEVICE` / `--audio-device`; if ALSA is
unavailable (or `--null-audio` / `RUMP_AUDIO_NULL=1`), playback falls back to a realtime-paced
Null output so the queue, position, events and visualizer still work (handy for tests/headless).

### CLI examples

```sh
rump status
rump play ~/Music/album/
rump pause | rump toggle | rump next | rump prev | rump stop
rump seek 1:30
rump volume 70
rump repeat one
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
rump auth login          # opens browser, prompts for redirect link/token, saves it
rump auth set            # reads token (or redirect URL) from stdin
rump auth status | rump auth clear
```

All commands accept `--socket <PATH>`, `--json`, and honour `RUMP_SOCKET`.

### Yandex Music auth

There are two ways to connect an account:

- **Browser login (recommended)**: click **Login to Yandex Music** in the UI (or run
  `rump auth login`). Rump opens the Yandex OAuth page
  (`https://oauth.yandex.ru/authorize?response_type=token&client_id=...`) in your default browser
  (`xdg-open`, falling back to `gio open`). After you allow access, Yandex redirects to
  `music.yandex.ru` with `#access_token=...` in the address bar. Copy that address-bar link (or
  just the `access_token` value) and paste it into the field next to **Save** in the UI (or at the
  `rump auth login` prompt). Rump extracts the token, saves it atomically to the private token file
  (`0600`), reloads the provider, and the UI switches to "Yandex Music connected". If the address
  bar has already changed, open your browser history and copy the `music.yandex.ru` link that
  contains `#access_token=...`. Use **Log out** / `rump auth clear` before logging in with another
  account.
- **Manual token**: provide a token yourself using one of the sources below.

The token is resolved in this order:

1. Environment: `RUMP_YM_TOKEN`, then `YANDEX_MUSIC_TOKEN`.
2. Token file: `$XDG_CONFIG_HOME/rump/token` (default `~/.config/rump/token`), written atomically
   with `0600` permissions, directory `0700`.

Set it manually with `printf '%s' "$TOKEN" | rump auth set` (or pass it as an argument even
though stdin avoids shell history). `auth set` also accepts a pasted OAuth redirect URL and
extracts its `access_token`. Tokens are never logged or included in `auth_status` output,
which reports only whether a token is configured and its source. Browser login can be used
alongside a token file; an environment-variable token still takes precedence.

## UI

`rump-ui` opens a single compact window (`--always-on-top` keeps it on top) with widgets stacked
vertically at a common width:

- **Controls** — track metadata, progress bar (drag to seek), transport, provider actions
  (My Wave, Liked, Like, Dislike — enabled when Yandex is configured and the track supports them),
  **Login to Yandex Music** / paste-link login / **Log out**, volume, repeat mode, and status.
- **Playlist** — tabs for Queue (click to play, `x` to remove), Search (catalog + local results,
  click to play), and History (click to replay).
- **Visualizer** — real-time 64-band spectrum bars, waveform, and peak line fed from the core's
  audio telemetry.

Each widget can be shown or hidden from the toolbar toggles or its own **Hide** button. Showing a
widget adds it to the vertical stack and grows the window height to fit; hiding it shrinks the
window height accordingly.

All state comes from the core's event/snapshot stream; the UI reconnects automatically if the
daemon restarts, and shuts down any daemon it spawned when the UI exits (including when the UI
process is killed). A `rumpd` started independently is left running.

### Hotkeys

In-app keyboard shortcuts work whenever the window is focused and no text field is being edited
(the **Hotkeys** toolbar menu lists them, including the configured global bindings):

| Keys | Action |
| --- | --- |
| `Space` / `MediaPlayPause` | Play / pause |
| `N` / `MediaTrackNext` / `Ctrl+Right` | Next track |
| `P` / `MediaTrackPrevious` / `Ctrl+Left` | Previous track |
| `Left` / `Right` | Seek back / forward 5s |
| `Up` / `Down` / media volume keys | Volume +5 / -5 |
| `S` / `MediaStop` | Stop |
| `R` | Cycle repeat mode |

Configurable global X11 hotkeys are enabled by default and defined under `hotkeys` in
`settings.json` (defaults use `Ctrl+Alt+` combinations, e.g. `Ctrl+Alt+Space`, `Ctrl+Alt+Left/Right`,
`Ctrl+Alt+Up/Down`, `Ctrl+Alt+S`, `Ctrl+Alt+R`, `Ctrl+Alt+Shift+Left/Right`; set `enabled: false` or
clear a string to disable one). Combos use `Ctrl`/`Alt`/`Shift`/`Super` plus key names, F1–F35,
media keys (`XF86AudioPlay`, `XF86AudioNext`, ...), or single characters. On Wayland, X11 grabs only
reach XWayland windows, so use the in-app shortcuts or bind keys in your desktop settings. Invalid
or already-taken bindings are logged and skipped without affecting the rest.

### Linux tray menu

On Linux the UI registers a StatusNotifierItem (via D-Bus) with a control menu: Play/Pause,
Previous, Next, Stop, **Show / Hide Window**, and **Quit Rump**, plus a now-playing tooltip and a
dynamic play/pause icon. Left-click toggles window visibility, middle-click toggles playback, and
scrolling over the icon adjusts volume. Closing the window or choosing **Quit Rump** in the tray
menu exits the UI and shuts down a daemon it spawned. Use `--no-tray` if no StatusNotifier host is
available or you do not want a tray icon.

## Visualization pipeline

The audio worker pushes decoded PCM samples into a bounded ring buffer. The analyzer taps it
without blocking playback, computes a 2048-point Hamming-windowed FFT every 1024 samples, groups
magnitudes into 64 logarithmic bands (40–16000 Hz) plus a 128-point waveform and peak, and the
engine broadcasts throttled `viz` events. `rump-ui` renders from those events; the HTTP API
exposes the same data at `/api/viz`.

## Configuration and data

- `$XDG_CONFIG_HOME/rump/settings.json` — volume, `music_dirs`, `audio_device`, `http.{enabled,port}`,
  `hotkeys.{enabled,toggle,next,previous,stop,repeat,volume_up,volume_down,seek_forward,seek_backward}`
- `$XDG_CONFIG_HOME/rump/history.json` — play history
- `$XDG_CONFIG_HOME/rump/token` — Yandex Music token (0600)
- `$XDG_CACHE_HOME/rump/` — cached remote track downloads
- `$XDG_RUNTIME_DIR/rump/rumpd.sock` — IPC socket (0600, removed on clean shutdown)

## Testing

```sh
cargo test --workspace
cargo check -p rump-core -p rump-cli
cargo check -p rump-ui
# Headless check with no display server:
env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p rump-core
```

Integration tests (`crates/rump-core/tests/playback_ipc_http.rs`) run the engine end-to-end with
the Null output: local playback pipeline + FFT data + history, IPC roundtrip and event
subscription, and the HTTP compatibility endpoints.

Manual UI smoke test on a headless X server:

```sh
Xvfb :99 -screen 0 1280x1024x24 &
DISPLAY=:99 RUMP_AUDIO_NULL=1 ./target/debug/rumpd --http-port 18080 &
DISPLAY=:99 ./target/debug/rump-ui --no-spawn
```

## Linux side-panel notes

- The UI uses `with_position` / `with_inner_size` as a hint. X11 window managers honour it;
  Wayland compositors intentionally ignore client-requested positions, so tile/stack the window
  with your compositor rules (app id: `rump`). The window height follows the visible widgets.
- `--always-on-top` works on both X11 and Wayland (via the compositor's foreign-toplevel support
  where available).
- MPRIS (`org.mpris.MediaPlayer2`) integration is **not implemented**; use `rump` CLI, the IPC
  socket, the tray menu, hotkeys, or the HTTP API for external control.
- Global hotkeys use X11 key grabs (`x11rb`) and are skipped when `DISPLAY` is unset. The tray
  uses the freedesktop StatusNotifierItem D-Bus protocol and disappears gracefully without a host.

## yaamp parity and deviations

Implemented: local library playback/queue/search, Yandex Music search, My Wave (`user:onyourwave`
rotor), arbitrary radio stations, liked tracks, likes/dislikes (with play-audio report), user
playlists/artists/albums, stations list, history, download caching, `yaamp`-style control and
state endpoints, HTTP control page.

Deliberate deviations/omissions:

- No Winamp skin (`.wsz`) support and no Winamp-style UI clones (per project requirements).
- No audio equalizer, Milkdrop/visualization plugins, Discord rich presence, TouchBar, or
  updater. Yandex auth uses the browser OAuth redirect URL (implicit flow) with the redirect
  link/token pasted into the UI/CLI, or a manual token (env or private token file).
- My Wave is implemented with the rotor station API (`user:onyourwave`) rather than any separate
  legacy wave endpoint; `search` uses the suggest endpoint and falls back to full search.
- HTTP `/play` and `/pause` are explicit actions; `/toggle` and `/playpause` toggle. All HTTP
  endpoints return the `{success, message?, error?, ...}` envelope, with 400 on invalid params
  and 500 on provider/internal errors.
- Remote streams are cached on disk keyed by URL digest; no partial-range streaming.
- Queue selection is interaction-only in the UI; playback truth stays in the core.
