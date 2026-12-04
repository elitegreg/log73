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

use bandmap::BandMapManager;
use clap::Parser;
use client_radios::ClientRadioRegistry;
use contest_rules::ContestRulesStore;
use db::{AuthConfig, Database};
use dxcluster::{DxClusterEvent, DxClusterManager};
use log_cache::LogCache;
use radio_io::voice_keyer::VoiceKeyer;
use radio_io::{RadioIoConfig, RadioManager, RadioWebSocketState};
use scoring::{IncrementalScoreTracker, ScoringModules};
use stats::StatsTracker;
use std::{
    fs,
    path::{Path as FsPath, PathBuf},
    time::Duration,
};
use supercheckpartial::SuperCheckPartial;
use tokio::sync::broadcast;
use tracing::{info, warn};

pub(crate) use app_state::AppState;
pub(crate) use logging::init_tracing;
pub(crate) use routes::app_router;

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
    let dxcluster_config = db.dxcluster_config().await;
    let max_age_min = dxcluster_config
        .as_ref()
        .map_or(db::DEFAULT_DXCLUSTER_MAX_AGE_MIN, |config| {
            config.max_age_min
        });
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
    let bandmap = BandMapManager::new(
        band_catalog.clone(),
        Duration::from_secs(u64::from(max_age_min) * 60),
    );
    spawn_dxcluster_bandmap_bridge(&dxcluster, bandmap.clone());
    match dxcluster_config {
        Ok(config) => dxcluster.apply_config(config).await,
        Err(error) => warn!(%error, "failed to load DX Cluster config; listener task not started"),
    }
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

fn spawn_dxcluster_bandmap_bridge(dxcluster: &DxClusterManager, bandmap: BandMapManager) {
    let mut events = dxcluster.subscribe();
    tokio::spawn(async move {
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

    #[tokio::test]
    async fn bandmap_receives_spots_published_before_bridge_task_runs() {
        let dxcluster = DxClusterManager::new();
        let bandmap = BandMapManager::new(
            bands::BandCatalog::new(Vec::new()),
            Duration::from_secs(3600),
        );
        let mut updates = bandmap.subscribe();

        spawn_dxcluster_bandmap_bridge(&dxcluster, bandmap);
        dxcluster
            .add_manual_spot(14_074_000, "K1ABC".into(), None)
            .await;

        let update = tokio::time::timeout(Duration::from_secs(1), updates.recv())
            .await
            .expect("the first cluster spot should reach the band map")
            .unwrap();
        let bandmap::BandMapEvent::SpotUpserted { spot, .. } = update else {
            panic!("expected a band map spot");
        };
        assert_eq!(spot.call_dx, "K1ABC");
    }

    pub(crate) fn committed_contact(log_id: i64, session_id: &str) -> Contact {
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
