//! What the user chose for Phane as a whole, kept in `settings.json`.

use std::path::Path;

use origiri_settings::ThemeChoice;
use serde::{Deserialize, Serialize};

/// Phane's settings. What a file leaves out is the default, and so is every
/// number out of its range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    /// The size of a new character, in pixels.
    pub canvas: [u32; 2],
    /// How many edits can be undone.
    pub undo_steps: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            canvas: [512, 512],
            undo_steps: 100,
        }
    }
}

impl Settings {
    /// The settings stored at `path`; the defaults where there are none.
    pub fn load_from_file(path: &Path) -> Self {
        let stored = std::fs::read_to_string(path).ok();
        let settings: Self = stored
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        settings.in_range()
    }

    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    /// With every number brought into the range it can have.
    pub fn in_range(mut self) -> Self {
        self.canvas = self.canvas.map(|side| side.clamp(16, 16384));
        self.undo_steps = self.undo_steps.clamp(10, 1000);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_file_and_a_broken_one_means_the_defaults() {
        let path = std::env::temp_dir().join(format!("phane-settings-{}.json", std::process::id()));
        let mut settings = Settings::default();
        settings.theme.dark = "catppuccin/mocha".into();
        settings.canvas = [1024, 2048];
        settings.save_to_file(&path).unwrap();
        assert_eq!(Settings::load_from_file(&path), settings);

        std::fs::write(&path, r#"{ "canvas": [0, 99999], "undo_steps": 1 }"#).unwrap();
        let read = Settings::load_from_file(&path);
        assert_eq!((read.canvas, read.undo_steps), ([16, 16384], 10));
        assert_eq!(read.theme, ThemeChoice::default());

        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load_from_file(&path), Settings::default());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Settings::load_from_file(&path), Settings::default());
    }
}
