use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::browser_launcher::AppBrowser;

const DEFAULT_PORT: &str = "7300";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LauncherSettings {
    pub(crate) backend_path: String,
    pub(crate) config_dir: String,
    pub(crate) data_dir: String,
    pub(crate) app_dir: String,
    pub(crate) log_level: LogLevel,
    pub(crate) log_file_path: String,
    pub(crate) bind_mode: BindMode,
    pub(crate) port: String,
    pub(crate) app_browser: AppBrowser,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            backend_path: default_backend_path(),
            config_dir: default_config_dir_path(),
            data_dir: default_data_dir_path(),
            app_dir: default_app_dir_path(),
            log_level: LogLevel::Info,
            log_file_path: default_log_file_path(),
            bind_mode: BindMode::LocalhostOnly,
            port: DEFAULT_PORT.to_string(),
            app_browser: AppBrowser::default_for_os(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub(crate) const ALL: [LogLevel; 5] = [
        LogLevel::Trace,
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
    ];

    pub(crate) fn as_arg(self) -> &'static str {
        match self {
            LogLevel::Trace => "trace",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_arg())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BindMode {
    #[default]
    LocalhostOnly,
    Open,
}

impl BindMode {
    pub(crate) const ALL: [BindMode; 2] = [BindMode::LocalhostOnly, BindMode::Open];

    pub(crate) fn bind_ip(self) -> &'static str {
        match self {
            BindMode::LocalhostOnly => "127.0.0.1",
            BindMode::Open => "0.0.0.0",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            BindMode::LocalhostOnly => "localhost only",
            BindMode::Open => "open",
        }
    }
}

impl fmt::Display for BindMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

pub(crate) fn default_backend_path() -> String {
    let executable_name = if cfg!(windows) {
        "log73-backend.exe"
    } else {
        "log73-backend"
    };

    let mut candidates = vec![log73_paths::backend_path(log73_paths::app_root())];

    if let Ok(current_executable) = std::env::current_exe()
        && let Some(executable_dir) = current_executable.parent()
    {
        candidates.push(executable_dir.join(executable_name));
        candidates.push(executable_dir.join("..").join(executable_name));
    }

    if let Ok(current_dir) = std::env::current_dir() {
        candidates.push(
            current_dir
                .join("target")
                .join("debug")
                .join(executable_name),
        );
        candidates.push(current_dir.join(executable_name));
    }

    choose_existing_or_first(candidates)
}

pub(crate) fn default_config_dir_path() -> String {
    log73_paths::config_dir().to_string_lossy().into_owned()
}

pub(crate) fn default_data_dir_path() -> String {
    log73_paths::data_dir().to_string_lossy().into_owned()
}

pub(crate) fn default_app_dir_path() -> String {
    log73_paths::app_root().to_string_lossy().into_owned()
}

pub(crate) fn default_log_file_path() -> String {
    log73_paths::log_file_path(log73_paths::data_dir())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn choose_existing_or_first(candidates: Vec<PathBuf>) -> String {
    if let Some(existing) = candidates.iter().find(|path| path.exists()) {
        return existing.to_string_lossy().into_owned();
    }

    if let Some(first) = candidates.first() {
        return first.to_string_lossy().into_owned();
    }

    if cfg!(windows) {
        "log73-backend.exe".to_string()
    } else {
        "log73-backend".to_string()
    }
}

pub(crate) fn launcher_config_dir() -> PathBuf {
    log73_paths::config_dir()
}

pub(crate) fn settings_file_path() -> PathBuf {
    launcher_config_dir().join("launcher-settings.toml")
}

pub(crate) fn load_settings_or_default() -> LauncherSettings {
    load_settings_or_default_from_path(&settings_file_path())
}

pub(crate) fn load_settings_or_default_from_path(path: &Path) -> LauncherSettings {
    let settings = LauncherSettings::default();

    let Ok(contents) = fs::read_to_string(path) else {
        return settings;
    };

    match toml::from_str::<LauncherSettings>(&contents) {
        Ok(mut loaded) => {
            if loaded.backend_path.trim().is_empty() {
                loaded.backend_path = default_backend_path();
            }
            if loaded.config_dir.trim().is_empty() {
                loaded.config_dir = default_config_dir_path();
            }
            if loaded.data_dir.trim().is_empty() {
                loaded.data_dir = default_data_dir_path();
            }
            if loaded.app_dir.trim().is_empty() {
                loaded.app_dir = default_app_dir_path();
            }
            if loaded.log_file_path.trim().is_empty() {
                loaded.log_file_path = default_log_file_path();
            }
            if loaded.port.trim().is_empty() {
                loaded.port = DEFAULT_PORT.to_string();
            }
            loaded
        }
        Err(error) => {
            warn!(%error, "failed to parse launcher settings");
            settings
        }
    }
}

pub(crate) fn save_settings_to_path(
    settings: &LauncherSettings,
    path: &Path,
) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("settings path has no parent directory".to_string());
    };

    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let serialized = toml::to_string_pretty(settings).map_err(|error| error.to_string())?;
    fs::write(path, serialized).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_path(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "log73-launcher-settings-tests-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&base);
        base.join("launcher-settings.toml")
    }

    #[test]
    fn save_and_load_settings_round_trip_custom_values() {
        let path = temp_settings_path("round-trip");
        let settings = LauncherSettings {
            backend_path: "/tmp/backend".to_string(),
            config_dir: "/tmp/config".to_string(),
            data_dir: "/tmp/data".to_string(),
            app_dir: "/tmp/app".to_string(),
            log_level: LogLevel::Debug,
            log_file_path: "/tmp/log73.log".to_string(),
            bind_mode: BindMode::Open,
            port: "8123".to_string(),
            app_browser: AppBrowser::Edge,
        };

        save_settings_to_path(&settings, &path).expect("settings save succeeds");
        let loaded = load_settings_or_default_from_path(&path);

        assert_eq!(loaded.backend_path, settings.backend_path);
        assert_eq!(loaded.config_dir, settings.config_dir);
        assert_eq!(loaded.data_dir, settings.data_dir);
        assert_eq!(loaded.app_dir, settings.app_dir);
        assert_eq!(loaded.log_level, settings.log_level);
        assert_eq!(loaded.log_file_path, settings.log_file_path);
        assert_eq!(loaded.bind_mode, settings.bind_mode);
        assert_eq!(loaded.port, settings.port);
        assert_eq!(loaded.app_browser, settings.app_browser);

        let _ = fs::remove_file(path);
    }
}
