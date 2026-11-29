use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use tracing::info;
use uuid::Uuid;

use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::client_radios::{HEARTBEAT_INTERVAL, LEASE_TIMEOUT};
use crate::db;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct RegisterClientRadioRequest {
    pub(crate) radio_ws_url: String,
    pub(crate) config: db::RadioPayload,
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct ClientRadioLeaseRequest {
    pub(crate) radio_id: i64,
    pub(crate) lease_id: String,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct ClientRadioRegistration {
    pub(crate) radio_id: i64,
    pub(crate) lease_id: String,
    pub(crate) heartbeat_interval_seconds: u64,
    pub(crate) lease_timeout_seconds: u64,
}

pub(crate) async fn register_client_radio(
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

pub(crate) async fn client_radio_heartbeat(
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

pub(crate) async fn client_radio_offline(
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
