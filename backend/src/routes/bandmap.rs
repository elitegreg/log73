use axum::{
    Json,
    extract::{Path, Query, State},
};
use tracing::debug;

use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::bandmap::{CqSpotInput, InUseSpotInput, LocalSpotInput};
use crate::validation;

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct BandMapSpotsQuery {
    pub(crate) log_id: Option<i64>,
}

pub(crate) async fn bandmap_spots(
    State(app_state): State<AppState>,
    Query(query): Query<BandMapSpotsQuery>,
) -> Json<serde_json::Value> {
    if let Some(log_id) = query.log_id {
        if let Err(error) = app_state.log_cache.ensure_loaded(log_id).await {
            debug!(log_id, %error, "cannot load bandmap log");
        }
    } else {
        app_state.log_cache.refresh_loaded().await;
    }
    let (sequence, spots) = app_state.bandmap.snapshot(query.log_id);
    Json(serde_json::json!({ "sequence": sequence, "spots": spots }))
}

#[derive(Debug, serde::Deserialize)]
#[serde(tag = "spot_type", rename_all = "snake_case")]
pub(crate) enum SaveBandMapSpotPayload {
    Local {
        frequency_hz: u64,
        call: String,
        #[serde(default)]
        comment: String,
        #[serde(default)]
        exchange_fields: Option<serde_json::Map<String, serde_json::Value>>,
        radio_id: Option<i64>,
        log_id: Option<i64>,
    },
    Cq {
        frequency_hz: u64,
        radio_id: i64,
    },
    InUse {
        frequency_hz: u64,
    },
}

pub(crate) async fn save_bandmap_spot(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<SaveBandMapSpotPayload>,
) -> ApiResult<serde_json::Value> {
    match payload {
        SaveBandMapSpotPayload::Local {
            frequency_hz,
            call,
            comment,
            exchange_fields,
            radio_id,
            log_id,
        } => {
            if let Err(error) =
                validation::validate_dxcluster_spot_request(frequency_hz, &call, &comment)
            {
                return Err(ApiError::bad_request(error));
            }
            let radio_name = radio_name_for_optional_id(&app_state, radio_id).await?;
            let spot = app_state.bandmap.upsert_local_spot(LocalSpotInput {
                frequency_hz,
                call_dx: call.trim().to_uppercase(),
                comment: (!comment.trim().is_empty()).then(|| comment.trim().to_string()),
                radio_id,
                radio_name,
                log_id,
                exchange_fields,
                received_at: None,
            });
            Ok(Json(serde_json::json!({ "spot": spot })))
        }
        SaveBandMapSpotPayload::Cq {
            frequency_hz,
            radio_id,
        } => {
            validation::validate_radio_frequency_hz(frequency_hz).map_err(ApiError::bad_request)?;
            let radio_name = required_radio_name_for_id(&app_state, radio_id).await?;
            let Some(spot) = app_state.bandmap.upsert_cq(CqSpotInput {
                frequency_hz,
                radio_id,
                radio_name,
            }) else {
                return Err(ApiError::bad_request(
                    "CQ mark frequency must be inside a known band",
                ));
            };
            Ok(Json(serde_json::json!({ "spot": spot })))
        }
        SaveBandMapSpotPayload::InUse { frequency_hz } => {
            validation::validate_radio_frequency_hz(frequency_hz).map_err(ApiError::bad_request)?;
            let spot = app_state
                .bandmap
                .upsert_in_use(InUseSpotInput { frequency_hz });
            Ok(Json(serde_json::json!({ "spot": spot })))
        }
    }
}

pub(crate) async fn delete_bandmap_spot(
    State(app_state): State<AppState>,
    Path(id): Path<u64>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "deleted": app_state.bandmap.delete_spot(id) }))
}

async fn required_radio_name_for_id(
    app_state: &AppState,
    radio_id: i64,
) -> Result<String, ApiError> {
    app_state
        .db
        .radio(radio_id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .map(|radio| radio.name.clone())
        .ok_or_else(|| ApiError::not_found(format!("radio {radio_id} not found")))
}

async fn radio_name_for_optional_id(
    app_state: &AppState,
    radio_id: Option<i64>,
) -> Result<Option<String>, ApiError> {
    match radio_id {
        Some(radio_id) => required_radio_name_for_id(app_state, radio_id)
            .await
            .map(Some),
        None => Ok(None),
    }
}
