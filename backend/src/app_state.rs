use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;

use crate::api_error::ApiError;
use crate::auth::AuthService;
use crate::bandmap::BandMapManager;
use crate::bands::BandCatalog;
use crate::blocking::BlockingWork;
use crate::client_radios::ClientRadioRegistry;
use crate::contest_rules::ContestRulesStore;
use crate::db;
use crate::dxcc;
use crate::dxcluster::DxClusterManager;
use crate::log_cache::LogCache;
use crate::radio::ServerMessage;
use crate::scoring::IncrementalScoreTracker;
use crate::stats::StatsTracker;
use crate::supercheckpartial::SuperCheckPartial;
use radio_io::RadioWebSocketState;
use radio_io::voice_keyer::VoiceKeyer;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) radio_io: RadioWebSocketState,
    pub(crate) client_radios: ClientRadioRegistry,
    pub(crate) log_events: broadcast::Sender<ServerMessage>,
    pub(crate) db: db::Database,
    pub(crate) auth: AuthService,
    pub(crate) blocking_work: BlockingWork,
    pub(crate) config_update_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) contest_rules: ContestRulesStore,
    pub(crate) bands: BandCatalog,
    pub(crate) user_data_dir: PathBuf,
    pub(crate) installed_data_dir: PathBuf,
    pub(crate) log_cache: LogCache,
    pub(crate) incremental_scoring: IncrementalScoreTracker,
    pub(crate) stats: StatsTracker,
    pub(crate) supercheckpartial: SuperCheckPartial,
    pub(crate) dxcc: Arc<dxcc::DxccDatabase>,
    pub(crate) dxcluster: DxClusterManager,
    pub(crate) bandmap: BandMapManager,
    pub(crate) voice_keyer: VoiceKeyer,
}

#[derive(Clone)]
pub(crate) struct AuthMiddlewareState {
    pub(crate) db: db::Database,
    pub(crate) auth: AuthService,
}

impl AppState {
    pub(crate) async fn sanitize_radio(
        &self,
        mut record: db::RadioRecord,
    ) -> Result<db::RadioRecord, String> {
        if record.control_location == db::RadioControlLocation::Client {
            return Ok(record);
        }
        let keyer = self.voice_keyer.clone();
        self.blocking_work
            .run("validate_radio_devices", move || {
                keyer.sanitize_radio_config(&mut record.config);
                Ok(record)
            })
            .await
    }

    pub(crate) async fn sync_voice_messages(&self, config: db::RadioConfig) -> Result<(), String> {
        let keyer = self.voice_keyer.clone();
        self.blocking_work
            .run("sync_voice_assets", move || {
                keyer.sync_radio_messages(&config)
            })
            .await
    }

    pub(crate) async fn validate_radio_voice_messages(
        &self,
        messages: String,
    ) -> Result<(), ApiError> {
        let keyer = self.voice_keyer.clone();
        self.blocking_work
            .run("validate_voice_assets", move || {
                Ok(keyer.validate_radio_voice_messages(&messages).map(|_| ()))
            })
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::bad_request)
    }
}
