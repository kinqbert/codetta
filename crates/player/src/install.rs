//! Downloads Soloist from Spotify and keeps it current. Uses the system's
//! `curl` and `tar`, so the app needs no HTTP or archive code of its own.
//!
//! A new build waits in `staged` until [`Installer::activate`] swaps it in. The
//! old one stays in `previous` until [`Installer::keep`] or
//! [`Installer::roll_back`].

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use crate::soloist::{create_private_dir, last_line};

const HOST: &str = "https://soloist-builds.spotifycdn.com";
const CHECK_EVERY: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const BINARY: &str = "soloist";
/// Spotify's Apple team ID. Its desktop app is signed by the same team.
const SPOTIFY_TEAM: &str = "2FNC3A47ZF";

#[derive(Clone, Debug)]
pub struct Installer {
    dir: PathBuf,
    /// Checked on macOS only: Linux builds carry no signature.
    signer: Option<&'static str>,
}

impl Installer {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            signer: Some(SPOTIFY_TEAM),
        }
    }

    /// For tests, where nothing is signed by Spotify.
    pub fn with_any_signer(dir: PathBuf) -> Self {
        Self { dir, signer: None }
    }

    /// Where the active build lives, whether or not it is there yet.
    pub fn binary(&self) -> PathBuf {
        self.dir.join("current").join(BINARY)
    }

    pub fn has_staged(&self) -> bool {
        self.dir.join("staged").exists()
    }

    pub fn has_previous(&self) -> bool {
        self.dir.join("previous").exists()
    }

    pub fn check_is_due(&self) -> bool {
        let checked = fs::metadata(self.dir.join("checked")).and_then(|file| file.modified());
        checked.map_or(true, |time| {
            time.elapsed().is_ok_and(|elapsed| elapsed >= CHECK_EVERY)
        })
    }

    /// Downloads and checks the latest build. Blocks. Returns false when the
    /// active build is already the latest, unless `force` is set.
    pub fn fetch(&self, force: bool) -> Result<bool, String> {
        let name = archive_name().ok_or("Spotify has no Soloist build for this computer")?;
        create_private_dir(&self.dir).map_err(text)?;
        let archive = self.dir.join("download.tar.gz");
        let new_etag = self.dir.join("etag.new");
        let etag = self.dir.join("etag");

        // No `--location`: a redirect must fail, not lead to another host.
        let mut curl = Command::new("curl");
        curl.args(["--silent", "--show-error", "--fail", "--proto", "=https"])
            .args(["--connect-timeout", "15", "--max-time", "900"])
            .args(["--write-out", "%{http_code}"])
            .arg("--etag-save")
            .arg(&new_etag)
            .arg("--output")
            .arg(&archive);
        if !force && self.binary().exists() && etag.exists() {
            curl.arg("--etag-compare").arg(&etag);
        }
        let output = run(curl.arg(format!("{HOST}/{name}")))
            .map_err(|reason| format!("Download failed: {reason}"))?;

        let staged = match &*output.stdout {
            b"200" => {
                let staged = self.stage(&archive);
                fs::remove_file(&archive).ok();
                staged?;
                fs::rename(&new_etag, &etag).map_err(text)?;
                true
            }
            b"304" => false,
            code => {
                let code = String::from_utf8_lossy(code);
                return Err(format!("Download failed: unexpected answer {code}"));
            }
        };
        fs::write(self.dir.join("checked"), "").map_err(text)?;
        Ok(staged)
    }

    /// Unpacks an archive, makes sure it holds a working Soloist, and stages it.
    pub fn stage(&self, archive: &Path) -> Result<(), String> {
        let unpacked = self.dir.join("unpacked");
        remove(&unpacked).map_err(text)?;
        create_private_dir(&unpacked).map_err(text)?;
        let result = self.stage_from(archive, &unpacked);
        remove(&unpacked).ok();
        result
    }

    fn stage_from(&self, archive: &Path, unpacked: &Path) -> Result<(), String> {
        let list = run(Command::new("tar").arg("-tzf").arg(archive))?;
        let list = String::from_utf8_lossy(&list.stdout);
        if list
            .lines()
            .any(|path| path.starts_with('/') || path.split('/').any(|part| part == ".."))
        {
            return Err("The download has unsafe file paths".into());
        }
        run(Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(unpacked))?;

        let binary = find(unpacked).ok_or("The download has no Soloist in it")?;
        if cfg!(target_os = "macos") {
            let mut codesign = Command::new("codesign");
            codesign.args(["--verify", "--strict"]);
            if let Some(team) = self.signer {
                codesign.arg("-R").arg(format!(
                    "=anchor apple generic and certificate leaf[subject.OU] = \"{team}\""
                ));
            }
            run(codesign.arg(&binary))
                .map_err(|reason| format!("The download is not signed by Spotify: {reason}"))?;
        }
        run(Command::new(&binary).arg("--version"))
            .map_err(|reason| format!("The downloaded Soloist does not run: {reason}"))?;

        let staged = self.dir.join("staged");
        remove(&staged).map_err(text)?;
        let folder = binary.parent().unwrap_or(unpacked);
        fs::rename(folder, staged).map_err(text)
    }

    /// Swaps the staged build in. Soloist must not be running.
    pub fn activate(&self) -> io::Result<()> {
        let [staged, current, previous] = self.folders();
        if current.exists() {
            remove(&previous)?;
            fs::rename(&current, &previous)?;
        }
        fs::rename(staged, current)
    }

    /// The active build works, so the previous one can go.
    pub fn keep(&self) {
        remove(&self.dir.join("previous")).ok();
    }

    /// Goes back to the previous build. Soloist must not be running.
    pub fn roll_back(&self) -> io::Result<()> {
        let [_, current, previous] = self.folders();
        remove(&current)?;
        fs::rename(previous, current)
    }

    fn folders(&self) -> [PathBuf; 3] {
        ["staged", "current", "previous"].map(|name| self.dir.join(name))
    }
}

fn archive_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("soloist_release_osx_arm64.tar.gz"),
        ("linux", "aarch64") => Some("soloist_release_arm64.tar.gz"),
        ("linux", "arm") => Some("soloist_release_arm32.tar.gz"),
        ("linux", "x86_64") => Some("soloist_release_x86_64.tar.gz"),
        _ => None,
    }
}

/// Looks at the top level and one folder down.
fn find(dir: &Path) -> Option<PathBuf> {
    let is_file = |path: &PathBuf| path.symlink_metadata().is_ok_and(|data| data.is_file());
    let folders = fs::read_dir(dir).ok()?.flatten().map(|entry| entry.path());
    std::iter::once(dir.to_owned())
        .chain(folders)
        .map(|folder| folder.join(BINARY))
        .find(is_file)
}

fn run(command: &mut Command) -> Result<Output, String> {
    let output = command.output().map_err(|error| {
        let program = command.get_program().to_string_lossy();
        format!("could not run {program}: {error}")
    })?;
    if output.status.success() {
        return Ok(output);
    }
    let reason = last_line(&String::from_utf8_lossy(&output.stderr));
    Err(reason.unwrap_or_else(|| output.status.to_string()))
}

fn remove(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn text(error: io::Error) -> String {
    error.to_string()
}
