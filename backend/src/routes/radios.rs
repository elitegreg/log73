use axum::{
    Json,
    extract::{Path, State},
};
use tracing::{debug, error, warn};

use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::db;
use crate::logging::debug_payload_log;
use radio_io::{
    RadioMutationError, cw, list_serial_ports, modes, supported_drivers, voice_keyer,
    voice_messages,
};

pub(crate) async fn input_audio_devices(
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

pub(crate) async fn output_audio_devices(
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

#[derive(Debug, serde::Serialize)]
pub(crate) struct RadioView {
    #[serde(flatten)]
    pub(crate) config: db::RadioConfig,
    pub(crate) control_location: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) client_online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) radio_ws_url: Option<String>,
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

pub(crate) fn radio_websocket_url(radio_id: i64) -> String {
    format!("/radiows?radio_id={radio_id}")
}

pub(crate) async fn radios(State(app_state): State<AppState>) -> ApiResult<Vec<RadioView>> {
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
pub(crate) struct RadioKindOption {
    pub(crate) id: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) transmit_modes: Vec<String>,
    pub(crate) default_data_mode: String,
    pub(crate) default_rtty_mode: String,
    pub(crate) supports_cat_cw_keying: bool,
}

pub(crate) async fn radio_kinds() -> Json<Vec<RadioKindOption>> {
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
pub(crate) struct SerialPortOption {
    pub(crate) name: String,
    pub(crate) display_name: String,
}

pub(crate) async fn serial_ports(
    State(app_state): State<AppState>,
) -> ApiResult<Vec<SerialPortOption>> {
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

pub(crate) async fn radio(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<RadioView> {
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

pub(crate) async fn cw_labels(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<cw::CwLabels> {
    match app_state.db.radio(id).await {
        Ok(Some(radio)) => Ok(Json(cw::labels(&radio.cw_messages))),
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

pub(crate) async fn message_labels(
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
pub(crate) struct CwMessagesPayload {
    pub(crate) cw_messages: String,
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct DigitalMessagesPayload {
    pub(crate) digital_messages: String,
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct VoiceMessagesPayload {
    pub(crate) voice_messages: String,
}

pub(crate) async fn default_cw_messages() -> Json<String> {
    Json(cw::DEFAULT_CW_MESSAGES.to_string())
}

pub(crate) async fn validate_cw_messages(
    ApiJson(payload): ApiJson<CwMessagesPayload>,
) -> ApiResult<cw::CwLabels> {
    radio_io::validate_cw_messages(&payload.cw_messages).map_err(ApiError::bad_request)?;
    Ok(Json(cw::labels(&payload.cw_messages)))
}

pub(crate) async fn default_digital_messages() -> Json<String> {
    Json(radio_io::digital_messages::DEFAULT_DIGITAL_MESSAGES.to_string())
}

pub(crate) async fn validate_digital_messages(
    ApiJson(payload): ApiJson<DigitalMessagesPayload>,
) -> ApiResult<cw::CwLabels> {
    radio_io::validate_digital_messages(&payload.digital_messages)
        .map_err(ApiError::bad_request)?;
    Ok(Json(cw::labels(&payload.digital_messages)))
}

pub(crate) async fn default_voice_messages() -> Json<String> {
    Json(voice_messages::DEFAULT_VOICE_MESSAGES.to_string())
}

pub(crate) async fn validate_voice_messages(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<VoiceMessagesPayload>,
) -> ApiResult<voice_messages::VoiceLabels> {
    app_state
        .voice_keyer
        .validate_voice_messages(&payload.voice_messages)
        .map(Json)
        .map_err(ApiError::bad_request)
}

pub(crate) async fn create_radio(
    State(app_state): State<AppState>,
    ApiJson(mut payload): ApiJson<db::RadioPayload>,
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

pub(crate) async fn update_radio(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
    ApiJson(mut payload): ApiJson<db::RadioPayload>,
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
    payload: &db::RadioPayload,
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
    payload: &db::RadioPayload,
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

pub(crate) async fn delete_radio(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<bool> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_view_uses_radio_specific_websocket_uri() {
        assert_eq!(radio_websocket_url(3), "/radiows?radio_id=3");
    }
}
