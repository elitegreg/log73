use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use tracing::{info, warn};

use crate::settings::{LauncherSettings, launcher_config_dir};

const APP_WINDOW_SIZE: &str = "1600,900";
#[cfg(all(unix, not(target_os = "macos")))]
const LINUX_CHROME_COMMANDS: &[&str] = &["google-chrome", "google-chrome-stable", "chrome"];
#[cfg(all(unix, not(target_os = "macos")))]
const LINUX_CHROMIUM_COMMANDS: &[&str] = &["chromium-browser", "chromium"];
#[cfg(all(unix, not(target_os = "macos")))]
const LINUX_EDGE_COMMANDS: &[&str] = &[
    "microsoft-edge",
    "microsoft-edge-stable",
    "microsoft-edge-beta",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AppBrowser {
    Chrome,
    Chromium,
    Edge,
}

impl AppBrowser {
    pub(crate) const ALL: [AppBrowser; 3] =
        [AppBrowser::Chrome, AppBrowser::Chromium, AppBrowser::Edge];

    pub(crate) fn default_for_os() -> Self {
        #[cfg(target_os = "linux")]
        {
            AppBrowser::Chromium
        }

        #[cfg(not(target_os = "linux"))]
        {
            AppBrowser::Chrome
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            AppBrowser::Chrome => "chrome",
            AppBrowser::Chromium => "chromium",
            AppBrowser::Edge => "edge",
        }
    }

    pub(crate) fn profile_dir_name(self) -> &'static str {
        self.label()
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn windows_start_target(self) -> &'static str {
        match self {
            AppBrowser::Chrome => "chrome",
            AppBrowser::Chromium => "chromium",
            AppBrowser::Edge => "msedge",
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn macos_app_name(self) -> &'static str {
        match self {
            AppBrowser::Chrome => "Google Chrome",
            AppBrowser::Chromium => "Chromium",
            AppBrowser::Edge => "Microsoft Edge",
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn linux_commands(self) -> &'static [&'static str] {
        match self {
            AppBrowser::Chrome => LINUX_CHROME_COMMANDS,
            AppBrowser::Chromium => LINUX_CHROMIUM_COMMANDS,
            AppBrowser::Edge => LINUX_EDGE_COMMANDS,
        }
    }
}

impl Default for AppBrowser {
    fn default() -> Self {
        AppBrowser::default_for_os()
    }
}

impl fmt::Display for AppBrowser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

pub(crate) fn open_default_browser(settings: &LauncherSettings) -> Result<String, String> {
    let url = app_url(settings)?;
    info!(%url, "opening default browser");
    open::that(&url).map_err(|error| error.to_string())?;
    Ok(format!("Opened app in default browser: {url}"))
}

pub(crate) fn open_browser_app_mode(settings: &LauncherSettings) -> Result<String, String> {
    let url = app_url(settings)?;

    info!(browser = %settings.app_browser, %url, "opening browser app mode");

    let _ = launch_app_mode(settings.app_browser, &url)?;
    Ok(format!("Opened app mode in {}.", settings.app_browser))
}

pub(crate) fn launch_app_mode(browser: AppBrowser, url: &str) -> Result<PathBuf, String> {
    let app_arg = format!("--app={url}");
    let size_arg = format!("--window-size={APP_WINDOW_SIZE}");
    let new_window_arg = "--new-window";

    #[cfg(target_os = "windows")]
    {
        let profile_dir = browser_user_data_dir(browser);
        fs::create_dir_all(&profile_dir).map_err(|error| error.to_string())?;
        let user_data_arg = format!("--user-data-dir={}", profile_dir.to_string_lossy());

        let status = Command::new("cmd")
            .arg("/C")
            .arg("start")
            .arg("")
            .arg(browser.windows_start_target())
            .arg(new_window_arg)
            .arg(&app_arg)
            .arg(&size_arg)
            .arg(&user_data_arg)
            .status()
            .map_err(|error| format!("failed to launch app mode on windows: {error}"))?;

        if !status.success() {
            return Err(format!("windows start command exited with status {status}"));
        }

        return Ok(profile_dir);
    }

    #[cfg(target_os = "macos")]
    {
        let profile_dir = browser_user_data_dir(browser);
        fs::create_dir_all(&profile_dir).map_err(|error| error.to_string())?;
        let user_data_arg = format!("--user-data-dir={}", profile_dir.to_string_lossy());

        let status = Command::new("open")
            .arg("-a")
            .arg(browser.macos_app_name())
            .arg("--args")
            .arg(new_window_arg)
            .arg(&app_arg)
            .arg(&size_arg)
            .arg(&user_data_arg)
            .status()
            .map_err(|error| format!("failed to launch app mode on macos: {error}"))?;

        if !status.success() {
            return Err(format!("macos open command exited with status {status}"));
        }

        return Ok(profile_dir);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let commands = browser.linux_commands();
        let mut errors = Vec::new();

        for command_name in commands {
            let profile_dir = linux_user_data_dir_for_command(browser, command_name);
            if let Err(error) = fs::create_dir_all(&profile_dir) {
                let detail = format!("{} profile dir create failed: {}", command_name, error);
                warn!(%detail);
                errors.push(detail);
                continue;
            }

            let user_data_arg = format!("--user-data-dir={}", profile_dir.to_string_lossy());
            info!(
                command_name,
                new_window_arg, app_arg, size_arg, "trying Linux browser app mode"
            );

            let spawn_result = Command::new(command_name)
                .arg(new_window_arg)
                .arg(&app_arg)
                .arg(&size_arg)
                .arg(&user_data_arg)
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn();

            match spawn_result {
                Ok(mut child) => {
                    std::thread::sleep(Duration::from_millis(250));
                    match child.try_wait() {
                        Ok(Some(status)) if !status.success() => {
                            let detail = format!(
                                "{} exited immediately with status {}",
                                command_name, status
                            );
                            warn!(%detail);
                            errors.push(detail);
                        }
                        Ok(Some(status)) => {
                            info!(command_name, %status, "browser app mode launched and exited quickly");
                            return Ok(profile_dir);
                        }
                        Ok(None) => {
                            info!(command_name, pid = child.id(), "browser app mode launched");
                            return Ok(profile_dir);
                        }
                        Err(error) => {
                            let detail = format!(
                                "{} launched but status check failed: {}",
                                command_name, error
                            );
                            warn!(%detail);
                            errors.push(detail);
                        }
                    }
                }
                Err(error) => {
                    let detail = format!("{} spawn failed: {}", command_name, error);
                    warn!(%detail);
                    errors.push(detail);
                }
            }
        }

        return Err(format!(
            "failed to launch {} app mode on linux; tried [{}]; errors: {}",
            browser,
            commands.join(", "),
            errors.join(" | ")
        ));
    }

    #[allow(unreachable_code)]
    Err("app mode launch is not supported on this platform".to_string())
}

pub(crate) fn app_url(settings: &LauncherSettings) -> Result<String, String> {
    let port = parse_port(&settings.port)?;
    Ok(format!("http://127.0.0.1:{port}"))
}

pub(crate) fn parse_port(port_text: &str) -> Result<u16, String> {
    let trimmed = port_text.trim();
    if trimmed.is_empty() {
        return Err("Port is required.".to_string());
    }

    let port = trimmed
        .parse::<u16>()
        .map_err(|_| "Port must be a number between 1 and 65535.".to_string())?;

    if port == 0 {
        return Err("Port must be between 1 and 65535.".to_string());
    }

    Ok(port)
}

pub(crate) fn browser_user_data_dir(browser: AppBrowser) -> PathBuf {
    launcher_config_dir().join(browser.profile_dir_name())
}

pub(crate) fn effective_browser_user_data_dir(browser: AppBrowser) -> PathBuf {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(profile_dir) = detect_snap_profile_dir_for_browser(browser) {
            return profile_dir;
        }
    }

    browser_user_data_dir(browser)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn linux_user_data_dir_for_command(browser: AppBrowser, command_name: &str) -> PathBuf {
    if let Some(snap_package) = snap_package_name_for_command(command_name) {
        return snap_browser_user_data_dir(&snap_package, browser);
    }

    browser_user_data_dir(browser)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn detect_snap_profile_dir_for_browser(browser: AppBrowser) -> Option<PathBuf> {
    browser
        .linux_commands()
        .iter()
        .find_map(|command_name| snap_package_name_for_command(command_name))
        .map(|snap_package| snap_browser_user_data_dir(&snap_package, browser))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn snap_browser_user_data_dir(snap_package: &str, browser: AppBrowser) -> PathBuf {
    if let Some(home_dir) = std::env::var_os("HOME").map(PathBuf::from) {
        return home_dir
            .join("snap")
            .join(snap_package)
            .join("common")
            .join(format!("log73-profile-{}", browser.label()));
    }

    browser_user_data_dir(browser)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn snap_package_name_for_command(command_name: &str) -> Option<String> {
    let resolved = resolve_command_in_path(command_name)?;

    if resolved.starts_with(Path::new("/snap/bin")) {
        return resolved
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string);
    }

    if command_name == "chromium-browser"
        && let Ok(wrapper_contents) = fs::read_to_string(&resolved)
        && (wrapper_contents.contains("/snap/bin/chromium")
            || wrapper_contents.contains("snap run chromium"))
    {
        return Some("chromium".to_string());
    }

    None
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn resolve_command_in_path(command_name: &str) -> Option<PathBuf> {
    if command_name.contains('/') {
        let path = PathBuf::from(command_name);
        return path.is_file().then_some(path);
    }

    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|directory| directory.join(command_name))
        .find(|candidate| candidate.is_file())
}
