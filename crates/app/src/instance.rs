//! One Codetta at a time. Starting it again shows the window of the first one,
//! which may be playing with its window closed.

use std::{
    fs,
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    thread,
    time::Duration,
};

use async_channel::{Receiver, unbounded};

/// How long the first one may take to answer.
const PATIENCE: Duration = Duration::from_secs(3);

pub enum Instance {
    /// Each request is another start of the app. Answer with [`shown`].
    First(Receiver<UnixStream>),
    /// The one that runs already has shown its window.
    Second,
}

/// Tell the other process that it can go.
pub fn shown(mut request: UnixStream) {
    request.write_all(b"1").ok();
}

pub fn claim(socket: &Path) -> Instance {
    // No answer means that it is just quitting, or stuck. Then we take over.
    while let Ok(mut first) = UnixStream::connect(socket) {
        first.set_read_timeout(Some(PATIENCE)).ok();
        match first.read(&mut [0]) {
            Ok(1) => return Instance::Second,
            // It quit, so the next try finds nobody.
            Ok(_) => thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    let (sender, requests) = unbounded();
    // Left behind by the last run.
    fs::remove_file(socket).ok();
    if let Some(folder) = socket.parent() {
        fs::create_dir_all(folder).ok();
    }
    // Without a socket, all we lose is noticing a second start.
    if let Ok(listener) = UnixListener::bind(socket) {
        thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                for request in listener.incoming().flatten() {
                    if sender.try_send(request).is_err() {
                        break;
                    }
                }
            })
            .ok();
    }
    Instance::First(requests)
}

#[cfg(test)]
mod tests {
    use std::{env, process, thread};

    use super::{Instance, claim, shown};

    #[test]
    fn a_second_start_finds_the_first() {
        let socket = env::temp_dir().join(format!("codetta-{}.sock", process::id()));
        // A dead socket from a crash is no obstacle.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let Instance::First(requests) = claim(&socket) else {
            panic!("nobody else runs");
        };
        let second = thread::spawn({
            let socket = socket.clone();
            move || matches!(claim(&socket), Instance::Second)
        });
        shown(requests.recv_blocking().unwrap());
        assert!(second.join().unwrap());

        // One that quits instead of answering gets replaced.
        let third = thread::spawn({
            let socket = socket.clone();
            move || matches!(claim(&socket), Instance::First(_))
        });
        let request = requests.recv_blocking().unwrap();
        std::fs::remove_file(&socket).unwrap();
        drop(request);
        assert!(third.join().unwrap());
    }
}
