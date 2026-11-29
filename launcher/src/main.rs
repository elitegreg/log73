#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod backend_runner;
mod browser_launcher;
mod settings;

use iced::widget::image::Handle as ImageHandle;
use iced::widget::{
    Image, button, column, container, opaque, pick_list, row, scrollable, stack, text, text_input,
};
use iced::{Element, Length, Subscription, Task, Theme, application, window};
use shared_child::SharedChild;
use std::fs;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info};
use tracing_subscriber::{EnvFilter, fmt as tracing_fmt, prelude::*};

use crate::backend_runner::{ExitResult, ProcessExit, StopOutcome, attempt_stop, wait_for_exit};
use crate::browser_launcher::{
    AppBrowser, effective_browser_user_data_dir, open_browser_app_mode, open_default_browser,
    parse_port,
};
use crate::settings::{
    BindMode, LauncherSettings, LogLevel, load_settings_or_default, save_settings_to_path,
    settings_file_path,
};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const LAUNCHER_ICON_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../static/log73-icon-512.png"
));
const LAUNCHER_MAIN_ICON_SIZE: f32 = 256.0;
const LAUNCHER_TITLE_TEXT_SIZE: f32 = 32.0;
const LAUNCHER_WINDOW_WIDTH: f32 = 720.0;
const LAUNCHER_WINDOW_HEIGHT: f32 = 420.0;

fn main() -> iced::Result {
    let _log_guard = init_tracing().expect("failed to initialize launcher logging");

    application("log73-launcher", update, view)
        .theme(|_| Theme::Light)
        .style(|_, _| iced::application::Appearance {
            background_color: iced::Color::WHITE,
            text_color: iced::Color::BLACK,
        })
        .window(window::Settings {
            size: iced::Size::new(LAUNCHER_WINDOW_WIDTH, LAUNCHER_WINDOW_HEIGHT),
            icon: launcher_window_icon(),
            ..window::Settings::default()
        })
        .subscription(subscription)
        .exit_on_close_request(false)
        .run_with(|| (Launcher::default(), Task::none()))
}

fn init_tracing() -> std::io::Result<tracing_appender::non_blocking::WorkerGuard> {
    let log_path = log73_paths::launcher_log_file_path(log73_paths::data_dir());
    if let Some(parent) = log_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let file_layer = tracing_fmt::layer().with_writer(writer).with_ansi(false);

    tracing_subscriber::registry()
        .with(EnvFilter::new("info"))
        .with(file_layer)
        .init();

    Ok(guard)
}

fn launcher_window_icon() -> Option<window::Icon> {
    match window::icon::from_file_data(LAUNCHER_ICON_PNG, None) {
        Ok(icon) => Some(icon),
        Err(error) => {
            error!(%error, "failed to decode launcher window icon");
            None
        }
    }
}

fn launcher_image_handle() -> ImageHandle {
    ImageHandle::from_bytes(LAUNCHER_ICON_PNG)
}

#[derive(Debug)]
struct Launcher {
    screen: Screen,
    main_icon: ImageHandle,
    settings: LauncherSettings,
    settings_dirty: bool,
    status: String,
    child: Option<Arc<SharedChild>>,
    active_token: Option<u64>,
    next_token: u64,
    stop_in_progress: bool,
    download_in_progress: Option<DownloadKind>,
    confirm_remove_database: bool,
    pending_close_window: Option<window::Id>,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            screen: Screen::Main,
            main_icon: launcher_image_handle(),
            settings: load_settings_or_default(),
            settings_dirty: false,
            status: "Backend is stopped.".to_string(),
            child: None,
            active_token: None,
            next_token: 1,
            stop_in_progress: false,
            download_in_progress: None,
            confirm_remove_database: false,
            pending_close_window: None,
        }
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if let Some(child) = &self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    Settings,
    Updates,
}

