mod adif;
#[cfg(test)]
mod api_contract_tests;
mod api_error;
mod app_state;
mod auth;
mod bandmap;
mod bands;
mod blocking;
mod cabrillo;
mod callsign;
mod client_radios;
mod contest_rules;
mod db;
mod diagnostics;
mod dxcc;
mod dxcluster;
mod grid_distance;
mod log_cache;
mod logging;
mod qso_time;
mod radio;
mod routes;
mod scoring;
mod static_assets;
mod stats;
mod supercheckpartial;
mod validation;

use axum::{
    Json,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::IntoResponse,
};
use bandmap::{BandMapEvent, BandMapManager};
use clap::Parser;
use client_radios::{ClientRadioRegistry, HEARTBEAT_INTERVAL, LEASE_TIMEOUT};
use contest_rules::ContestRulesStore;
use db::{AuthConfig, Database, RadioPayload, contact_log_id, contact_meta_value};
use dxcluster::{DxClusterEvent, DxClusterManager, format_dxcluster_frequency_khz};
use futures_util::{SinkExt, StreamExt};
use log_cache::LogCache;
use radio::{ClientMessage, ServerMessage};
use radio_io::voice_keyer::VoiceKeyer;
use radio_io::{
    RadioIoConfig, RadioManager, RadioMutationError, RadioWebSocketState, cw, list_serial_ports,
    modes, supported_drivers, voice_keyer, voice_messages,
};
use scoring::{IncrementalScoreTracker, ScoringModules};
use stats::StatsTracker;
use std::{
    collections::HashMap,
    fs,
    path::{Path as FsPath, PathBuf},
    time::Duration,
};
use supercheckpartial::SuperCheckPartial;
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

pub(crate) use api_error::{ApiError, ApiJson, ApiResult};
pub(crate) use app_state::AppState;
pub(crate) use logging::{debug_payload_log, init_tracing};
pub(crate) use routes::{app_router, score_update_message};

fn disabled_auth_config() -> AuthConfig {
    AuthConfig {
        login_user: String::new(),
        login_password: String::new(),
    }
}

fn auth_config_or_disabled(result: rusqlite::Result<AuthConfig>) -> AuthConfig {
    match result {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "failed to load auth config; basic auth disabled until config reload");
            disabled_auth_config()
        }
    }
}

#[derive(Debug, Parser)]
#[command(version, about = "Log73 contest logger backend")]
struct Cli {
    #[arg(long, default_value = "127.0.0.1:7300")]
    bind: String,

    #[arg(long, default_value = "info")]
    log_level: String,

    #[arg(long)]
    log_file: Option<PathBuf>,

    #[arg(long)]
    config_dir: Option<PathBuf>,

    #[arg(long)]
    data_dir: Option<PathBuf>,

    #[arg(long)]
    app_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct AppPaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    app_dir: PathBuf,
    installed_data_dir: PathBuf,
    installed_contest_rules_dir: PathBuf,
    user_contest_rules_dir: PathBuf,
    master_scp_path: PathBuf,
    cty_csv_path: PathBuf,
    database_path: PathBuf,
}

fn resolve_paths(cli: &Cli) -> AppPaths {
    let config_dir = cli
        .config_dir
        .clone()
        .unwrap_or_else(log73_paths::config_dir);
    let data_dir = cli.data_dir.clone().unwrap_or_else(log73_paths::data_dir);
    let app_dir = cli.app_dir.clone().unwrap_or_else(log73_paths::app_root);
    let installed_data_dir = log73_paths::installed_data_dir(&app_dir);
    let installed_contest_rules_dir = log73_paths::contest_rules_dir(&installed_data_dir);
    let user_contest_rules_dir = log73_paths::contest_rules_dir(&data_dir);
    let master_scp_path = data_file_path(&data_dir, &installed_data_dir, "MASTER.SCP");
    let cty_csv_path = data_file_path(&data_dir, &installed_data_dir, "cty.csv");
    let database_path = log73_paths::database_path(&data_dir);

    AppPaths {
        config_dir,
        data_dir,
        app_dir,
        installed_data_dir,
        installed_contest_rules_dir,
        user_contest_rules_dir,
        master_scp_path,
        cty_csv_path,
        database_path,
    }
}

fn data_file_path(user_data_dir: &FsPath, installed_data_dir: &FsPath, file_name: &str) -> PathBuf {
    let user_path = user_data_dir.join(file_name);
    match user_path.try_exists() {
        Ok(true) => user_path,
        Ok(false) => installed_data_dir.join(file_name),
        Err(_) => user_path,
    }
}

