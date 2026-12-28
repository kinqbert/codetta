# Codetta

A small, fast, native music client in Rust and GPUI. Early work: it shows your
Liked Songs and playlists, searches Spotify, and plays through Spotify's Soloist
player. See [PLAN.md](PLAN.md).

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

## Install

```sh
packaging/install.sh
```

This builds Codetta and puts it in `~/Applications` on macOS, or in your launcher on
Linux. Quit Codetta and run it again to update.

## Keys

| Key                                      | Does                                             |
| ---------------------------------------- | ------------------------------------------------ |
| `j` `k`, arrows, Page Up/Down, Home/End  | Move                                             |
| Enter                                    | Play from this song on, or open what is selected |
| Shift+Enter                              | Play the whole playlist, album or artist         |
| Esc, Backspace                           | Go back                                          |
| `h`, `p`                                 | Liked Songs, playlists                           |
| `/`, Cmd+F or Ctrl+F                     | Search. Down or Enter moves to the results       |
| `b`, `i`                                 | Go to the song's album, artist                   |
| `m`                                      | Read all about the artist                        |
| Shift+F                                  | Like or unlike                                   |
| `a`                                      | Add to a playlist                                |
| `n`, Shift+N                             | Next, previous                                   |
| `q`                                      | The queue                                        |
| `e`, Shift+E                             | Add to the queue, play next                      |
| Shift+J/K, Shift+up/down                 | Move a song in the queue                         |
| `x`                                      | Remove from the queue                            |
| Shift+X                                  | Remove from the open playlist                    |
| Cmd+Z or Ctrl+Z                          | Put it back in the playlist                      |
| Shift+S, Shift+R                         | Shuffle; repeat all, one, off                    |
| `?`                                      | Show the keys in the app                         |
| `y`                                      | History                                          |
| `c`                                      | Find the song that plays on this page            |
| Shift+V                                  | The song view, in its own window                 |
| Space, left/right, `-` `=`               | Pause, seek, volume                              |
| Cmd+R or Ctrl+R, Cmd+Q or Ctrl+Q         | Sync, quit                                       |

Click an artist or album name to open its page.

The song view shows what plays with a large cover, for a second screen: it opens there if
you have one. Click the cover in the player bar, or press Shift+V. In that window the
player's keys work, F11 or Ctrl+Cmd+F fills the screen, and Esc closes it.

Media keys and the system's own player controls work too, once a song has played.

Closing the window (Cmd+W or Ctrl+W) keeps the music playing. Click the Dock icon or
start Codetta again to get it back. On Linux, closing it while nothing plays quits.

Codetta remembers the queue between runs, and keeps a history of what you played in its
own database. The history stays on this machine.

## Test

```sh
cargo test --workspace
```

Tests run against `fake_soloist`, a stand-in with the same flags and messages.

## Measure

```sh
cargo run --release -- --empty       # GPUI alone, read RAM in Activity Monitor
cargo run --release -- --stats       # shows memory use in the window
cargo run --release -- --timing      # prints how long the library took to appear
cargo run --release -- --bench 120   # scrolls by itself, prints a report, quits
```

Keep the window visible during the benchmark, because hidden windows draw fewer
frames. The report shows the time between frames, so on a 60 Hz display the best
possible result is 16.7 ms, and on 120 Hz it is 8.3 ms.
