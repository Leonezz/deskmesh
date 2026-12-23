use crate::app::Language;
use deskmesh_protocol::{DeskMeshPaths, atomic_write};
use gpui_kit::WindowAppearance;
use gpui_kit::component::ThemeMode;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn resolve(self, system: WindowAppearance) -> ThemeMode {
        match self {
            Self::System => system.into(),
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interval {
    Manual,
    TwoSeconds,
    #[default]
    FiveSeconds,
    TenSeconds,
}

impl Interval {
    pub fn period(self) -> Option<Duration> {
        Some(Duration::from_secs(match self {
            Self::Manual => return None,
            Self::TwoSeconds => 2,
            Self::FiveSeconds => 5,
            Self::TenSeconds => 10,
        }))
    }
}

/// Only desktop preferences belong here. Authorization and pairing state are
/// managed by their respective services and never restored from this file.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub appearance: Appearance,
    pub language: Option<Language>,
    pub interval: Interval,
    pub hide_code: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveState {
    Loaded,
    Saved,
    ReadError,
    WriteError,
}

impl Preferences {
    pub fn path() -> PathBuf {
        DeskMeshPaths::data_root().join("desktop.json")
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }

    pub fn write(self, path: &Path) -> io::Result<()> {
        atomic_write(path, &serde_json::to_vec_pretty(&self)?, true)
    }

    pub fn locale(self) -> Language {
        self.language.unwrap_or_else(|| {
            if sys_locale::get_locale().is_some_and(|locale| locale.starts_with("zh")) {
                Language::Chinese
            } else {
                Language::English
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_opt_in_and_roundtrip_without_runtime_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let mut prefs = Preferences::read(&path).unwrap();
        assert!(!path.exists());
        assert_eq!(prefs.interval.period(), Some(Duration::from_secs(5)));
        prefs.language = Some(Language::Chinese);
        prefs.appearance = Appearance::Dark;
        prefs.interval = Interval::Manual;
        prefs.hide_code = true;
        prefs.write(&path).unwrap();
        assert_eq!(Preferences::read(&path).unwrap(), prefs);
        prefs.write(&path).unwrap();
        assert!(prefs.interval.period().is_none());
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(data.as_object().unwrap().len(), 4);
    }

    #[test]
    fn missing_fields_are_defaulted_and_corruption_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        std::fs::write(&path, br#"{"hide_code":true}"#).unwrap();
        assert_eq!(
            Preferences::read(&path).unwrap(),
            Preferences {
                hide_code: true,
                ..Default::default()
            }
        );
        std::fs::write(&path, b"{").unwrap();
        assert!(Preferences::read(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        assert!(Preferences::default().write(dir.path()).is_err());
    }
}
