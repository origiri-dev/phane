//! Where Phane keeps its settings: the OS-standard config directory
//! (`~/.config/phane` on Linux, `%APPDATA%\origiri\phane\config` on Windows).

use std::path::PathBuf;

use directories::ProjectDirs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
}

impl AppPaths {
    /// The OS-standard directories, or `None` when the OS reports no home.
    pub fn resolve() -> Option<Self> {
        let dirs = ProjectDirs::from("org", "origiri", "phane")?;
        Some(Self {
            config_dir: dirs.config_dir().to_path_buf(),
        })
    }

    /// Creates the directories, so files can be written into them.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.config_dir)
    }

    /// What the user chose.
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// The user's keymap.
    pub fn keymap_path(&self) -> PathBuf {
        self.config_dir.join("keymap.json")
    }

    /// The pane layout.
    pub fn workspace_path(&self) -> PathBuf {
        self.config_dir.join("workspace.json")
    }
}