#[derive(Debug, Clone)]
enum Message {
    OpenSettingsPressed,
    OpenUpdatesPressed,
    BackToMainPressed,
    SetDefaultsPressed,
    BackendPathChanged(String),
    ConfigDirPathChanged(String),
    DataDirPathChanged(String),
    AppDirPathChanged(String),
    LogLevelSelected(LogLevel),
    LogFilePathChanged(String),
    BindModeSelected(BindMode),
    PortChanged(String),
    AppBrowserSelected(AppBrowser),
    RemoveLogFilePressed,
    RemoveDatabasePressed,
    ConfirmRemoveDatabasePressed,
    CancelRemoveDatabasePressed,
    StartPressed,
    StopPressed,
    OpenLogPressed,
    OpenInBrowserPressed,
    OpenInAppModePressed,
    OpenActionFinished(ActionOutcome),
    DownloadDxccPressed,
    DownloadSuperCheckPartialPressed,
    DownloadFinished(DownloadOutcome),
    WindowCloseRequested(window::Id),
    BackendExited(ProcessExit),
    StopAttemptFinished(StopOutcome),
}

#[derive(Debug, Clone)]
struct ActionOutcome {
    note: String,
}

#[derive(Debug, Clone)]
struct DownloadOutcome {
    kind: DownloadKind,
    result: Result<PathBuf, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadKind {
    Dxcc,
    SuperCheckPartial,
}

impl DownloadKind {
    fn label(self) -> &'static str {
        match self {
            DownloadKind::Dxcc => "DXCC/Country Database",
            DownloadKind::SuperCheckPartial => "Super Check Partial Database",
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            DownloadKind::Dxcc => "cty.csv",
            DownloadKind::SuperCheckPartial => "MASTER.SCP",
        }
    }

