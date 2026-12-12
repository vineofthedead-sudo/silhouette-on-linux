//! Application settings and standard locations.
//!
//! Config lives in `~/.config/shadowbox-studio/settings.toml`, user data (library, device and
//! material tables) in `~/.local/share/shadowbox-studio/`, caches in `~/.cache/shadowbox-studio/`.
//! Directories left by the project's earlier name (`silhouette-studio`) are moved over once by
//! [`AppPaths::migrate_legacy`].

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

pub const APP_DIR_NAME: &str = "shadowbox-studio";
/// Directory name used before the project was renamed Shadowbox Studio.
pub const LEGACY_APP_DIR_NAME: &str = "silhouette-studio";
const SETTINGS_FILE: &str = "settings.toml";
const MAX_RECENT: usize = 12;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not determine a home directory")]
    NoHome,
    #[error("I/O error on {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("invalid settings file {path}: {source}")]
    Parse { path: PathBuf, source: toml::de::Error },
    #[error("could not serialise settings: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Resolved directories. Construct with [`AppPaths::from_system`] or [`AppPaths::with_root`] (tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    pub fn from_system() -> Result<Self, ConfigError> {
        Self::system_dirs(APP_DIR_NAME)
    }

    fn system_dirs(name: &str) -> Result<Self, ConfigError> {
        // Empty qualifier/organisation gives plain XDG names: ~/.config/shadowbox-studio etc.
        let dirs = ProjectDirs::from("", "", name).ok_or(ConfigError::NoHome)?;
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            data_dir: dirs.data_dir().to_path_buf(),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Moves the config, data and cache directories of the earlier `silhouette-studio` name to
    /// the current ones, but only where the new directory does not exist yet. Returns the
    /// directories that were moved; a failed move is skipped and leaves the old one in place.
    pub fn migrate_legacy() -> Vec<PathBuf> {
        match (Self::system_dirs(LEGACY_APP_DIR_NAME), Self::from_system()) {
            (Ok(old), Ok(new)) => old.migrate_into(&new),
            _ => Vec::new(),
        }
    }

    fn migrate_into(&self, new: &AppPaths) -> Vec<PathBuf> {
        let pairs = [(&self.config_dir, &new.config_dir), (&self.data_dir, &new.data_dir), (&self.cache_dir, &new.cache_dir)];
        let mut moved = Vec::new();
        for (from, to) in pairs {
            if from == to || !from.is_dir() || to.exists() {
                continue;
            }
            let parent_ok = to.parent().is_none_or(|p| fs::create_dir_all(p).is_ok());
            if parent_ok && fs::rename(from, to).is_ok() {
                moved.push(to.clone());
            }
        }
        moved
    }

    /// All directories under one root; used by tests and portable mode.
    pub fn with_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join(SETTINGS_FILE)
    }

    pub fn library_dir(&self) -> PathBuf {
        self.data_dir.join("library")
    }

    pub fn devices_file(&self) -> PathBuf {
        self.data_dir.join("devices.toml")
    }

    pub fn materials_file(&self) -> PathBuf {
        self.data_dir.join("materials.toml")
    }

    pub fn ensure(&self) -> Result<(), ConfigError> {
        for dir in [&self.config_dir, &self.data_dir, &self.cache_dir, &self.library_dir()] {
            fs::create_dir_all(dir).map_err(|source| ConfigError::Io { path: dir.clone(), source })?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Units {
    #[default]
    Mm,
    Inch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub units: Units,
    pub theme: Theme,
    /// Default media name (matches a mat preset such as `12x12`).
    pub default_media: String,
    pub show_grid: bool,
    pub grid_spacing_mm: f64,
    pub snap_to_grid: bool,
    /// Flattening tolerance in mm used for booleans and offsets.
    pub curve_tolerance_mm: f64,
    /// Last selected cutter (USB `vid:pid` or `virtual`).
    pub last_device: Option<String>,
    pub recent_files: Vec<PathBuf>,
    /// Size of the whole interface (menus, panels, text) as a factor of the system size. Always
    /// read through [`Settings::ui_scale`], which clamps it to [`UI_SCALE_MIN`]..=[`UI_SCALE_MAX`].
    pub ui_scale: f32,
    pub show_rulers: bool,
    pub show_guides: bool,
    /// Snap moved objects to guides, the page and other objects.
    pub smart_snapping: bool,
}

pub const UI_SCALE_MIN: f32 = 0.75;
pub const UI_SCALE_MAX: f32 = 2.0;
/// Interface sizes offered in View → UI Scale and stepped through by the shortcuts.
pub const UI_SCALE_PRESETS: [f32; 8] = [0.8, 0.9, 1.0, 1.15, 1.25, 1.5, 1.75, 2.0];

/// Forces a UI scale into the supported range; anything that is not a number becomes `1.0`.
pub fn clamp_ui_scale(scale: f32) -> f32 {
    if scale.is_finite() { scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX) } else { 1.0 }
}

/// The next preset above (`up`) or below the current scale, staying at the ends of the list.
pub fn step_ui_scale(current: f32, up: bool) -> f32 {
    let c = clamp_ui_scale(current);
    let next = if up {
        UI_SCALE_PRESETS.iter().copied().find(|p| *p > c + 1e-3)
    } else {
        UI_SCALE_PRESETS.iter().rev().copied().find(|p| *p < c - 1e-3)
    };
    next.unwrap_or(if up { UI_SCALE_PRESETS[UI_SCALE_PRESETS.len() - 1] } else { UI_SCALE_PRESETS[0] })
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            units: Units::Mm,
            theme: Theme::System,
            default_media: "12x12".into(),
            show_grid: true,
            grid_spacing_mm: 10.0,
            snap_to_grid: false,
            curve_tolerance_mm: 0.02,
            last_device: None,
            recent_files: Vec::new(),
            ui_scale: 1.0,
            show_rulers: true,
            show_guides: true,
            smart_snapping: true,
        }
    }
}