fn ensure_startup_dirs(paths: &AppPaths, log_file: Option<&PathBuf>) -> std::io::Result<()> {
    fs::create_dir_all(&paths.config_dir)?;
    fs::create_dir_all(&paths.data_dir)?;
    let voicekeyer_dir = paths.data_dir.join("voicekeyer");
    fs::create_dir_all(&voicekeyer_dir)?;

    if let Some(parent) = log_file
        .and_then(|path| path.parent())
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let paths = resolve_paths(&cli);
    ensure_startup_dirs(&paths, cli.log_file.as_ref())
        .expect("failed to initialize path directories");
    let _log_guard = init_tracing(&cli).expect("failed to initialize logging");

    info!(
        config_dir = %paths.config_dir.display(),
        data_dir = %paths.data_dir.display(),
        app_dir = %paths.app_dir.display(),
        installed_data_dir = %paths.installed_data_dir.display(),
        installed_contest_rules_dir = %paths.installed_contest_rules_dir.display(),
        user_contest_rules_dir = %paths.user_contest_rules_dir.display(),
        master_scp_path = %paths.master_scp_path.display(),
        cty_csv_path = %paths.cty_csv_path.display(),
        database_path = %paths.database_path.display(),
        "using log73 paths"
    );

    let (log_events, _) = broadcast::channel(128);
    let contest_rules = ContestRulesStore::load_dirs([
        paths.installed_contest_rules_dir.as_path(),
        paths.user_contest_rules_dir.as_path(),
    ])
    .unwrap_or_else(|error| panic!("failed to load contest rules: {error}"));
    let supercheckpartial =
        SuperCheckPartial::load_file(&paths.master_scp_path).unwrap_or_else(|error| {
            warn!(
                path = %paths.master_scp_path.display(),
                %error,
                "failed to load MASTER.SCP; supercheckpartial matches will be unavailable"
            );
            SuperCheckPartial::default()
        });
    info!(
        callsigns = supercheckpartial.len(),
        path = %paths.master_scp_path.display(),
        "loaded supercheckpartial callsigns"
    );
    let dxcc = dxcc::DxccDatabase::load_file(&paths.cty_csv_path).unwrap_or_else(|error| {
        warn!(
            path = %paths.cty_csv_path.display(),
            %error,
            "failed to load cty.csv; DXCC lookup will be unavailable"
        );
        dxcc::DxccDatabase::default()
    });
    info!(
        entities = dxcc.entity_count(),
        rules = dxcc.rule_count(),
        path = %paths.cty_csv_path.display(),
        "loaded DXCC country data"
    );
    let db = Database::open(&paths.database_path).expect("failed to open log73 database");
    let auth = auth::AuthService::new(auth_config_or_disabled(db.auth_config().await));
    let dxcluster = DxClusterManager::new();
    let voicekeyer_dir = paths.data_dir.join("voicekeyer");
    let voice_keyer = VoiceKeyer::with_voicekeyer_dir(voicekeyer_dir);
    if let Err(error) = voice_keyer.load_voice_assets() {
        warn!(%error, "failed to load voice asset cache at startup");
    }
    let initial_bandmap_max_age = match db.dxcluster_config().await {
        Ok(config) => {
            let max_age = Duration::from_secs(u64::from(config.max_age_min) * 60);
            dxcluster.apply_config(config).await;
            max_age
        }
        Err(error) => {
            warn!(%error, "failed to load DX Cluster config; listener task not started");
            Duration::from_secs(u64::from(db::DEFAULT_DXCLUSTER_MAX_AGE_MIN) * 60)
        }
    };
    let iaru_region = db
        .iaru_region()
        .await
        .unwrap_or_else(|error| panic!("failed to load configured IARU region: {error}"));
    let loaded_bands =
        bands::load_region_bands(&paths.data_dir, &paths.installed_data_dir, iaru_region)
            .unwrap_or_else(|error| panic!("failed to load configured bands: {error}"));
    let band_catalog = bands::BandCatalog::new(loaded_bands);
    info!(
        iaru_region,
        bands = band_catalog.snapshot().len(),
        "loaded amateur radio band catalog"
    );
    let bandmap = BandMapManager::new(band_catalog.clone(), initial_bandmap_max_age);
    let blocking_work = blocking::BlockingWork::default();
    let radio_manager = RadioManager::new(voice_keyer.clone(), band_catalog.clone())
        .with_device_work_limit(blocking_work.permits());
    let radio_configs = db
        .backend_radio_configs()
        .await
        .unwrap_or_else(|error| panic!("failed to load radio I/O configuration: {error}"));
    let radio_io = RadioWebSocketState::new(radio_manager, RadioIoConfig::new(radio_configs));
    let scoring_modules = ScoringModules::new();
    let incremental_scoring = IncrementalScoreTracker::new();
    let stats = StatsTracker::new();
    let supercheckpartial = supercheckpartial.with_events(log_events.clone());
    let log_cache = LogCache::new(
        db.clone(),
        contest_rules.clone(),
        scoring_modules.clone(),
        std::sync::Arc::new(dxcc.clone()),
    );
    log_cache.register_processor(std::sync::Arc::new(incremental_scoring.clone()));
    log_cache.register_processor(std::sync::Arc::new(stats.clone()));
    log_cache.register_processor(std::sync::Arc::new(bandmap.clone()));
    log_cache.register_processor(std::sync::Arc::new(supercheckpartial.clone()));

    let app_state = AppState {
        radio_io: radio_io.clone(),
        client_radios: ClientRadioRegistry::default(),
        log_events,
        db,
        auth,
        blocking_work,
        config_update_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        contest_rules,
        bands: band_catalog,
        user_data_dir: paths.data_dir.clone(),
        installed_data_dir: paths.installed_data_dir.clone(),
        log_cache,
        incremental_scoring,
        stats,
        supercheckpartial,
        dxcc: std::sync::Arc::new(dxcc),
        dxcluster,
        bandmap,
        voice_keyer,
    };
    spawn_dxcluster_bandmap_bridge(app_state.dxcluster.clone(), app_state.bandmap.clone());
    spawn_client_radio_expiration_task(app_state.client_radios.clone());

    let radio_io = app_state.radio_io.clone();
    let app = app_router(app_state.clone(), radio_io);

    let listener = tokio::net::TcpListener::bind(&cli.bind)
        .await
        .unwrap_or_else(|error| panic!("failed to bind backend to {}: {error}", cli.bind));

    let auth_config = auth_config_or_disabled(app_state.db.auth_config().await);
    if !auth::is_auth_enabled(&auth_config) {
        info!(
            address = %cli.bind,
            "authentication is disabled; binding publicly allows unrestricted access"
        );
    }

    info!(
        address = %cli.bind,
        "log73 backend listening; radio connections are lazy"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server failed");
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");

        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                result.expect("failed to listen for SIGINT");
                info!("received SIGINT; starting graceful shutdown");
            }
            _ = sigterm.recv() => {
                info!("received SIGTERM; starting graceful shutdown");
            }
        }
    }

    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to listen for shutdown signal");
        info!("received shutdown signal; starting graceful shutdown");
    }
}

fn spawn_client_radio_expiration_task(registry: ClientRadioRegistry) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            for radio_id in registry.expire().await {
                info!(radio_id, "client radio lease expired; radio is offline");
            }
        }
    });
}