    fn url(self) -> &'static str {
        match self {
            DownloadKind::Dxcc => "https://www.country-files.com/cty/cty.csv",
            DownloadKind::SuperCheckPartial => "https://supercheckpartial.com/downloads/MASTER.SCP",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum OpenAction {
    LogFile,
    Browser,
    BrowserAppMode,
}

fn subscription(_state: &Launcher) -> Subscription<Message> {
    window::close_requests().map(Message::WindowCloseRequested)
}

fn update(state: &mut Launcher, message: Message) -> Task<Message> {
    match message {
        Message::OpenSettingsPressed => {
            state.screen = Screen::Settings;
            Task::none()
        }
        Message::OpenUpdatesPressed => {
            state.screen = Screen::Updates;
            Task::none()
        }
        Message::BackToMainPressed => {
            if state.download_in_progress.is_some() {
                state.status = "Download in progress; please wait.".to_string();
                return Task::none();
            }

            persist_settings_if_dirty(state);
            state.screen = Screen::Main;
            Task::none()
        }
        Message::SetDefaultsPressed => {
            state.settings = LauncherSettings::default();
            state.settings_dirty = true;
            state.status = "Settings reset to defaults.".to_string();
            Task::none()
        }
        Message::BackendPathChanged(path) => {
            state.settings.backend_path = path;
            state.settings_dirty = true;
            Task::none()
        }
        Message::ConfigDirPathChanged(path) => {
            state.settings.config_dir = path;
            state.settings_dirty = true;
            Task::none()
        }
        Message::DataDirPathChanged(path) => {
            state.settings.data_dir = path;
            state.settings_dirty = true;
            Task::none()
        }
        Message::AppDirPathChanged(path) => {
            state.settings.app_dir = path;
            state.settings_dirty = true;
            Task::none()
        }
        Message::LogLevelSelected(level) => {
            state.settings.log_level = level;
            state.settings_dirty = true;
            Task::none()
        }
        Message::LogFilePathChanged(path) => {
            state.settings.log_file_path = path;
            state.settings_dirty = true;
            Task::none()
        }
        Message::BindModeSelected(bind_mode) => {
            state.settings.bind_mode = bind_mode;
            state.settings_dirty = true;
            Task::none()
        }
        Message::PortChanged(port) => {
            state.settings.port = port;
            state.settings_dirty = true;
            Task::none()
        }
        Message::AppBrowserSelected(browser) => {
            state.settings.app_browser = browser;
            state.settings_dirty = true;
            Task::none()
        }
        Message::RemoveLogFilePressed => {
            if !can_remove_files(state) {
                state.status = "Stop the backend before removing files.".to_string();
                return Task::none();
            }

            state.status = match remove_log_file(&state.settings) {
                Ok(note) => note,
                Err(error) => format!("Failed to remove log file: {error}"),
            };
            Task::none()
        }
        Message::RemoveDatabasePressed => {
            if !can_remove_files(state) {
                state.status = "Stop the backend before removing files.".to_string();
            } else {
                state.confirm_remove_database = true;
            }
            Task::none()
        }
        Message::ConfirmRemoveDatabasePressed => {
            state.confirm_remove_database = false;
            if !can_remove_files(state) {
                state.status = "Stop the backend before removing files.".to_string();
                return Task::none();
            }

            state.status = match remove_database(&state.settings) {
                Ok(note) => note,
                Err(error) => format!("Failed to remove database: {error}"),
            };
            Task::none()
        }
        Message::CancelRemoveDatabasePressed => {
            state.confirm_remove_database = false;
            state.status = "Database removal cancelled.".to_string();
            Task::none()
        }
        Message::StartPressed => start_backend(state),
        Message::StopPressed => stop_backend(state),
        Message::OpenLogPressed => Task::perform(
            perform_open_action(state.settings.clone(), OpenAction::LogFile),
            Message::OpenActionFinished,
        ),
        Message::OpenInBrowserPressed => Task::perform(
            perform_open_action(state.settings.clone(), OpenAction::Browser),
            Message::OpenActionFinished,
        ),
        Message::OpenInAppModePressed => Task::perform(
            perform_open_action(state.settings.clone(), OpenAction::BrowserAppMode),
            Message::OpenActionFinished,
        ),
        Message::OpenActionFinished(outcome) => {
            state.status = outcome.note;
            Task::none()
        }
        Message::DownloadDxccPressed => start_download(state, DownloadKind::Dxcc),
        Message::DownloadSuperCheckPartialPressed => {
            start_download(state, DownloadKind::SuperCheckPartial)
        }
        Message::DownloadFinished(outcome) => {
            if state.download_in_progress != Some(outcome.kind) {
                return Task::none();
            }

            state.download_in_progress = None;
            state.status = match outcome.result {
                Ok(path) => format!("Downloaded {} to {}.", outcome.kind.label(), path.display()),
                Err(error) => format!("Failed to download {}: {error}", outcome.kind.label()),
            };
            Task::none()
        }
        Message::WindowCloseRequested(window_id) => {
            info!("window close requested");
            if state.download_in_progress.is_some() {
                state.status = "Download in progress; please wait before closing.".to_string();
                return Task::none();
            }

            persist_settings_if_dirty(state);
            state.pending_close_window = Some(window_id);

            if state.child.is_some() || state.stop_in_progress {
                if state.child.is_some() && !state.stop_in_progress {
                    info!("backend running; stopping backend before closing launcher");
                    state.status = "Stopping backend before exit...".to_string();
                    return stop_backend(state);
                }

                info!("backend stop already in progress; waiting before close");
                Task::none()
            } else {
                info!("backend not running; closing launcher now");
                window::close(window_id)
            }
        }
        Message::BackendExited(event) => handle_backend_exit(state, event),
        Message::StopAttemptFinished(outcome) => handle_stop_outcome(state, outcome),
    }
}

fn start_backend(state: &mut Launcher) -> Task<Message> {
    if state.child.is_some() || state.stop_in_progress {
        return Task::none();
    }

    persist_settings_if_dirty(state);

    let backend_path = state.settings.backend_path.trim();
    if backend_path.is_empty() {
        state.status = "Backend path is required.".to_string();
        return Task::none();
    }

    let port = match parse_port(&state.settings.port) {
        Ok(port) => port,
        Err(error) => {
            state.status = error;
            return Task::none();
        }
    };

    let config_dir = PathBuf::from(state.settings.config_dir.trim());
    if config_dir.as_os_str().is_empty() {
        state.status = "Config directory is required.".to_string();
        return Task::none();
    }

    let data_dir = PathBuf::from(state.settings.data_dir.trim());
    if data_dir.as_os_str().is_empty() {
        state.status = "Data directory is required.".to_string();
        return Task::none();
    }

    let app_dir = PathBuf::from(state.settings.app_dir.trim());
    if app_dir.as_os_str().is_empty() {
        state.status = "App directory is required.".to_string();
        return Task::none();
    }

    if let Err(error) = fs::create_dir_all(&config_dir) {
        state.status = format!("Failed to create config directory: {error}");
        return Task::none();
    }

    if let Err(error) = fs::create_dir_all(&data_dir) {
        state.status = format!("Failed to create data directory: {error}");
        return Task::none();
    }

    let bind_address = format!("{}:{port}", state.settings.bind_mode.bind_ip());
    let backend_binary_path = PathBuf::from(backend_path);
    if !backend_binary_path.is_file() {
        state.status = format!(
            "Backend executable not found: {}",
            backend_binary_path.display()
        );
        return Task::none();
    }

    let mut command = Command::new(&backend_binary_path);
    command
        .arg("--bind")
        .arg(&bind_address)
        .arg("--config-dir")
        .arg(&config_dir)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--app-dir")
        .arg(&app_dir)
        .arg("--log-level")
        .arg(state.settings.log_level.as_arg())
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let log_file_path = state.settings.log_file_path.trim();
    if !log_file_path.is_empty() {
        command.arg("--log-file").arg(log_file_path);
    }

    info!(
        backend_path = %backend_binary_path.display(),
        bind_address,
        config_dir = %config_dir.display(),
        data_dir = %data_dir.display(),
        app_dir = %app_dir.display(),
        log_level = %state.settings.log_level,
        log_file = if log_file_path.is_empty() { "<stdout only>" } else { log_file_path },
        "starting backend"
    );

    match SharedChild::spawn(&mut command) {
        Ok(child) => {
            let child = Arc::new(child);
            let token = state.next_token;
            state.next_token = state.next_token.saturating_add(1);
            state.active_token = Some(token);
            state.child = Some(child.clone());
            state.stop_in_progress = false;
            state.status = format!("Backend is running on {bind_address}.");
            Task::perform(wait_for_exit(child, token), Message::BackendExited)
        }
        Err(error) => {
            state.status = format!("Failed to start backend: {error}");
            Task::none()
        }
    }
}

fn stop_backend(state: &mut Launcher) -> Task<Message> {
    if state.stop_in_progress {
        return Task::none();
    }

    let (Some(child), Some(token)) = (state.child.as_ref(), state.active_token) else {
        return Task::none();
    };

    state.stop_in_progress = true;
    state.status = "Stopping backend...".to_string();
    Task::perform(
        attempt_stop(child.clone(), token),
        Message::StopAttemptFinished,
    )
}

fn start_download(state: &mut Launcher, kind: DownloadKind) -> Task<Message> {
    if state.download_in_progress.is_some() {
        state.status = "Download in progress; please wait.".to_string();
        return Task::none();
    }

    persist_settings_if_dirty(state);

    let data_dir = PathBuf::from(state.settings.data_dir.trim());
    if data_dir.as_os_str().is_empty() {
        state.status = "Data directory is required.".to_string();
        return Task::none();
    }

    state.download_in_progress = Some(kind);
    state.status = format!("Downloading {}...", kind.label());
    Task::perform(
        download_data_file(state.settings.clone(), kind),
        Message::DownloadFinished,
    )
}

fn handle_backend_exit(state: &mut Launcher, event: ProcessExit) -> Task<Message> {
    if state.active_token != Some(event.token) {
        return Task::none();
    }

    state.child = None;
    state.active_token = None;
    state.stop_in_progress = false;

    state.status = match event.result {
        ExitResult::Success => "Backend exited normally.".to_string(),
        ExitResult::Failure(exit_status) => {
            format!("Backend exited with status {exit_status}. See the log files for details.")
        }
        ExitResult::Error(error) => format!("Failed to read backend exit status: {error}"),
    };

    if let Some(window_id) = state.pending_close_window.take() {
        info!("backend stopped; closing launcher window");
        return window::close(window_id);
    }

    Task::none()
}

fn handle_stop_outcome(state: &mut Launcher, outcome: StopOutcome) -> Task<Message> {
    if state.active_token != Some(outcome.token) {
        return Task::none();
    }

    state.status = outcome.note;
    Task::none()
}

async fn download_data_file(settings: LauncherSettings, kind: DownloadKind) -> DownloadOutcome {
    DownloadOutcome {
        kind,
        result: download_data_file_inner(&settings, kind).await,
    }
}

async fn download_data_file_inner(
    settings: &LauncherSettings,
    kind: DownloadKind,
) -> Result<PathBuf, String> {
    let data_dir = PathBuf::from(settings.data_dir.trim());
    if data_dir.as_os_str().is_empty() {
        return Err("data directory is empty".to_string());
    }

    fs::create_dir_all(&data_dir).map_err(|error| {
        format!(
            "failed to create data directory {}: {error}",
            data_dir.display()
        )
    })?;

    let destination = data_dir.join(kind.file_name());
    let temporary = data_dir.join(format!(".{}.download", kind.file_name()));

    info!(
        download = kind.label(),
        url = kind.url(),
        destination = %destination.display(),
        "downloading data file"
    );

    let client = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to initialize downloader: {error}"))?;
    let response = client
        .get(kind.url())
        .send()
        .await
        .map_err(|error| format!("request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("server returned error: {error}"))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("failed to read response: {error}"))?;

    fs::write(&temporary, &bytes).map_err(|error| {
        format!(
            "failed to write temporary file {}: {error}",
            temporary.display()
        )
    })?;

    #[cfg(windows)]
    if destination.exists() {
        if let Err(error) = fs::remove_file(&destination) {
            let _ = fs::remove_file(&temporary);
            return Err(format!(
                "failed to replace existing file {}: {error}",
                destination.display()
            ));
        }
    }

    fs::rename(&temporary, &destination).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!(
            "failed to move downloaded file to {}: {error}",
            destination.display()
        )
    })?;

    Ok(destination)
}

async fn perform_open_action(settings: LauncherSettings, action: OpenAction) -> ActionOutcome {
    let result = match action {
        OpenAction::LogFile => open_log_file(&settings),
        OpenAction::Browser => open_default_browser(&settings),
        OpenAction::BrowserAppMode => open_browser_app_mode(&settings),
    };

    match result {
        Ok(note) => ActionOutcome { note },
        Err(error) => ActionOutcome {
            note: format!("Action failed: {error}"),
        },
    }
}

fn open_log_file(settings: &LauncherSettings) -> Result<String, String> {
    let log_file_path = settings.log_file_path.trim();
    if log_file_path.is_empty() {
        return Err("log file path is empty".to_string());
    }

    let log_file = PathBuf::from(log_file_path);
    if !log_file.exists() {
        return Err(format!("log file does not exist: {}", log_file.display()));
    }

    info!(log_file = %log_file.display(), "opening log file");
    open::that(&log_file).map_err(|error| error.to_string())?;
    Ok(format!("Opened log file: {}", log_file.display()))
}

fn can_remove_files(state: &Launcher) -> bool {
    state.child.is_none() && !state.stop_in_progress
}

fn remove_log_file(settings: &LauncherSettings) -> Result<String, String> {
    let log_file_path = settings.log_file_path.trim();
    if log_file_path.is_empty() {
        return Err("log file path is empty".to_string());
    }

    remove_file(PathBuf::from(log_file_path), "log file")
}

fn remove_database(settings: &LauncherSettings) -> Result<String, String> {
    let data_dir = PathBuf::from(settings.data_dir.trim());
    if data_dir.as_os_str().is_empty() {
        return Err("data directory is empty".to_string());
    }

    remove_file(log73_paths::database_path(data_dir), "database")
}

fn remove_file(path: PathBuf, label: &str) -> Result<String, String> {
    if !path.exists() {
        return Ok(format!("{} is already absent: {}", label, path.display()));
    }

    fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(format!("Removed {}: {}", label, path.display()))
}

fn view(state: &Launcher) -> Element<'_, Message> {
    match state.screen {
        Screen::Main => view_main(state),
        Screen::Settings => view_settings(state),
        Screen::Updates => view_updates(state),
    }
}

fn view_main(state: &Launcher) -> Element<'_, Message> {
    let running = state.child.is_some();
    let can_start = !running && !state.stop_in_progress;
    let can_stop = running && !state.stop_in_progress;
    let can_open_app = running && !state.stop_in_progress;

