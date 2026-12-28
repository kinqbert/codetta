# Codetta

A small, fast, native music client in Rust and GPUI. Early work: right now it
shows 10,000 made-up tracks and plays no sound. See [PLAN.md](PLAN.md).

## Run

```sh
rustup update stable
cargo run --release
```

macOS needs Xcode's command line tools (`xcode-select --install`). Linux needs
the development packages listed in `.github/workflows/ci.yml`.

Keys: `j`/`k` or arrows to move, Page Up/Down, Home/End, Enter to play, Space to
pause, Cmd+Q or Ctrl+Q to quit.

## Measure

```sh
cargo run --release -- --empty       # GPUI alone, read RAM in Activity Monitor
cargo run --release -- --bench 120   # scrolls by itself, prints a report, quits
```

Keep the window visible during the benchmark, because hidden windows draw fewer
frames. The report shows the time between frames, so on a 60 Hz display the best
possible result is 16.7 ms, and on 120 Hz it is 8.3 ms.
