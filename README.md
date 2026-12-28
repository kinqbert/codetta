# Codetta

A small, fast, native music client in Rust and GPUI. Early work: it shows your
Liked Songs and plays them through Spotify's Soloist player. See [PLAN.md](PLAN.md).

## Run

```sh
rustup update stable
cargo run --release             # sets up Soloist on first launch
cargo run --release -- --demo   # no Soloist, no account, no sound
```

You need Spotify Premium and your own Soloist API key. The first launch downloads
Soloist from Spotify, walks you through the key and pairing, then asks you to log
in for your library. The login is kept in the system keychain.

macOS needs Xcode's command line tools (`xcode-select --install`). Linux needs
the development packages listed in `.github/workflows/ci.yml`.

Keys: `j`/`k` or arrows to move, Page Up/Down, Home/End, Enter to play, Space to
pause, left/right to seek, `-`/`=` for volume, Cmd+R or Ctrl+R to sync, Cmd+Q or Ctrl+Q
to quit.

## Test

```sh
cargo test --workspace
```

Tests run against `fake_soloist`, a stand-in with the same flags and messages.

## Measure

```sh
cargo run --release -- --empty       # GPUI alone, read RAM in Activity Monitor
cargo run --release -- --timing      # prints how long the library took to appear
cargo run --release -- --bench 120   # scrolls by itself, prints a report, quits
```

Keep the window visible during the benchmark, because hidden windows draw fewer
frames. The report shows the time between frames, so on a 60 Hz display the best
possible result is 16.7 ms, and on 120 Hz it is 8.3 ms.