    let updates_button = button("Updates").on_press(Message::OpenUpdatesPressed);
    let settings_button = button("Settings").on_press(Message::OpenSettingsPressed);

    let start_button = if can_start {
        button("Start").on_press(Message::StartPressed)
    } else {
        button("Start")
    };

    let stop_button = if can_stop {
        button("Stop").on_press(Message::StopPressed)
    } else {
        button("Stop")
    };

    let open_log_button = button("Open log").on_press(Message::OpenLogPressed);

    let open_browser_button = if can_open_app {
        button("Open In Browser").on_press(Message::OpenInBrowserPressed)
    } else {
        button("Open In Browser")
    };

    let open_app_mode_button = if can_open_app {
        button("Open as App").on_press(Message::OpenInAppModePressed)
    } else {
        button("Open as App")
    };

    let backend_state = if running {
        "running"
    } else if state.stop_in_progress {
        "stopping"
    } else {
        "stopped"
    };

    let header_icon = Image::new(state.main_icon.clone())
        .width(Length::Fixed(LAUNCHER_MAIN_ICON_SIZE))
        .height(Length::Fixed(LAUNCHER_MAIN_ICON_SIZE));

    let controls = column![
        text("log73-launcher").size(LAUNCHER_TITLE_TEXT_SIZE),
        row![updates_button, settings_button].spacing(12),
        row![
            start_button,
            stop_button,
            text(format!("Backend status: {backend_state}"))
        ]
        .spacing(12)
        .align_y(iced::alignment::Vertical::Center),
        column![
            row![open_log_button, open_browser_button, open_app_mode_button].spacing(12),
            text(&state.status)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::Word),
        ]
        .spacing(8)
        .width(Length::Shrink),
    ]
    .spacing(12)
    .max_width(900);

    let content = row![header_icon, controls]
        .spacing(16)
        .align_y(iced::alignment::Vertical::Top)
        .padding(16);

    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

