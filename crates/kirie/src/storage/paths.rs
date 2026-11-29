//! Where Kirie keeps its own files. Tests get no folders, so they never read or change what the
//! user's Kirie keeps.

use std::path::{Path, PathBuf};

use directories::BaseDirs;

/// `~/.config/kirie/<name>`: what the user chose.
pub fn config(name: &str) -> Option<PathBuf> {
    dirs().map(|dirs| dirs.config_dir().join("kirie").join(name))
}

/// `~/.local/state/kirie/<name>`: what Kirie remembers from one run to the next.
pub fn state(name: &str) -> Option<PathBuf> {
    let dirs = dirs()?;
    let state = dirs
        .state_dir()
        .map_or_else(|| dirs.data_local_dir().to_path_buf(), Path::to_path_buf);
    Some(state.join("kirie").join(name))
}

fn dirs() -> Option<BaseDirs> {
    if cfg!(test) {
        return None;
    }
    BaseDirs::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_get_no_folders() {
        assert_eq!(config("settings.ron"), None);
        assert_eq!(state("drawing.ron"), None);
    }
}