impl Settings {
    /// The stored UI scale, clamped to the supported range.
    pub fn ui_scale(&self) -> f32 {
        clamp_ui_scale(self.ui_scale)
    }

    pub fn set_ui_scale(&mut self, scale: f32) {
        self.ui_scale = clamp_ui_scale(scale);
    }

    /// Loads settings; a missing file yields defaults.
    pub fn load(paths: &AppPaths) -> Result<Self, ConfigError> {
        let path = paths.settings_file();
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|source| ConfigError::Parse { path, source }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Io { path, source }),
        }
    }

    /// Writes atomically (temp file + rename) so a crash never leaves a truncated file.
    pub fn save(&self, paths: &AppPaths) -> Result<(), ConfigError> {
        paths.ensure()?;
        let path = paths.settings_file();
        let tmp = path.with_extension("toml.tmp");
        let text = toml::to_string_pretty(self)?;
        fs::write(&tmp, text).map_err(|source| ConfigError::Io { path: tmp.clone(), source })?;
        fs::rename(&tmp, &path).map_err(|source| ConfigError::Io { path, source })?;
        Ok(())
    }

    pub fn push_recent(&mut self, file: impl Into<PathBuf>) {
        let file = file.into();
        self.recent_files.retain(|f| f != &file);
        self.recent_files.insert(0, file);
        self.recent_files.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ss-config-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn missing_file_gives_defaults() {
        let paths = AppPaths::with_root(temp_root("missing"));
        assert_eq!(Settings::load(&paths).unwrap(), Settings::default());
    }

    #[test]
    fn roundtrip_and_recent() {
        let root = temp_root("roundtrip");
        let paths = AppPaths::with_root(&root);
        let mut s = Settings { units: Units::Inch, ..Default::default() };
        for i in 0..20 {
            s.push_recent(format!("/tmp/f{i}.studio3"));
        }
        s.push_recent("/tmp/f5.studio3");
        assert_eq!(s.recent_files.len(), MAX_RECENT);
        assert_eq!(s.recent_files[0], PathBuf::from("/tmp/f5.studio3"));
        s.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), s);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ui_scale_is_clamped_stepped_and_persisted() {
        assert_eq!(clamp_ui_scale(0.1), UI_SCALE_MIN);
        assert_eq!(clamp_ui_scale(9.0), UI_SCALE_MAX);
        assert_eq!(clamp_ui_scale(f32::NAN), 1.0);
        assert_eq!(clamp_ui_scale(1.25), 1.25);
        assert_eq!(step_ui_scale(1.0, true), 1.15);
        assert_eq!(step_ui_scale(1.0, false), 0.9);
        assert_eq!(step_ui_scale(2.0, true), 2.0, "the largest preset stays put");
        assert_eq!(step_ui_scale(0.8, false), 0.8, "the smallest preset stays put");
        assert_eq!(step_ui_scale(1.2, true), 1.25, "an in-between value steps to the next preset");
        assert_eq!(step_ui_scale(0.75, true), 0.8);

        let root = temp_root("ui-scale");
        let paths = AppPaths::with_root(&root);
        let mut s = Settings::default();
        assert_eq!(s.ui_scale(), 1.0);
        s.set_ui_scale(1.5);
        s.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap().ui_scale(), 1.5);
        // A hand-edited file with an out-of-range value is clamped when read.
        fs::write(paths.settings_file(), "ui_scale = 7.0\n").unwrap();
        let loaded = Settings::load(&paths).unwrap();
        assert_eq!(loaded.ui_scale(), UI_SCALE_MAX);
        // Files written before these settings existed get the defaults.
        fs::write(paths.settings_file(), "units = \"inch\"\n").unwrap();
        let old = Settings::load(&paths).unwrap();
        assert_eq!((old.ui_scale(), old.show_rulers, old.show_guides, old.smart_snapping), (1.0, true, true, true));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_directories_move_once_and_never_overwrite() {
        let root = temp_root("legacy");
        let old = AppPaths::with_root(root.join("old"));
        let new = AppPaths::with_root(root.join("new"));
        old.ensure().unwrap();
        fs::write(old.settings_file(), "units = \"inch\"\n").unwrap();
        fs::create_dir_all(&new.data_dir).unwrap();
        fs::write(new.data_dir.join("keep"), "mine").unwrap();

        let moved = old.migrate_into(&new);
        assert_eq!(moved, [new.config_dir.clone(), new.cache_dir.clone()]);
        assert_eq!(Settings::load(&new).unwrap().units, Units::Inch);
        assert_eq!(fs::read_to_string(new.data_dir.join("keep")).unwrap(), "mine", "existing data is left alone");
        assert!(old.data_dir.is_dir(), "a directory that was not moved stays in place");
        assert!(old.migrate_into(&new).is_empty(), "nothing left to move");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn system_paths_use_app_name() {
        if let Ok(p) = AppPaths::from_system() {
            assert!(p.config_dir.ends_with(APP_DIR_NAME));
            assert!(p.data_dir.ends_with(APP_DIR_NAME));
        }
    }
}
