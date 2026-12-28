//! Unpacking, swapping and rolling back Soloist builds. No network.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use codetta_player::install::Installer;

struct Fixture {
    root: PathBuf,
    installer: Installer,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("install")
            .join(name);
        fs::remove_dir_all(&root).ok();
        let installer = Installer::with_any_signer(root.join("app"));
        fs::create_dir_all(root.join("app")).unwrap();
        Self { root, installer }
    }

    /// Packs `release/soloist`, a copy of the given program.
    fn archive(&self, program: &str) -> PathBuf {
        let folder = self.root.join("release");
        fs::create_dir_all(&folder).unwrap();
        fs::copy(program, folder.join("soloist")).unwrap();
        self.pack(&["release"])
    }

    fn pack(&self, args: &[&str]) -> PathBuf {
        let archive = self.root.join("archive.tar.gz");
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .status();
        assert!(packed.unwrap().success());
        archive
    }
}

#[test]
fn installs_updates_and_rolls_back() {
    let fixture = Fixture::new("updates");
    let installer = &fixture.installer;
    let archive = fixture.archive(env!("CARGO_BIN_EXE_fake_soloist"));

    installer.stage(&archive).unwrap();
    installer.activate().unwrap();
    assert!(installer.binary().is_file());
    assert!(!installer.has_staged() && !installer.has_previous());

    fs::write(fixture.root.join("app").join("current/old"), "").unwrap();
    installer.stage(&archive).unwrap();
    installer.activate().unwrap();
    assert!(installer.has_previous());
    assert!(!fixture.root.join("app").join("current/old").exists());

    installer.roll_back().unwrap();
    assert!(fixture.root.join("app").join("current/old").exists());
    assert!(!installer.has_previous());
}

#[test]
fn refuses_builds_that_do_not_run() {
    let fixture = Fixture::new("broken");
    let archive = fixture.archive("/usr/bin/false");
    assert!(fixture.installer.stage(&archive).is_err());
    assert!(!fixture.installer.has_staged());
    assert!(!fixture.root.join("app").join("unpacked").exists());
}

#[test]
fn refuses_paths_that_escape() {
    let fixture = Fixture::new("escape");
    fs::create_dir_all(fixture.root.join("inside")).unwrap();
    fs::write(fixture.root.join("evil"), "").unwrap();
    let archive = fixture.pack(&["-P", "inside/../evil"]);
    assert_eq!(
        fixture.installer.stage(&archive).unwrap_err(),
        "The download has unsafe file paths"
    );
}

#[test]
fn checks_weekly() {
    let fixture = Fixture::new("weekly");
    assert!(fixture.installer.check_is_due());
    fs::write(fixture.root.join("app").join("checked"), "").unwrap();
    assert!(!fixture.installer.check_is_due());
}

#[test]
#[cfg(target_os = "macos")]
fn refuses_builds_from_another_signer() {
    let fixture = Fixture::new("signer");
    let archive = fixture.archive(env!("CARGO_BIN_EXE_fake_soloist"));
    let installer = Installer::new(fixture.root.join("app"));
    let error = installer.stage(&archive).unwrap_err();
    assert!(error.contains("not signed by Spotify"), "{error}");
    assert!(!installer.has_staged());
}
