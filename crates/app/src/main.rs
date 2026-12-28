mod bench;
mod covers;
mod header;
mod instance;
mod keys;
mod library;
mod listening;
mod media;
mod memory;
mod pages;
mod panels;
mod paths;
mod picture;
mod playback;
mod player_bar;
mod song;
mod theme;

use std::{
    process::exit,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use instance::Instance;
use library::Library;
use playback::Playback;
use song::SongView;

actions!(codetta, [Quit, CloseWindow]);

const HELP: &str = "\
codetta [options]

  --demo         play made-up tracks silently, without Soloist
  --tracks N     demo tracks to generate (default 10000)
  --cover-mb N   limit for decoded covers in RAM (default 12)
  --bench SECS   scroll the demo for SECS, print a report, quit
  --stats        show how much memory the app and its covers use
  --timing       print how long the library took to appear
  --empty        open a blank window and nothing else, to measure GPUI alone";

#[derive(Clone, Copy)]
pub struct Options {
    demo: bool,
    tracks: u32,
    cover_mb: usize,
    bench: Option<Duration>,
    empty: bool,
    stats: bool,
    /// When the program started, if timing was asked for.
    timing: Option<Instant>,
}

fn options(started: Instant) -> Result<Options, String> {
    let mut options = Options {
        demo: false,
        tracks: 10_000,
        // GPUI keeps a second copy on the GPU, so this costs about twice as much.
        cover_mb: 12,
        bench: None,
        empty: false,
        stats: false,
        timing: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || {
            args.next()
                .and_then(|value| value.parse::<u32>().ok())
                .ok_or(format!("{arg} needs a whole number"))
        };
        match arg.as_str() {
            "--demo" => options.demo = true,
            "--tracks" => options.tracks = number()?,
            "--cover-mb" => options.cover_mb = number()? as usize,
            "--bench" => {
                options.bench = Some(Duration::from_secs(number()? as u64));
                options.demo = true;
            }
            "--timing" => options.timing = Some(started),
            "--empty" => options.empty = true,
            "--stats" => options.stats = true,
            "--help" | "-h" => {
                println!("{HELP}");
                exit(0);
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(theme::BACKGROUND))
    }
}

/// What stays when the window closes.
struct Shell {
    options: Options,
    /// `None` with `--empty`.
    playback: Option<Entity<Playback>>,
    opening: bool,
}

impl Global for Shell {}

/// Brings the window to the front, or opens it again.
fn show_window(cx: &mut App) {
    cx.activate(true);
    let mut windows = cx.windows().into_iter();
    // The song view can be open without this one.
    if let Some(window) = windows.find(|window| window.downcast::<SongView>().is_none()) {
        window
            .update(cx, |_, window, _| window.activate_window())
            .ok();
        return;
    }
    if std::mem::replace(&mut cx.global_mut::<Shell>().opening, true) {
        return;
    }
    let window = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(560.0), px(800.0)), cx)),
        window_min_size: Some(size(px(280.0), px(320.0))),
        // Matches the desktop entry, which has the icon.
        app_id: Some("codetta".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Codetta".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.spawn(async move |cx| {
        let playback = cx.update(|cx| cx.global::<Shell>().playback.clone());
        let opened = match playback {
            None => cx
                .update(|cx| cx.open_window(window, |_, cx| cx.new(|_| Empty)))
                .await
                .map(drop),
            Some(playback) => cx
                .update(|cx| {
                    let options = cx.global::<Shell>().options;
                    cx.open_window(window, move |window, cx| {
                        cx.new(|cx| Library::new(&options, playback, window, cx))
                    })
                })
                .await
                .map(drop),
        };
        cx.update(|cx| {
            let shell = cx.global_mut::<Shell>();
            shell.opening = false;
            // The time to launch only counts once.
            shell.options.timing = None;
            if let Err(error) = opened {
                eprintln!("could not open a window: {error:#}");
                cx.quit();
            }
        });
    })
    .detach();
}

/// Whether to go on without a window.
fn stays_open(cx: &App) -> bool {
    let shell = cx.global::<Shell>();
    if shell.options.demo || shell.options.empty {
        return false;
    }
    // There is no Dock on Linux, so don't hide there without a reason.
    let playing = shell.playback.as_ref();
    cfg!(target_os = "macos") || playing.is_some_and(|playback| playback.read(cx).advancing())
}

fn main() {
    let options = options(Instant::now()).unwrap_or_else(|error| {
        eprintln!("{error}\n\n{HELP}");
        exit(2);
    });
    let socket = paths::data_dir().filter(|_| !options.demo && !options.empty);
    let requests = match socket.map(|folder| instance::claim(&folder.join("app.sock"))) {
        Some(Instance::Second) => {
            println!("Codetta is running already, so this showed its window. Quit it to update.");
            return;
        }
        Some(Instance::First(requests)) => Some(requests),
        None => None,
    };

    let app = application().with_quit_mode(QuitMode::Explicit);
    // A click on the Dock icon.
    app.on_reopen(show_window);
    app.run(move |cx| {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("ctrl-w", CloseWindow, None),
        ]);
        base::init(cx);
        library::bind_keys(cx);
        song::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &CloseWindow, cx| {
            // The window is busy with the key press right now.
            cx.defer(|cx| {
                let window = cx.active_window().or(cx.windows().first().copied());
                if let Some(window) = window {
                    window
                        .update(cx, |_, window, _| window.remove_window())
                        .ok();
                }
            });
        });
        // Without a window, keys only work through the menu.
        cx.set_menus([Menu::new("Codetta").items([
            MenuItem::action("Close Window", CloseWindow),
            MenuItem::action("Quit Codetta", Quit),
        ])]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() && !stays_open(cx) {
                cx.quit();
            }
        })
        .detach();

        let demo = options.demo;
        let playback = (!options.empty).then(|| cx.new(|cx| Playback::new(demo, cx)));
        cx.set_global(Shell {
            options,
            playback,
            opening: false,
        });
        if let Some(requests) = requests {
            cx.spawn(async move |cx| {
                while let Ok(request) = requests.recv().await {
                    cx.update(show_window);
                    instance::shown(request);
                }
            })
            .detach();
        }
        show_window(cx);
    });
}