fn view_updates(state: &Launcher) -> Element<'_, Message> {
    let downloading = state.download_in_progress.is_some();

    let dxcc_button = if downloading {
        button("Download latest DXCC/Country Database")
    } else {
        button("Download latest DXCC/Country Database").on_press(Message::DownloadDxccPressed)
    };

    let super_check_partial_button = if downloading {
        button("Download latest Super Check Partial Database")
    } else {
        button("Download latest Super Check Partial Database")
            .on_press(Message::DownloadSuperCheckPartialPressed)
    };

    let back_button = if downloading {
        button("Back")
    } else {
        button("Back").on_press(Message::BackToMainPressed)
    };

    let wait_message = match state.download_in_progress {
        Some(kind) => format!("Downloading {}; please wait.", kind.label()),
        None => "Downloads overwrite files in the configured data directory.".to_string(),
    };

    let content = column![
        text("Updates"),
        text(format!("Data directory: {}", state.settings.data_dir)),
        text(wait_message),
        dxcc_button,
        super_check_partial_button,
        back_button,
        text(&state.status)
            .width(Length::Fill)
            .wrapping(iced::widget::text::Wrapping::Word),
    ]
    .spacing(12)
    .padding(16)
    .max_width(900);

    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

fn view_settings(state: &Launcher) -> Element<'_, Message> {
    let backend_path_input = text_input("Path to log73-backend", &state.settings.backend_path)
        .on_input(Message::BackendPathChanged)
        .width(Length::Fill);

    let config_dir_input = text_input("Config directory", &state.settings.config_dir)
        .on_input(Message::ConfigDirPathChanged)
        .width(Length::Fill);

    let data_dir_input = text_input("Data directory", &state.settings.data_dir)
        .on_input(Message::DataDirPathChanged)
        .width(Length::Fill);

    let app_dir_input = text_input("App directory", &state.settings.app_dir)
        .on_input(Message::AppDirPathChanged)
        .width(Length::Fill);

    let log_level_pick_list = pick_list(
        &LogLevel::ALL[..],
        Some(state.settings.log_level),
        Message::LogLevelSelected,
    )
    .width(Length::FillPortion(1));

    let bind_mode_pick_list = pick_list(
        &BindMode::ALL[..],
        Some(state.settings.bind_mode),
        Message::BindModeSelected,
    )
    .width(Length::FillPortion(1));

    let port_input = text_input("7300", &state.settings.port)
        .on_input(Message::PortChanged)
        .width(Length::Fixed(140.0));

    let log_file_input = text_input("Log file path", &state.settings.log_file_path)
        .on_input(Message::LogFilePathChanged)
        .width(Length::Fill);

    let app_browser_pick_list = pick_list(
        &AppBrowser::ALL[..],
        Some(state.settings.app_browser),
        Message::AppBrowserSelected,
    )
    .width(Length::FillPortion(1));

    let profile_dir = effective_browser_user_data_dir(state.settings.app_browser);
    let can_remove_files = can_remove_files(state);

    let defaults_button = button("Set defaults").on_press(Message::SetDefaultsPressed);
    let back_button = button("Back").on_press(Message::BackToMainPressed);
    let remove_log_file_button = if can_remove_files {
        button("Remove Log File").on_press(Message::RemoveLogFilePressed)
    } else {
        button("Remove Log File")
    };
    let remove_database_button = if can_remove_files {
        button("Remove DB").on_press(Message::RemoveDatabasePressed)
    } else {
        button("Remove DB")
    };
    let removal_hint = if can_remove_files {
        "Removal actions permanently delete files from the configured paths."
    } else {
        "Stop the backend before removing the log file or database."
    };

    let content = column![
        text("Settings"),
        text("Backend binary path"),
        backend_path_input,
        text("Config directory"),
        config_dir_input,
        text("Data directory"),
        data_dir_input,
        text("App directory"),
        app_dir_input,
        row![text("Bind"), bind_mode_pick_list, text("Port"), port_input].spacing(12),
        row![text("Log level"), log_level_pick_list].spacing(12),
        text("Log file path"),
        log_file_input,
        row![text("App mode browser"), app_browser_pick_list].spacing(12),
        text(format!(
            "App mode user data dir: {}",
            profile_dir.to_string_lossy()
        )),
        row![remove_log_file_button, remove_database_button].spacing(12),
        text(removal_hint),
        row![defaults_button, back_button].spacing(12),
        text(&state.status),
    ]
    .spacing(12)
    .padding(16)
    .max_width(900);

    let settings = container(scrollable(content).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .into();

    if state.confirm_remove_database {
        let confirmation = container(
            column![
                text("Remove DB?").size(24),
                text(
                    "This permanently deletes the log73 database in the configured data directory."
                ),
                text(
                    log73_paths::database_path(state.settings.data_dir.trim())
                        .to_string_lossy()
                        .into_owned(),
                ),
                row![
                    button("Cancel").on_press(Message::CancelRemoveDatabasePressed),
                    button("Remove DB").on_press(Message::ConfirmRemoveDatabasePressed),
                ]
                .spacing(12),
            ]
            .spacing(16)
            .padding(20)
            .max_width(480),
        )
        .style(iced::widget::container::rounded_box)
        .width(Length::Fixed(500.0));

        return stack![
            settings,
            opaque(
                container(confirmation)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill),
            ),
        ]
        .into();
    }

    settings
}

