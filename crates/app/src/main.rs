mod bench;
mod covers;
mod library;
mod media;
mod memory;
mod pages;
mod panels;
mod paths;
mod playback;
mod player_bar;
mod theme;

use std::{
    process::exit,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};
use library::Library;

actions!(codetta, [Quit]);

const HELP: &str = "\
codetta [options]

  --demo         play made-up tracks silently, without Soloist
  --tracks N     demo tracks to generate (default 10000)
  --cover-mb N   limit for decoded covers in RAM (default 12)
  --bench SECS   scroll the demo for SECS, print a report, quit
  --timing       print how long the library took to appear
  --empty        open a blank window and nothing else, to measure GPUI alone";

pub struct Options {
    demo: bool,
    tracks: u32,
    cover_mb: usize,
    bench: Option<Duration>,
    empty: bool,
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

fn main() {
    let options = options(Instant::now()).unwrap_or_else(|error| {
        eprintln!("{error}\n\n{HELP}");
        exit(2);
    });

    application().run(move |cx| {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        base::init(cx);
        library::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let window = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(560.0), px(800.0)), cx)),
            window_min_size: Some(size(px(280.0), px(320.0))),
            titlebar: Some(TitlebarOptions {
                title: Some("Codetta".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        cx.spawn(async move |cx| {
            let opened = if options.empty {
                cx.update(|cx| cx.open_window(window, |_, cx| cx.new(|_| Empty)))
                    .await
                    .map(drop)
            } else {
                cx.update(|cx| {
                    cx.open_window(window, move |window, cx| {
                        cx.new(|cx| Library::new(&options, window, cx))
                    })
                })
                .await
                .map(drop)
            };
            if let Err(error) = opened {
                eprintln!("could not open a window: {error:#}");
                exit(1);
            }
        })
        .detach();
        cx.activate(true);
    });
}
