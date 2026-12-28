//! Where our files live.

use std::{env, path::PathBuf};

pub fn data_dir() -> Option<PathBuf> {
    user_dir(
        "Library/Application Support",
        "XDG_DATA_HOME",
        ".local/share",
    )
}

pub fn cache_dir() -> Option<PathBuf> {
    user_dir("Library/Caches", "XDG_CACHE_HOME", ".cache")
}

fn user_dir(macos: &str, variable: &str, linux: &str) -> Option<PathBuf> {
    let home = || env::home_dir();
    let parent = if cfg!(target_os = "macos") {
        home()?.join(macos)
    } else {
        env::var_os(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| Some(home()?.join(linux)))?
    };
    Some(parent.join("codetta"))
}
