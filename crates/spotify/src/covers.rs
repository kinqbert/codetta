//! Cover files: from disk if we have them, otherwise from Spotify's image
//! server, which needs no login.

use std::{
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender, bounded, unbounded};
use ureq::{
    Agent,
    tls::{TlsConfig, TlsProvider},
};

const THREADS: usize = 4;
const HOST: &str = "https://i.scdn.co/image";

type Job = ([u8; 20], Sender<Vec<u8>>);

#[derive(Clone)]
pub struct CoverLoader {
    jobs: Sender<Job>,
}

impl CoverLoader {
    pub fn start(folder: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        let (jobs, queue) = unbounded::<Job>();
        let agent: Agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .build(),
            )
            .build()
            .into();
        for _ in 0..THREADS {
            let (queue, agent, folder) = (queue.clone(), agent.clone(), folder.clone());
            thread::Builder::new()
                .name("covers".into())
                .spawn(move || {
                    while let Ok((id, answer)) = queue.recv_blocking() {
                        // Nobody is waiting any more: the row scrolled away.
                        if answer.is_closed() {
                            continue;
                        }
                        if let Some(file) = load(&folder, id, &agent) {
                            answer.try_send(file).ok();
                        }
                    }
                })?;
        }
        Ok(Self { jobs })
    }

    /// The JPEG file arrives on the channel, or the channel closes if there is
    /// none. Drop the receiver to cancel.
    pub fn get(&self, id: [u8; 20]) -> Receiver<Vec<u8>> {
        let (sender, receiver) = bounded(1);
        self.jobs.try_send((id, sender)).ok();
        receiver
    }
}

/// Where Spotify has this cover.
pub fn cover_url(id: [u8; 20]) -> String {
    let mut url = format!("{HOST}/");
    for byte in id {
        write!(url, "{byte:02x}").ok();
    }
    url
}

/// The same cover at 300 pixels instead of 64. Album covers have their size in
/// the first half of the ID. Spotify doesn't promise that, so be ready for the
/// result not to exist.
pub fn larger_cover(id: [u8; 20]) -> [u8; 20] {
    resized(id, [0x1e, 0x02])
}

/// The same at 640 pixels.
pub fn largest_cover(id: [u8; 20]) -> [u8; 20] {
    resized(id, [0xb2, 0x73])
}

fn resized(mut id: [u8; 20], size: [u8; 2]) -> [u8; 20] {
    const SMALL: [u8; 8] = [0xab, 0x67, 0x61, 0x6d, 0x00, 0x00, 0x48, 0x51];
    if id[..8] == SMALL {
        id[6..8].copy_from_slice(&size);
    }
    id
}

fn load(folder: &Path, id: [u8; 20], agent: &Agent) -> Option<Vec<u8>> {
    let url = cover_url(id);
    let name = &url[HOST.len() + 1..];
    let path = folder.join(name);
    if let Ok(file) = fs::read(&path) {
        return Some(file);
    }
    let mut answer = agent.get(&url).call().ok()?;
    let file = answer.body_mut().read_to_vec().ok()?;
    // Renamed into place, so a crash can't leave half a file behind.
    let partial = folder.join(format!("{name}.partial"));
    if fs::write(&partial, &file).is_ok() {
        fs::rename(&partial, &path).ok();
    }
    Some(file)
}
