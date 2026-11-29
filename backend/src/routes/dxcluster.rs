use axum::{
    Json,
    extract::State,
};

use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::validation;

pub(crate) async fn dxcluster_spots(State(app_state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "spots": app_state.dxcluster.spots().await }))
}

pub(crate) async fn clear_dxcluster_spots(
    State(app_state): State<AppState>,
) -> Json<serde_json::Value> {
    let deleted_ids = app_state.dxcluster.clear_spots().await;
    Json(serde_json::json!({ "deleted_ids": deleted_ids }))
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct SaveDxClusterSpotPayload {
    pub(crate) frequency_hz: u64,
    pub(crate) call: String,
    #[serde(default)]
    pub(crate) comment: String,
}

pub(crate) async fn save_dxcluster_spot(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<SaveDxClusterSpotPayload>,
) -> ApiResult<serde_json::Value> {
    if let Err(error) = validation::validate_dxcluster_spot_request(
        payload.frequency_hz,
        &payload.call,
        &payload.comment,
    ) {
        return Err(ApiError::bad_request(error));
    }

    let comment = payload.comment.trim();
    let spot = app_state
        .dxcluster
        .add_manual_spot(
            payload.frequency_hz,
            payload.call.trim().to_uppercase(),
            (!comment.is_empty()).then(|| comment.to_string()),
        )
        .await;

    Ok(Json(serde_json::json!({ "spot": spot })))
}