fn persist_settings_if_dirty(state: &mut Launcher) {
    persist_settings_if_dirty_to_path(state, &settings_file_path())
}

fn persist_settings_if_dirty_to_path(state: &mut Launcher, path: &Path) {
    if !state.settings_dirty {
        return;
    }

    match save_settings_to_path(&state.settings, path) {
        Ok(()) => state.settings_dirty = false,
        Err(error) => error!(%error, "failed to save launcher settings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::load_settings_or_default_from_path;

    fn test_launcher() -> Launcher {
        Launcher {
            screen: Screen::Settings,
            main_icon: launcher_image_handle(),
            settings: LauncherSettings::default(),
            settings_dirty: false,
            status: String::new(),
            child: None,
            active_token: None,
            next_token: 1,
            stop_in_progress: false,
            download_in_progress: None,
            confirm_remove_database: false,
            pending_close_window: None,
        }
    }

    fn temp_settings_path(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "log73-launcher-tests-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&base);
        base.join("launcher-settings.toml")
    }

    #[test]
    fn settings_edits_only_mark_state_dirty() {
        let mut launcher = test_launcher();

        let _ = update(
            &mut launcher,
            Message::BackendPathChanged("/tmp/custom-backend".to_string()),
        );
        let _ = update(&mut launcher, Message::PortChanged("7301".to_string()));

        assert_eq!(launcher.settings.backend_path, "/tmp/custom-backend");
        assert_eq!(launcher.settings.port, "7301");
        assert!(launcher.settings_dirty);
    }

    #[test]
    fn persist_settings_if_dirty_to_path_skips_clean_state_and_saves_dirty_state() {
        let path = temp_settings_path("dirty-save");
        let mut launcher = test_launcher();

        persist_settings_if_dirty_to_path(&mut launcher, &path);
        assert!(!path.exists());
        assert!(!launcher.settings_dirty);

        launcher.settings.backend_path = "/tmp/custom-backend".to_string();
        launcher.settings.port = "7400".to_string();
        launcher.settings_dirty = true;
        persist_settings_if_dirty_to_path(&mut launcher, &path);

        assert!(path.exists());
        assert!(!launcher.settings_dirty);
        let loaded = load_settings_or_default_from_path(&path);
        assert_eq!(loaded.backend_path, "/tmp/custom-backend");
        assert_eq!(loaded.port, "7400");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn removing_log_file_uses_the_configured_path() {
        let path = temp_settings_path("remove-log").with_file_name("backend.log");
        let log_dir = path.parent().expect("log path has parent").to_path_buf();
        fs::create_dir_all(&log_dir).expect("create log directory");
        fs::write(&path, "log output").expect("write log file");

        let settings = LauncherSettings {
            log_file_path: path.to_string_lossy().into_owned(),
            ..LauncherSettings::default()
        };

        assert!(
            remove_log_file(&settings)
                .expect("remove log file")
                .contains("Removed log file")
        );
        assert!(!path.exists());
        assert!(
            remove_log_file(&settings)
                .expect("missing log file is reported")
                .contains("already absent")
        );

        let _ = fs::remove_dir_all(log_dir);
    }

    #[test]
    fn database_removal_requires_confirmation_and_uses_data_dir() {
        let data_dir = temp_settings_path("remove-database").with_file_name("data");
        fs::create_dir_all(&data_dir).expect("create data directory");
        let database_path = log73_paths::database_path(&data_dir);
        fs::write(&database_path, "database").expect("write database file");

        let mut launcher = test_launcher();
        launcher.settings.data_dir = data_dir.to_string_lossy().into_owned();

        let _ = update(&mut launcher, Message::RemoveDatabasePressed);
        assert!(launcher.confirm_remove_database);
        assert!(database_path.exists());

        let _ = update(&mut launcher, Message::CancelRemoveDatabasePressed);
        assert!(!launcher.confirm_remove_database);
        assert!(database_path.exists());

        let _ = update(&mut launcher, Message::RemoveDatabasePressed);
        let _ = update(&mut launcher, Message::ConfirmRemoveDatabasePressed);
        assert!(!database_path.exists());

        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn file_removal_is_rejected_while_backend_is_stopping() {
        let mut launcher = test_launcher();
        launcher.stop_in_progress = true;

        let _ = update(&mut launcher, Message::RemoveLogFilePressed);

        assert_eq!(launcher.status, "Stop the backend before removing files.");
    }
}
