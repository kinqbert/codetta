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

fn load(folder: &Path, id: [u8; 20], agent: &Agent) -> Option<Vec<u8>> {
    let name = id.iter().fold(String::new(), |mut name, byte| {
        write!(name, "{byte:02x}").ok();
        name
    });
    let path = folder.join(&name);
    if let Ok(file) = fs::read(&path) {
        return Some(file);
    }
    let mut answer = agent.get(format!("{HOST}/{name}")).call().ok()?;
    let file = answer.body_mut().read_to_vec().ok()?;
    // Renamed into place, so a crash can't leave half a file behind.
    let partial = folder.join(format!("{name}.partial"));
    if fs::write(&partial, &file).is_ok() {
        fs::rename(&partial, &path).ok();
    }
    Some(file)
}