async fn ws_handler(
    State(app_state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let session_id = params.get("session_id").cloned().unwrap_or_default();
    let radio_id = params
        .get("radio_id")
        .and_then(|value| value.parse::<i64>().ok());
    let log_id = params
        .get("log_id")
        .and_then(|value| value.parse::<i64>().ok());
    ws.on_upgrade(move |socket| handle_socket(socket, app_state, session_id, radio_id, log_id))
}

async fn handle_socket(
    socket: WebSocket,
    app_state: AppState,
    session_id: String,
    radio_id: Option<i64>,
    log_id: Option<i64>,
) {
    let Some(radio_id) = radio_id else {
        warn!(session_id, "backend websocket missing radio_id");
        return;
    };
    let Some(log_id) = log_id else {
        warn!(session_id, radio_id, "backend websocket missing log_id");
        return;
    };
    let mut log_events = app_state.log_events.subscribe();
    if let Err(error) = app_state.log_cache.ensure_loaded(log_id).await {
        warn!(log_id, %error, "cannot load websocket log");
        return;
    }

    info!(session_id, radio_id, "backend websocket connected");
    let (mut sender, mut receiver) = socket.split();

    if let Some(totals) = app_state.incremental_scoring.totals(log_id) {
        let score_update = score_update_message(log_id, &totals);
        if sender
            .send(Message::Text(
                serde_json::to_string(&score_update)
                    .expect("score update should serialize")
                    .into(),
            ))
            .await
            .is_err()
        {
            return;
        }
    }

    let (direct_tx, mut direct_rx) = mpsc::channel::<ServerMessage>(32);
    let mut bandmap_enabled = false;
    let mut bandmap_subscription: Option<tokio::task::JoinHandle<()>> = None;
    let outbound_session_id = session_id.clone();
    let outbound_log_id = Some(log_id);
    let outbound = tokio::spawn(async move {
        loop {
            let message = tokio::select! {
                event = log_events.recv() => match event {
                    Ok(event) => match websocket_log_event_for_client(event, outbound_session_id.as_str(), outbound_log_id) {
                        Some(event) => serde_json::to_string(&event).expect("log event should serialize"),
                        None => continue,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                direct = direct_rx.recv() => match direct {
                    Some(message) => {
                        if let ServerMessage::Pong { request_id } = &message {
                            debug!(session_id = %outbound_session_id, radio_id, request_id, "sending websocket pong");
                        }
                        serde_json::to_string(&message).expect("direct message should serialize")
                    }
                    None => break,
                }
            };

            if sender.send(Message::Text(message.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            continue;
        };
        match serde_json::from_str::<ClientMessage>(&text) {
            Ok(ClientMessage::Ping { request_id }) => {
                debug!(session_id, radio_id, request_id, "websocket ping received");
                debug!(session_id, radio_id, request_id, "queueing websocket pong");
                if direct_tx
                    .send(ServerMessage::Pong { request_id })
                    .await
                    .is_err()
                {
                    debug!(
                        session_id,
                        radio_id, "failed to queue websocket pong; session closed"
                    );
                    break;
                }
            }
            Ok(ClientMessage::SetDxClusterEnabled { enabled })
            | Ok(ClientMessage::SetBandMapEnabled { enabled }) => {
                debug!(
                    session_id,
                    radio_id, enabled, "websocket set_bandmap_enabled command received"
                );
                if bandmap_enabled == enabled {
                    continue;
                }
                bandmap_enabled = enabled;
                if let Some(subscription) = bandmap_subscription.take() {
                    subscription.abort();
                }
                if enabled {
                    bandmap_subscription = Some(spawn_bandmap_websocket_subscription(
                        app_state.bandmap.clone(),
                        direct_tx.clone(),
                        session_id.clone(),
                        radio_id,
                        Some(log_id),
                    ));
                    if direct_tx
                        .send(ServerMessage::BandMapSubscriptionReady)
                        .await
                        .is_err()
                    {
                        debug!(
                            session_id,
                            radio_id,
                            "failed to queue bandmap subscription ready message; session closed"
                        );
                        break;
                    }
                }
            }
            Ok(ClientMessage::SendDxClusterSpot {
                frequency_hz,
                call,
                comment,
            }) => {
                debug!(
                    session_id,
                    radio_id, frequency_hz, call, "websocket send_dxcluster_spot command received"
                );
                if let Err(error) =
                    validation::validate_dxcluster_spot_request(frequency_hz, &call, &comment)
                {
                    warn!(session_id, radio_id, frequency_hz, call, %error, "invalid websocket send_dxcluster_spot command");
                    continue;
                }
                let frequency_khz = format_dxcluster_frequency_khz(frequency_hz);
                let normalized_call = call.trim().to_uppercase();
                let text = format!(
                    "DX {} {} {}",
                    frequency_khz,
                    normalized_call,
                    comment.trim()
                );
                if let Err(error) = app_state.dxcluster.send_text(text).await {
                    warn!(session_id, radio_id, frequency_hz, call = %normalized_call, %error, "failed to send DX Cluster spot");
                }
            }
            Err(error) => warn!(session_id, radio_id, %error, "invalid websocket message"),
        }
    }

    if let Some(subscription) = bandmap_subscription {
        subscription.abort();
    }
    outbound.abort();
    info!(session_id, radio_id, "backend websocket disconnected");
}

fn spawn_bandmap_websocket_subscription(
    bandmap: BandMapManager,
    direct_tx: mpsc::Sender<ServerMessage>,
    session_id: String,
    radio_id: i64,
    log_id: Option<i64>,
) -> tokio::task::JoinHandle<()> {
    let mut events = bandmap.subscribe();
    tokio::spawn(async move {
        loop {
            let message = match events.recv().await {
                Ok(BandMapEvent::SpotUpserted { sequence, spot }) => {
                    if !bandmap_spot_visible_for_log(&spot, log_id) {
                        ServerMessage::BandMapSequence { sequence }
                    } else {
                        ServerMessage::BandMapSpot { sequence, spot }
                    }
                }
                Ok(BandMapEvent::SpotDeleted { sequence, id }) => {
                    ServerMessage::BandMapSpotDeleted { sequence, id }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(session_id = %session_id, radio_id, skipped, "websocket band map subscription lagged");
                    ServerMessage::BandMapSequence {
                        sequence: bandmap.current_sequence(),
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };

            if direct_tx.send(message).await.is_err() {
                debug!(session_id = %session_id, radio_id, "websocket band map subscription closed");
                break;
            }
        }
    })
}

fn bandmap_spot_visible_for_log(spot: &bandmap::BandMapSpot, log_id: Option<i64>) -> bool {
    if !matches!(spot.spot_type, bandmap::BandMapSpotType::Local) {
        return true;
    }
    match (spot.log_id, log_id) {
        (Some(spot_log_id), Some(requested_log_id)) => spot_log_id == requested_log_id,
        (Some(_), None) => false,
        _ => true,
    }
}

fn spawn_dxcluster_bandmap_bridge(dxcluster: DxClusterManager, bandmap: BandMapManager) {
    tokio::spawn(async move {
        let mut events = dxcluster.subscribe();
        loop {
            match events.recv().await {
                Ok(DxClusterEvent::SpotAdded(spot)) => {
                    bandmap.upsert_dxcluster_spot(*spot);
                }
                Ok(DxClusterEvent::SpotDeleted { id }) => {
                    bandmap.delete_dxcluster_spot(id);
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(skipped, "DX Cluster to band map bridge lagged");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

async fn input_audio_devices(
    State(app_state): State<AppState>,
) -> ApiResult<Vec<voice_keyer::AudioDeviceInfo>> {
    let keyer = app_state.voice_keyer.clone();
    app_state
        .blocking_work
        .run("input_audio_devices", move || keyer.input_devices())
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

async fn output_audio_devices(
    State(app_state): State<AppState>,
) -> ApiResult<Vec<voice_keyer::AudioDeviceInfo>> {
    let keyer = app_state.voice_keyer.clone();
    app_state
        .blocking_work
        .run("output_audio_devices", move || keyer.output_devices())
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

#[derive(Debug, serde::Deserialize)]
struct RegisterClientRadioRequest {
    radio_ws_url: String,
    config: RadioPayload,
}

#[derive(Debug, serde::Deserialize)]
struct ClientRadioLeaseRequest {
    radio_id: i64,
    lease_id: String,
}

#[derive(Debug, serde::Serialize)]
struct ClientRadioRegistration {
    radio_id: i64,
    lease_id: String,
    heartbeat_interval_seconds: u64,
    lease_timeout_seconds: u64,
}

async fn register_client_radio(
    State(app_state): State<AppState>,
    Path(client_instance_id): Path<String>,
    ApiJson(mut payload): ApiJson<RegisterClientRadioRequest>,
) -> ApiResult<ClientRadioRegistration> {
    let client_instance_id = validate_client_instance_id(&client_instance_id)?;
    validate_client_radio_ws_url(&payload.radio_ws_url)?;
    radio_io::normalize_radio_settings(&mut payload.config).map_err(ApiError::bad_request)?;
    radio_io::validate_radio_settings(&payload.config).map_err(ApiError::bad_request)?;

    let record = app_state
        .db
        .upsert_client_radio(
            client_instance_id.clone(),
            payload.radio_ws_url.trim().to_string(),
            payload.config,
        )
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let lease_id = app_state
        .client_radios
        .register(record.id, client_instance_id)
        .await;
    info!(radio_id = record.id, "client radio registered");
    Ok(Json(ClientRadioRegistration {
        radio_id: record.id,
        lease_id,
        heartbeat_interval_seconds: HEARTBEAT_INTERVAL.as_secs(),
        lease_timeout_seconds: LEASE_TIMEOUT.as_secs(),
    }))
}

async fn client_radio_heartbeat(
    State(app_state): State<AppState>,
    Path(client_instance_id): Path<String>,
    ApiJson(payload): ApiJson<ClientRadioLeaseRequest>,
) -> Result<StatusCode, ApiError> {
    let client_instance_id = validate_client_instance_id(&client_instance_id)?;
    validate_client_radio_lease_request(&payload)?;
    app_state
        .client_radios
        .heartbeat(payload.radio_id, &client_instance_id, &payload.lease_id)
        .await
        .map_err(|_| ApiError::conflict("client radio lease is stale or has been replaced"))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn client_radio_offline(
    State(app_state): State<AppState>,
    Path(client_instance_id): Path<String>,
    ApiJson(payload): ApiJson<ClientRadioLeaseRequest>,
) -> Result<StatusCode, ApiError> {
    let client_instance_id = validate_client_instance_id(&client_instance_id)?;
    validate_client_radio_lease_request(&payload)?;
    app_state
        .client_radios
        .offline(payload.radio_id, &client_instance_id, &payload.lease_id)
        .await
        .map_err(|_| ApiError::conflict("client radio lease is stale or has been replaced"))?;
    info!(radio_id = payload.radio_id, "client radio marked offline");
    Ok(StatusCode::NO_CONTENT)
}

fn validate_client_instance_id(value: &str) -> Result<String, ApiError> {
    Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| ApiError::bad_request("client instance ID must be a UUID"))
}

fn validate_client_radio_lease_request(payload: &ClientRadioLeaseRequest) -> Result<(), ApiError> {
    if payload.radio_id <= 0 {
        return Err(ApiError::bad_request("radio ID must be positive"));
    }
    Uuid::parse_str(&payload.lease_id)
        .map(|_| ())
        .map_err(|_| ApiError::bad_request("lease ID must be a UUID"))
}

fn validate_client_radio_ws_url(value: &str) -> Result<(), ApiError> {
    let url = url::Url::parse(value.trim())
        .map_err(|_| ApiError::bad_request("radio WebSocket URL must be a valid URL"))?;
    if url.scheme() != "ws"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || url.path() != "/radiows"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::bad_request(
            "radio WebSocket URL must be ws://127.0.0.1:<port>/radiows",
        ));
    }
    Ok(())
}

#[derive(Debug, serde::Serialize)]
struct RadioView {
    #[serde(flatten)]
    config: db::RadioConfig,
    control_location: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    radio_ws_url: Option<String>,
}

impl RadioView {
    fn from_record(record: db::RadioRecord, client_online: Option<bool>) -> Self {
        let radio_id = record.id;
        let is_client = record.control_location == db::RadioControlLocation::Client;
        let radio_ws_url = if is_client {
            client_online
                .and_then(|online| online.then_some(record.radio_ws_url))
                .flatten()
        } else {
            Some(radio_websocket_url(radio_id))
        };
        Self {
            config: record.config,
            control_location: if is_client { "client" } else { "backend" },
            client_online: is_client.then_some(client_online.unwrap_or(false)),
            radio_ws_url,
        }
    }
}

fn radio_websocket_url(radio_id: i64) -> String {
    format!("/radiows?radio_id={radio_id}")
}

async fn radios(State(app_state): State<AppState>) -> ApiResult<Vec<RadioView>> {
    match app_state.db.radios().await {
        Ok(radios) => {
            let mut views = Vec::with_capacity(radios.len());
            for radio in radios {
                let radio = app_state
                    .sanitize_radio(radio)
                    .await
                    .map_err(ApiError::internal)?;
                let client_online = if radio.control_location == db::RadioControlLocation::Client {
                    Some(app_state.client_radios.is_online(radio.id).await)
                } else {
                    None
                };
                views.push(RadioView::from_record(radio, client_online));
            }
            Ok(Json(views))
        }
        Err(error) => {
            error!(%error, "failed to load radios");
            Err(ApiError::internal(error.to_string()))
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct RadioKindOption {
    id: &'static str,
    display_name: &'static str,
    description: &'static str,
    transmit_modes: Vec<String>,
    default_data_mode: String,
    default_rtty_mode: String,
    supports_cat_cw_keying: bool,
}

async fn radio_kinds() -> Json<Vec<RadioKindOption>> {
    Json(
        supported_drivers()
            .iter()
            .map(|driver| {
                let transmit_modes = modes::transmit_modes_for_radio_kind(driver.id)
                    .expect("registered radio driver capabilities should be valid");
                let default_data_mode = modes::default_data_mode(transmit_modes);
                let default_rtty_mode = modes::default_rtty_mode(transmit_modes);
                let supports_cat_cw_keying =
                    modes::supports_cat_cw_keying_for_radio_kind(driver.id)
                        .expect("registered radio driver capabilities should be valid");
                RadioKindOption {
                    id: driver.id,
                    display_name: driver.display_name,
                    description: driver.description,
                    transmit_modes: transmit_modes.iter().map(ToString::to_string).collect(),
                    default_data_mode: default_data_mode.to_string(),
                    default_rtty_mode: default_rtty_mode.to_string(),
                    supports_cat_cw_keying,
                }
            })
            .collect(),
    )
}

#[derive(Debug, serde::Serialize)]
struct SerialPortOption {
    name: String,
    display_name: String,
}

async fn serial_ports(State(app_state): State<AppState>) -> ApiResult<Vec<SerialPortOption>> {
    app_state
        .blocking_work
        .run("serial_ports", || {
            list_serial_ports()
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| SerialPortOption {
                            display_name: entry.to_string(),
                            name: entry.name,
                        })
                        .collect()
                })
                .map_err(|error| error.to_string())
        })
        .await
        .map(Json)
        .map_err(ApiError::internal)
}

async fn radio(State(app_state): State<AppState>, Path(id): Path<i64>) -> ApiResult<RadioView> {
    match app_state.db.radio(id).await {
        Ok(Some(radio)) => {
            let radio = app_state
                .sanitize_radio(radio)
                .await
                .map_err(ApiError::internal)?;
            let client_online = if radio.control_location == db::RadioControlLocation::Client {
                Some(app_state.client_radios.is_online(radio.id).await)
            } else {
                None
            };
            Ok(Json(RadioView::from_record(radio, client_online)))
        }
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

async fn cw_labels(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<cw::CwLabels> {
    match app_state.db.radio(id).await {
        Ok(Some(radio)) => Ok(Json(cw::labels(&radio.cw_messages))),
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

async fn message_labels(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<serde_json::Value> {
    match app_state.db.radio(id).await {
        Ok(Some(radio)) => Ok(Json(serde_json::json!({
            "cw": cw::labels(&radio.cw_messages),
            "digital": cw::labels(&radio.digital_messages),
            "voice": voice_messages::labels(&radio.voice_messages)
        }))),
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

#[derive(Debug, serde::Deserialize)]
struct CwMessagesPayload {
    cw_messages: String,
}

#[derive(Debug, serde::Deserialize)]
struct DigitalMessagesPayload {
    digital_messages: String,
}

#[derive(Debug, serde::Deserialize)]
struct VoiceMessagesPayload {
    voice_messages: String,
}

async fn default_cw_messages() -> Json<String> {
    Json(cw::DEFAULT_CW_MESSAGES.to_string())
}

async fn validate_cw_messages(
    ApiJson(payload): ApiJson<CwMessagesPayload>,
) -> ApiResult<cw::CwLabels> {
    radio_io::validate_cw_messages(&payload.cw_messages).map_err(ApiError::bad_request)?;
    Ok(Json(cw::labels(&payload.cw_messages)))
}

async fn default_digital_messages() -> Json<String> {
    Json(radio_io::digital_messages::DEFAULT_DIGITAL_MESSAGES.to_string())
}

async fn validate_digital_messages(
    ApiJson(payload): ApiJson<DigitalMessagesPayload>,
) -> ApiResult<cw::CwLabels> {
    radio_io::validate_digital_messages(&payload.digital_messages)
        .map_err(ApiError::bad_request)?;
    Ok(Json(cw::labels(&payload.digital_messages)))
}

async fn default_voice_messages() -> Json<String> {
    Json(voice_messages::DEFAULT_VOICE_MESSAGES.to_string())
}

async fn validate_voice_messages(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<VoiceMessagesPayload>,
) -> ApiResult<voice_messages::VoiceLabels> {
    app_state
        .voice_keyer
        .validate_voice_messages(&payload.voice_messages)
        .map(Json)
        .map_err(ApiError::bad_request)
}

async fn create_radio(
    State(app_state): State<AppState>,
    ApiJson(mut payload): ApiJson<RadioPayload>,
) -> ApiResult<RadioView> {
    radio_io::normalize_radio_settings(&mut payload).map_err(ApiError::bad_request)?;
    debug!(payload = %debug_payload_log(&payload), "create radio POST body");
    radio_io::validate_radio_settings(&payload).map_err(ApiError::bad_request)?;
    validate_unique_wsjtx_port(&app_state, None, &payload).await?;
    validate_unique_flrig_port(&app_state, None, &payload).await?;
    app_state
        .validate_radio_voice_messages(payload.voice_messages.clone())
        .await?;
    let record = app_state
        .db
        .create_radio(payload)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if let Err(error) = app_state.sync_voice_messages(record.config.clone()).await {
        warn!(radio_id = record.id, %error, "failed to sync voice keyer registrations after radio create");
    }
    app_state
        .radio_io
        .add_radio(record.config.clone())
        .map_err(ApiError::internal)?;
    let record = app_state
        .sanitize_radio(record)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(RadioView::from_record(record, None)))
}

async fn update_radio(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
    ApiJson(mut payload): ApiJson<RadioPayload>,
) -> ApiResult<RadioView> {
    let record = app_state
        .db
        .radio(id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("not found"))?;
    if record.control_location == db::RadioControlLocation::Client {
        return Err(ApiError::conflict(
            "Configure this radio in log73-radio-client.",
        ));
    }

    radio_io::normalize_radio_settings(&mut payload).map_err(ApiError::bad_request)?;
    debug!(id, payload = %debug_payload_log(&payload), "update radio PUT body");
    radio_io::validate_radio_settings(&payload).map_err(ApiError::bad_request)?;
    validate_unique_wsjtx_port(&app_state, Some(id), &payload).await?;
    validate_unique_flrig_port(&app_state, Some(id), &payload).await?;
    app_state
        .validate_radio_voice_messages(payload.voice_messages.clone())
        .await?;
    let mutation = app_state
        .radio_io
        .begin_mutation(id)
        .map_err(|error| radio_mutation_api_error("update", error))?;
    match app_state.db.update_radio(id, payload).await {
        Ok(Some(record)) => {
            if let Err(error) = app_state.sync_voice_messages(record.config.clone()).await {
                warn!(radio_id = record.id, %error, "failed to sync voice keyer registrations after radio update");
            }
            if let Err(error) = mutation.commit_update(record.config.clone()) {
                error!(id, %error, "failed to commit updated radio I/O configuration");
                return Err(ApiError::internal(error.to_string()));
            }
            let record = app_state
                .sanitize_radio(record)
                .await
                .map_err(ApiError::internal)?;
            Ok(Json(RadioView::from_record(record, None)))
        }
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

async fn validate_unique_wsjtx_port(
    app_state: &AppState,
    radio_id: Option<i64>,
    payload: &RadioPayload,
) -> Result<(), ApiError> {
    if !payload.wsjtx_enabled {
        return Ok(());
    }
    let radios = app_state
        .db
        .radios()
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if radios.iter().any(|radio| {
        radio.control_location == db::RadioControlLocation::Backend
            && radio.wsjtx_enabled
            && radio.wsjtx_port == payload.wsjtx_port
            && Some(radio.id) != radio_id
    }) {
        return Err(ApiError::bad_request(format!(
            "WSJT-X port {} is already used by another enabled radio",
            payload.wsjtx_port
        )));
    }
    Ok(())
}

async fn validate_unique_flrig_port(
    app_state: &AppState,
    radio_id: Option<i64>,
    payload: &RadioPayload,
) -> Result<(), ApiError> {
    if !payload.flrig_enabled {
        return Ok(());
    }
    let radios = app_state
        .db
        .radios()
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if radios.iter().any(|radio| {
        radio.control_location == db::RadioControlLocation::Backend
            && radio.flrig_enabled
            && radio.flrig_port == payload.flrig_port
            && Some(radio.id) != radio_id
    }) {
        return Err(ApiError::bad_request(format!(
            "FLRig port {} is already used by another enabled radio",
            payload.flrig_port
        )));
    }
    Ok(())
}

async fn delete_radio(State(app_state): State<AppState>, Path(id): Path<i64>) -> ApiResult<bool> {
    let record = app_state
        .db
        .radio(id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("not found"))?;

    if record.control_location == db::RadioControlLocation::Client {
        if app_state.client_radios.is_online(id).await {
            return Err(ApiError::conflict(
                "This client-side radio is online. Stop log73-radio-client before deleting it.",
            ));
        }
        let deleted = app_state
            .db
            .delete_radio(id)
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?;
        if !deleted {
            return Err(ApiError::not_found("not found"));
        }
        return Ok(Json(true));
    }

    let mutation = app_state
        .radio_io
        .begin_mutation(id)
        .map_err(|error| radio_mutation_api_error("delete", error))?;

    match app_state.db.delete_radio(id).await {
        Ok(deleted) => {
            if deleted && let Err(error) = app_state.voice_keyer.clear_radio_messages(id) {
                warn!(id, %error, "failed to clear voice keyer registrations after radio delete");
            }
            if deleted && let Err(error) = mutation.commit_delete() {
                error!(id, %error, "failed to commit deleted radio I/O configuration");
                return Err(ApiError::internal(error.to_string()));
            }
            Ok(Json(deleted))
        }
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

fn radio_mutation_api_error(action: &str, error: RadioMutationError) -> ApiError {
    match error {
        RadioMutationError::NotFound { .. } => ApiError::not_found("not found"),
        RadioMutationError::InUse { .. } => {
            ApiError::conflict(format!("cannot {action} an active radio"))
        }
        RadioMutationError::MutationInProgress { .. } => ApiError::conflict(format!(
            "cannot {action} a radio while another change is in progress"
        )),
    }
}

fn websocket_log_event_for_client(
    event: ServerMessage,
    outbound_session_id: &str,
    outbound_log_id: Option<i64>,
) -> Option<ServerMessage> {
    let outbound_log_id = outbound_log_id?;
    match event {
        ServerMessage::LogEntry { contact } => {
            if contact_log_id(&contact) != Some(outbound_log_id) {
                return None;
            }
            let contact_session_id =
                contact_meta_value(&contact, "sessionId").and_then(serde_json::Value::as_str);
            if contact_session_id == Some(outbound_session_id) {
                return None;
            }
            Some(ServerMessage::LogEntry { contact })
        }
        ServerMessage::ContactDeleted { id, log_id } if log_id == outbound_log_id => {
            Some(ServerMessage::ContactDeleted { id, log_id })
        }
        ServerMessage::ScoreUpdate {
            log_id,
            qso_count,
            multipliers,
            bonus_points,
            total_score,
        } if log_id == outbound_log_id => Some(ServerMessage::ScoreUpdate {
            log_id,
            qso_count,
            multipliers,
            bonus_points,
            total_score,
        }),
        ServerMessage::SupercheckpartialUpdate { callsigns } => {
            Some(ServerMessage::SupercheckpartialUpdate { callsigns })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_state::AuthMiddlewareState;
    use crate::db::{Contact, NewLog, build_contact};
    use crate::routes::cached_basic_auth;
    use axum::body::Body;
    use axum::http::{StatusCode, header};
    use axum::{Router, middleware, routing::get};
    use serde_json::{Map, json};

    fn committed_contact(log_id: i64, session_id: &str) -> Contact {
        build_contact(
            Map::from_iter([
                ("id".to_string(), json!(73)),
                ("logId".to_string(), json!(log_id)),
                ("status".to_string(), json!("Committed")),
                ("sessionId".to_string(), json!(session_id)),
            ]),
            Map::from_iter([
                ("CALL".to_string(), json!("K1ABC")),
                ("QSO_DATE_TIME_ON".to_string(), json!(1_700_000_000_i64)),
            ]),
        )
    }

    pub(crate) fn bundled_rules() -> ContestRulesStore {
        let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
        ContestRulesStore::load_dirs([rules_dir.as_path()])
            .expect("bundled contest rules should load")
    }

    pub(crate) fn cache_test_state_with_auth(auth_config: AuthConfig) -> AppState {
        let db = Database::open(":memory:").unwrap();

        std::thread::spawn({
            let db = db.clone();
            let auth_config = auth_config.clone();
            move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let view = rt.block_on(db.config_view()).unwrap();
                rt.block_on(db.update_config(db::UpdateConfig {
                    iaru_region: view.iaru_region,
                    login_user: auth_config.login_user.clone(),
                    login_password: if auth_config.login_password.is_empty() {
                        db::LoginPasswordUpdate::Disable
                    } else {
                        db::LoginPasswordUpdate::Set(auth_config.login_password.clone())
                    },
                    dxcluster_enabled: view.dxcluster_enabled,
                    dxcluster_host: view.dxcluster_host,
                    dxcluster_port: view.dxcluster_port,
                    dxcluster_callsign: view.dxcluster_callsign,
                    dxcluster_max_age_min: view.dxcluster_max_age_min,
                    dxcluster_commands: view.dxcluster_commands,
                }))
                .unwrap();
            }
        })
        .join()
        .unwrap();

        let contest_rules = bundled_rules();
        let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data");
        let bands =
            bands::BandCatalog::new(bands::load_region_bands(&data_dir, &data_dir, 2).unwrap());
        let voice_keyer = VoiceKeyer::with_voicekeyer_dir(
            std::env::temp_dir().join(format!("log73-unused-voice-{}", uuid::Uuid::new_v4())),
        );
        let blocking_work = blocking::BlockingWork::default();
        let manager = RadioManager::new(voice_keyer.clone(), bands.clone())
            .with_device_work_limit(blocking_work.permits());
        let radio_io = RadioWebSocketState::new(manager, RadioIoConfig::new(Vec::new()));
        let (log_events, _) = broadcast::channel(128);
        let incremental_scoring = IncrementalScoreTracker::new();
        let stats = StatsTracker::new();
        let bandmap = BandMapManager::new(bands.clone(), Duration::from_secs(3600));
        let supercheckpartial = SuperCheckPartial::default().with_events(log_events.clone());
        let dxcc = std::sync::Arc::new(dxcc::DxccDatabase::default());
        let log_cache = LogCache::new(
            db.clone(),
            contest_rules.clone(),
            ScoringModules::new(),
            dxcc.clone(),
        );
        log_cache.register_processor(std::sync::Arc::new(incremental_scoring.clone()));
        log_cache.register_processor(std::sync::Arc::new(stats.clone()));
        log_cache.register_processor(std::sync::Arc::new(bandmap.clone()));
        log_cache.register_processor(std::sync::Arc::new(supercheckpartial.clone()));
        AppState {
            db,
            radio_io,
            log_events,
            contest_rules,
            bands,
            voice_keyer,
            blocking_work,
            config_update_lock: Default::default(),
            client_radios: Default::default(),
            auth: auth::AuthService::new(auth_config),
            user_data_dir: data_dir.clone(),
            installed_data_dir: data_dir,
            log_cache,
            incremental_scoring,
            stats,
            bandmap,
            supercheckpartial,
            dxcc,
            dxcluster: DxClusterManager::new(),
        }
    }

    pub(crate) fn cache_test_state() -> AppState {
        cache_test_state_with_auth(AuthConfig {
            login_user: String::new(),
            login_password: String::new(),
        })
    }

    pub(crate) fn auth_test_state() -> AppState {
        cache_test_state_with_auth(AuthConfig {
            login_user: "user".to_string(),
            login_password: auth::hash_password("pass").unwrap(),
        })
    }

    pub(crate) fn cache_test_contact(call: &str) -> Contact {
        build_contact(
            Map::new(),
            Map::from_iter([
                ("CALL".into(), json!(call)),
                ("STATION_CALLSIGN".into(), json!("N0CALL")),
                ("QSO_DATE_TIME_ON".into(), json!(1_700_000_000_i64)),
                ("BAND".into(), json!("20m")),
                ("FREQ".into(), json!(14_025_000)),
                ("MODE".into(), json!("CW")),
                ("RST_SENT".into(), json!(599)),
                ("RST_RCVD".into(), json!(599)),
                ("CQZ".into(), json!(5)),
                ("MY_CQ_ZONE".into(), json!(4)),
            ]),
        )
    }

    pub(crate) async fn wpx_test_log(state: &AppState) -> crate::db::Log {
        state
            .db
            .create_log(NewLog {
                name: "Warned".into(),
                contest_id: "CQ-WPX-CW".into(),
                station_callsign: "N0CALL".into(),
                contest_params: json!({}),
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn auth_middleware_refreshes_committed_config_even_without_handler_side_effects() {
        use base64::Engine;
        use tower::ServiceExt;
        let state = cache_test_state();
        let view = state.db.config_view().await.unwrap();
        let change = |password| db::UpdateConfig {
            iaru_region: view.iaru_region,
            login_user: "test".into(),
            login_password: password,
            dxcluster_enabled: view.dxcluster_enabled,
            dxcluster_host: view.dxcluster_host.clone(),
            dxcluster_port: view.dxcluster_port,
            dxcluster_callsign: view.dxcluster_callsign.clone(),
            dxcluster_max_age_min: view.dxcluster_max_age_min,
            dxcluster_commands: view.dxcluster_commands.clone(),
        };
        let app = Router::new()
            .route("/protected", get(|| async { StatusCode::OK }))
            .layer(middleware::from_fn_with_state(
                AuthMiddlewareState {
                    db: state.db.clone(),
                    auth: state.auth.clone(),
                },
                cached_basic_auth,
            ));
        state
            .db
            .update_config(change(db::LoginPasswordUpdate::Set(
                auth::hash_password("secret").unwrap(),
            )))
            .await
            .unwrap();
        let before = state.db.test_counters();
        let request = axum::http::Request::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let credentials = base64::engine::general_purpose::STANDARD.encode("test:secret");
        let request = axum::http::Request::builder()
            .uri("/protected")
            .header(header::AUTHORIZATION, format!("Basic {credentials}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(state.db.test_counters(), before);
        state
            .db
            .update_config(change(db::LoginPasswordUpdate::Disable))
            .await
            .unwrap();
        let before = state.db.test_counters();
        let request = axum::http::Request::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::OK);
        assert_eq!(state.db.test_counters(), before);
    }

    #[test]
    fn websocket_log_entry_is_only_sent_to_matching_log() {
        let event = ServerMessage::LogEntry {
            contact: committed_contact(1, "origin-session"),
        };

        assert!(websocket_log_event_for_client(event.clone(), "other-session", Some(1)).is_some());
        assert!(websocket_log_event_for_client(event, "other-session", Some(2)).is_none());
    }

    #[test]
    fn websocket_log_entry_skips_same_session_echoes() {
        let event = ServerMessage::LogEntry {
            contact: committed_contact(1, "origin-session"),
        };

        assert!(websocket_log_event_for_client(event, "origin-session", Some(1)).is_none());
    }

    #[test]
    fn websocket_contact_deleted_and_score_updates_are_log_scoped() {
        let deleted = ServerMessage::ContactDeleted { id: 55, log_id: 7 };
        assert!(websocket_log_event_for_client(deleted.clone(), "session", Some(7)).is_some());
        assert!(websocket_log_event_for_client(deleted, "session", Some(8)).is_none());

        let score = ServerMessage::ScoreUpdate {
            log_id: 7,
            qso_count: 10,
            multipliers: 3,
            bonus_points: 5,
            total_score: 35,
        };
        assert!(websocket_log_event_for_client(score.clone(), "session", Some(7)).is_some());
        assert!(websocket_log_event_for_client(score, "session", Some(8)).is_none());
    }

    #[test]
    fn websocket_supercheckpartial_updates_are_broadcast_globally() {
        let update = ServerMessage::SupercheckpartialUpdate {
            callsigns: vec!["K1ABC".to_string()],
        };

        assert!(websocket_log_event_for_client(update.clone(), "session-a", Some(7)).is_some());
        assert!(websocket_log_event_for_client(update.clone(), "session-a", Some(8)).is_some());
        assert!(websocket_log_event_for_client(update, "session-a", None).is_none());
    }

    #[test]
    fn radio_view_uses_radio_specific_websocket_uri() {
        assert_eq!(radio_websocket_url(3), "/radiows?radio_id=3");
    }

    #[test]
    fn client_radio_registration_requires_a_loopback_websocket_url() {
        assert!(validate_client_radio_ws_url("ws://127.0.0.1:49152/radiows").is_ok());
        assert!(validate_client_radio_ws_url("ws://127.0.0.1:49152/radiows?logger_id=one").is_ok());

        for value in [
            "wss://127.0.0.1:49152/radiows",
            "ws://localhost:49152/radiows",
            "ws://127.0.0.1/radiows",
            "ws://127.0.0.1:49152/other",
            "ws://user:password@127.0.0.1:49152/radiows",
        ] {
            let error = validate_client_radio_ws_url(value).expect_err("URL should be rejected");
            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{value}");
        }
    }

    #[test]
    fn client_radio_identifiers_must_be_uuids() {
        assert_eq!(
            validate_client_instance_id("B55168F4-5D76-4EED-A17F-67B42167AC42").unwrap(),
            "b55168f4-5d76-4eed-a17f-67b42167ac42"
        );
        assert_eq!(
            validate_client_instance_id("not-a-uuid")
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_client_radio_lease_request(&ClientRadioLeaseRequest {
                radio_id: 0,
                lease_id: Uuid::new_v4().to_string(),
            })
            .unwrap_err()
            .status,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn auth_config_or_disabled_returns_loaded_auth_config() {
        let config = AuthConfig {
            login_user: "greg".to_string(),
            login_password: "hash".to_string(),
        };

        let loaded = auth_config_or_disabled(Ok(config.clone()));

        assert_eq!(loaded.login_user, config.login_user);
        assert_eq!(loaded.login_password, config.login_password);
    }

    #[test]
    fn auth_config_or_disabled_falls_back_to_disabled_auth() {
        let loaded = auth_config_or_disabled(Err(rusqlite::Error::InvalidQuery));

        assert!(loaded.login_user.is_empty());
        assert!(loaded.login_password.is_empty());
    }
}
