# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

Codetta is a native desktop app, not a website. The schema has no desktop value, and `web` is the closest because there is no iOS or Android version. Browser-only tooling does not apply.

## Users

First, the person who builds it: a Spotify Premium listener who uses Codetta daily on an Apple Silicon Mac and a Linux PC (Bazzite, niri). Their habits decide when needs conflict.

Second, anyone who finds the public repository and builds it themselves. They are welcome, and should be able to find their way without the author's help. There are no public releases.

The two main jobs:

1. Start somewhere in Liked Songs and let it run.
2. Shape the queue: line up, reorder and skip what comes next.

Searching, playlists and liking songs matter, but come after these.

## Product Purpose

A small, fast client for listening to Spotify without the official app. It succeeds when it covers a normal day of listening without opening that app, while using far less memory.

Priorities, from [PLAN.md](PLAN.md):

1. Low memory on macOS. This wins any trade-off.
2. Nothing the user does waits on the network to show a result.
3. Keyboard-first and dense, not a copy of Spotify's layout.

## Positioning

Codetta draws its interface natively, keeps the library in a local database, and plays through Soloist, Spotify's own player, as a separate process. The library opens from local data, and the music continues with the window closed.

## Operating Context

- How it sits on screen differs per machine. Neither a large window nor a narrow column can be assumed.
- Closing the window keeps the music playing. Media keys and the system's player controls work without it.
- Setup happens once per machine: download Soloist, paste an API key, pair from the Spotify app, then log in for the library.
- The queue and position are kept between runs. Listening history stays on the machine.

## Capabilities and Constraints

- **Pages:** Liked Songs (home), playlists and folders, playlist, album, artist, search, queue, history.
- **Playback:** play, pause, seek, volume, next, previous, shuffle, repeat all or one.
- **Player:** a bar, or a tall version of it with a large cover.
- **Library:** like and unlike, add to and remove from playlists.
- **Keyboard:** every action must be reachable from it. Actions that are easy to trigger by accident go on Shift. The current keys are in [README.md](README.md).
- **Budgets:** app memory under 120 MB, usable library within 500 ms of a cold start, about 0% CPU when paused and idle. PLAN.md has the full table.
- **No idle timers.** Anything that moves on screen may only tick while it is visible and playing.
- **Requires** Spotify Premium and the user's own Soloist API key. Soloist must never be bundled.
- **Not in v1:** podcasts, audiobooks, lyrics, social features, downloads, a home feed, mobile.
- **On hold:** command palette, configurable keys, themes.

Undecided:

- The exact window sizes to design for on each machine.
- The license.

## Brand Commitments

- The name is Codetta, a short closing passage in a piece of music.
- The icon is a plain "c", in `packaging/codetta.svg`. The user asked for it to be simple.
- No Spotify name, logo or lookalike branding in the app name or icon.

## Evidence on Hand

- One reading of the official Spotify app: about 980 MB over 7 processes (2026-12-28).
- Codetta with a test library of 10,000 songs: 54–56 MB, not counting Soloist, and about 37 MB with the window closed. Launch took 150–200 ms (2026-12-28).
- `cargo run --release -- --demo` runs the app with demo data, no account and no sound.
- There are no testimonials, user counts or press. Do not invent any.

## Product Principles

1. **Liked Songs and the queue come first.** Other pages must not make these two slower to reach or use.
2. **Quick visits count.** Opening, changing one thing and leaving should be as easy as staying.
3. **Shortcuts for the owner, signposts for the newcomer.** Keep the fast path, and make it possible to discover inside the app.
4. **Stay small.** A feature or effect that costs noticeable memory or idle CPU needs a strong reason.
5. **Show local truth at once.** Respond immediately, and say plainly when something failed.

## Accessibility & Inclusion

No specific needs or standard have been established. Full keyboard use is required.
