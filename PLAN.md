# Codetta: project plan

A small, fast, native Spotify client in Rust. A _codetta_ is a short closing passage in a piece of music: small by definition.

Status: planning. Last updated: 2026-12-28.

## Goals

1. **Low RAM on macOS.** This is the main goal and wins any trade-off.
2. **Snappy UI.** Nothing the user does waits on the network to show a result.
3. **A different UI.** Keyboard-first and dense, not a copy of Spotify's layout.

### Budgets

| What                                       | Target                                                 |
| ------------------------------------------ | ------------------------------------------------------ |
| App RAM, library open and playing          | under 120 MB                                           |
| App + Soloist RAM                          | under 180 MB                                           |
| Decoded covers in memory                   | under 30 MB (12 MB cache, plus GPUI's copy on the GPU) |
| Frame time while scrolling                 | under 8 ms (120 Hz); stretch 6 ms (160 Hz)             |
| Cold start to a usable library, from cache | under 500 ms                                           |
| Input to visible response                  | next frame                                             |
| CPU when paused and idle                   | about 0%                                               |

These are targets, not measurements. Replace them with real numbers after M0.

Measure RAM as the **Memory** column in Activity Monitor (physical footprint), not RSS. Use a release build, after 5 minutes of use. Record the official Spotify app and all its helper processes as the baseline.

### Audience

First the author, on one Mac and one Linux PC; their habits decide when needs conflict. Others who build it from the repository are welcome, so the app should explain itself. No public releases, so no signing or notarization. [PRODUCT.md](PRODUCT.md) says more.

### Not in v1

Podcasts, audiobooks, lyrics, social features, downloads or offline playback, a home feed, mobile, bundling Soloist.

## Platforms

- **macOS, Apple Silicon:** primary; all budgets apply here.
- **Linux x86_64, Wayland (Bazzite, niri):** secondary; must build and run. Build inside a Fedora distrobox, since the base system is read-only.
- **Intel Macs:** unsupported, because Soloist has no build for them.

## Key decisions

| Area         | Choice                                | Why                                                                              |
| ------------ | ------------------------------------- | -------------------------------------------------------------------------------- |
| UI           | GPUI through `gpui-kit`               | Native GPU rendering, no webview, full control of the look                       |
| Audio        | Spotify Soloist as a child process    | Official player; librespot is refused audio keys on a growing number of accounts |
| Private data | `librespot-core` session and spclient | Avoids reverse-engineering auth ourselves                                        |
| Public data  | Private API too, Web API if it breaks | The Web API needs its own app registration and a second login                    |
| Storage      | SQLite (`rusqlite`) with FTS5         | Instant start, local search, library stays out of RAM                            |

Versions on crates.io on 2026-12-28: `gpui` 0.3.0, `gpui-kit` 1.2.0, `librespot-core` 0.8.0, `rusqlite` 0.44.0.

`gpui-kit` pins and re-exports a matching GPUI. Depend on the kit alone, so two GPUI versions never end up in the build. Commit `Cargo.lock` and use the latest stable Rust.

## Architecture

```
crates/
  core/      models, SQLite, sync, queue, image cache   (no GPUI, no Spotify)
  spotify/   librespot session, Web API, source gateway
  player/    Player trait, Soloist process + WebSocket client
  app/       GPUI views, commands, keybindings
```

Dependency rule: `app` depends on everything, `spotify` and `player` depend on `core`, and `core` depends on none of them.

### Data flow

```
user input -> app -> command -> core -> spotify / player
                                  |
                                  v
                               SQLite -> change event -> app redraws
```

- The UI reads from local state only. It never awaits a network call.
- Play, pause, like and skip update the UI immediately and roll back on failure.
- Network, SQLite and image decoding stay off the UI thread.
- No timers while idle. Progress is computed from the last known position and only ticks while visible and playing.

### Data sources

The `spotify` crate has one gateway that picks a source per request:

| Data                            | First choice             | Fallback                 |
| ------------------------------- | ------------------------ | ------------------------ |
| Liked Songs, playlists, folders | private API              | Web API, where supported |
| Track, album, artist metadata   | private API              | Web API                  |
| Search                          | local FTS5, then private API | local results only   |

Treat private responses as unstable: parse leniently, log unknown shapes, and keep showing cached data when a call fails. Honor `Retry-After` on 429 responses. Check that every login belongs to the same account.

### Player

```rust
pub trait Player: Send + Sync {
    fn send(&self, cmd: PlayerCommand) -> Result<(), PlayerError>;
    fn events(&self) -> Receiver<PlayerEvent>;
}
```

Backends: `SoloistPlayer`, plus `FakePlayer` for tests and UI work.

What Soloist gives us:

- A local WebSocket, enabled with `--ws 127.0.0.1:PORT`. Bind to loopback only.
- Commands including `play` (optional `uri`), `pause`, `seek`, `skip_next`, `skip_prev`, `set_volume`, `set_shuffle`, `add_to_queue`, `get_state` and `get_queue`.
- Events including `auth_state`, `playback_state`, `track_changed`, `position_sync` and `queue_changed`.

What we have to handle:

- **Setup:** the user needs Premium, their own API key, and a one-time pairing from the Spotify app on the same network.
- **API key:** pass it through `soloist setup-api-key` on stdin. Never put it in arguments, logs or our own config.
- **Expiry:** builds stop working after 90 days (exit code 10). Update in the background well before that.
- **Redistribution:** not allowed, so never bundle or mirror the binary. Codetta downloads it from Spotify's server on the user's machine, after they agree. See "Installing Soloist".
- **Queue:** entries can be added but not reordered or removed. See M4.
- **Lifecycle:** restart after a crash, and stop it when the app quits.

### Installing Soloist

Setup happens once per machine, from a plain settings screen:

1. **Download:** a button fetches the build for this OS and CPU from `soloist-builds.spotifycdn.com`.
2. **Key:** paste it into a field. Codetta sends it to `soloist setup-api-key` on stdin.
3. **Pair:** pick this machine in the Spotify app's device list. Name each one differently, such as "Codetta Mac" and "Codetta PC".

Rules for the downloader:

- HTTPS to Spotify's host only. No mirrors and no redirects to other hosts.
- Spotify publishes no checksums. On macOS, check with `codesign` that Spotify's team (`2FNC3A47ZF`) signed it.
- Unpack into a temporary folder, reject paths that escape it, run `soloist --version`, then swap it in with a rename.
- Keep the previous build until the new one has started, so a bad update can be rolled back.
- Check for updates weekly, and install only while nothing is playing.
- If the download fails, link the official page and let the user pick a file.

### Images

- Request the smallest cover that fits, and decode to display size (at 2x for Retina).
- Keep originals on disk and decoded covers in a size-capped LRU.
- Release GPU textures on eviction. On Apple Silicon, GPU memory is the same RAM.
- Load only visible rows plus a small margin, and cancel requests that scroll out of view.

## UI direction

- Command palette for everything: play, go to, add to playlist, settings.
- Dense, virtualized track list as the main view.
- Slim player bar.
- Works as a narrow column for tiling window managers.
- Every action reachable from the keyboard.
- Use `gpui-kit` for inputs, menus and dialogs. Draw the track list, player bar and theme ourselves.

## Milestones

Each milestone ends with something that runs. Do not start the next until its "done when" is met.

### M0: UI and RAM spike

- [x] Workspace with the four crates, CI for macOS and Linux
- [x] Window with 10,000 fake tracks and generated covers in a `uniform_list`
- [x] Image LRU with texture release
- [ ] Run `--empty` and `--bench 120` on the target Mac and record the results
- [x] Baseline measurement of the official Spotify app: about 980 MB over 7 processes (one reading, 2026-12-28)

**Done when:** scrolling end to end for 2 minutes stays within the frame and cover budgets, and RAM settles instead of growing.
**If it fails:** fix images first. If an almost empty window is already over 120 MB, reconsider Iced before going further.

### M1: Playback spike

- [x] Spawn Soloist, connect, reconnect
- [x] Soloist downloader and updater
- [x] Setup screen: download, key, pair
- [ ] Play a hardcoded track; pause, seek, volume
- [x] Player bar driven by real events

**Done when:** a track plays reliably on both machines, Soloist starts and stops with the app, and killing it recovers without a restart.

### M2: Login and library

- [x] librespot login, credentials stored in the system keychain
- [x] SQLite schema and migrations
- [ ] Full sync of Liked Songs, then incremental sync
- [x] Real data in the track list; double-click or Enter to play

**Done when:** the second launch shows the library from cache within budget, including with the network off.

### M3: Playlists and search

- [x] Playlists and folders
- [x] Album and artist pages
- [x] FTS5 search as you type, with Spotify's results below
- [x] Like and unlike, add to and remove from playlist
- [x] Confirm the changes above with a real account

**Done when:** it covers a normal day of listening without opening the official app.

### M4: Queue

- [x] An app-owned queue: hold the queue in `core` and hand Soloist the next track 20 seconds before the current one ends. This replaced context playback, because Soloist can't start a playlist from a given track
- [x] Reorder, remove, play next
- [x] Check gapless playback and late queue changes

**Done when:** editing the queue works and track changes have no audible gap. If gaps can't be avoided, keep context playback as the default.

### M5: Polish

- [ ] Command palette, configurable keybindings
- [x] Media keys and Now Playing on macOS, MPRIS on Linux
- [x] Close the window but keep playing, freeing UI memory
- [ ] Themes, narrow layout
- [ ] A local `.app` for the Dock on macOS, and a `.desktop` file on Linux

**Done when:** all budgets are met with real data.

The palette, keybindings and themes are on hold: M6 comes first.

### M6: A better player

- [x] Shuffle and repeat
- [x] Restore the queue and position from the last run
- [x] Local listening history
- [ ] Confirm the three above with the real Soloist
- [x] Overviews on album and artist pages, and names that lead to them
- [x] A song view in its own window, for a second screen
- [ ] Confirm the two above with a real account and two screens
- [ ] Filter and sort the current list
- [ ] Song radio, also for when the queue runs out
- [ ] Saved albums, followed artists and their new releases
- [ ] Smart playlists from the history
- [ ] Several queues

**Done when:** the first four hold up in daily use. The rest is a list to pick from.

## Testing

- `core`: unit tests for sync, queue and LRU, using in-memory SQLite
- `spotify`: recorded responses with tokens and personal data removed
- `player`: a fake WebSocket server that replays Soloist events
- `app`: demo data and no account (the only mode in M0)
- Performance: `--bench SECS` scrolls by itself and prints RAM and frame times; record it for each milestone

## Risks

| Risk                                            | Impact                     | Response                                                        |
| ----------------------------------------------- | -------------------------- | --------------------------------------------------------------- |
| Private API changes                             | Library or metadata breaks | Gateway with Web API fallback, cache keeps working              |
| Private API use likely breaches Spotify's terms | Possible account action    | Spare account for development, low request rate, no downloading |
| Soloist changes or is withdrawn                 | No audio                   | `Player` trait isolates it                                      |
| Spotify objects to automatic downloads          | Harder setup               | Fall back to linking the official page                          |
| GPUI breaking changes                           | Upgrade work               | Pin versions, upgrade between milestones only                   |
| GPU memory exceeds the budget                   | Main goal missed           | Tested first, in M0                                             |
| Scope creep                                     | Never finished             | The "Not in v1" list                                            |

## Rules for the repo

- Never commit API keys, tokens, Soloist binaries or unredacted logs.
- Don't copy code from Zed's `ui` crate: it is GPL.
- No Spotify name, logo or lookalike branding in the app name or icon.
- Any new dependency in `app` needs a before and after RAM number.

## Open questions

- [x] Is the target Mac Apple Silicon? Yes, an M4.
- [x] What does the official app use on it today? About 980 MB.
- [ ] Does the private API cover incremental sync for Liked Songs, or do we need to diff? It has a request for changes since the last sync, and we use it. Not yet confirmed with a real account.
- [ ] Which license?

## References

- Soloist docs: https://developer.spotify.com/documentation/soloist
- Soloist WebSocket API: https://developer.spotify.com/documentation/soloist/reference/websocket-api
- GPUI: https://gpui.rs
- librespot: https://github.com/librespot-org/librespot
- librespot audio key issue: https://github.com/librespot-org/librespot/issues/1649
- trill, a terminal client with a similar design: https://docs.rs/crate/trill/0.7.3
