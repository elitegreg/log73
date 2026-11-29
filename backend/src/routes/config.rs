use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::time::Duration;

use axum::{
    Json,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use radio_io::modes;
use tracing::{debug, error, info, warn};

use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::bands;
use crate::contest_rules::ContestRules;
use crate::db;
use crate::validation;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct ContestSettingsQuery {
    pub(crate) contest_id: Option<String>,
}

pub(crate) async fn list_contest_rules(
    State(app_state): State<AppState>,
) -> Json<Vec<crate::contest_rules::ContestSummary>> {
    Json(app_state.contest_rules.summaries())
}

pub(crate) async fn contest_settings(
    State(app_state): State<AppState>,
    Query(query): Query<ContestSettingsQuery>,
) -> Json<ContestRules> {
    let rules = query
        .contest_id
        .as_deref()
        .and_then(|contest_id| app_state.contest_rules.get(contest_id))
        .or_else(|| app_state.contest_rules.default_contest())
        .expect("contest rules store should not be empty")
        .clone();
    Json(rules)
}

pub(crate) async fn bands_catalog(State(app_state): State<AppState>) -> Json<Vec<bands::Band>> {
    Json(app_state.bands.snapshot().as_ref().clone())
}

pub(crate) async fn modes_catalog() -> Json<Vec<String>> {
    Json(
        modes::LOGGER_MODE_OPTIONS
            .iter()
            .map(|mode| (*mode).to_string())
            .collect(),
    )
}

pub(crate) async fn supercheckpartial_matches(
    State(app_state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    app_state.log_cache.refresh_loaded().await;
    cached_json_response_with_cache_control(
        &headers,
        &serde_json::json!({ "callsigns": app_state.supercheckpartial.callsigns() }),
        REVALIDATED_REFERENCE_DATA_CACHE_CONTROL,
    )
}

pub(crate) async fn dxcc_data(State(app_state): State<AppState>, headers: HeaderMap) -> Response {
    cached_json_response_with_cache_control(
        &headers,
        &serde_json::json!({ "dxcc": app_state.dxcc.as_ref() }),
        REVALIDATED_REFERENCE_DATA_CACHE_CONTROL,
    )
}

pub(crate) async fn config(State(app_state): State<AppState>) -> ApiResult<db::ConfigView> {
    app_state
        .db
        .config_view()
        .await
        .map(Json)
        .map_err(|error| ApiError::internal(error.to_string()))
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct UpdateConfigPayload {
    #[serde(default = "default_iaru_region")]
    pub(crate) iaru_region: i64,
    #[serde(default)]
    pub(crate) login_user: String,
    #[serde(default)]
    pub(crate) login_password_change: Option<String>,
    #[serde(default)]
    pub(crate) login_password_confirm: Option<String>,
    #[serde(default)]
    pub(crate) disable_login: bool,
    #[serde(default)]
    pub(crate) dxcluster_enabled: bool,
    #[serde(default)]
    pub(crate) dxcluster_host: String,
    #[serde(default = "default_dxcluster_port")]
    pub(crate) dxcluster_port: u16,
    #[serde(default)]
    pub(crate) dxcluster_callsign: String,
    #[serde(default = "default_dxcluster_max_age_min")]
    pub(crate) dxcluster_max_age_min: u16,
    #[serde(default)]
    pub(crate) dxcluster_commands: String,
}

fn default_dxcluster_port() -> u16 {
    db::DEFAULT_DXCLUSTER_PORT
}

fn default_iaru_region() -> i64 {
    db::DEFAULT_IARU_REGION
}

fn default_dxcluster_max_age_min() -> u16 {
    db::DEFAULT_DXCLUSTER_MAX_AGE_MIN
}

const MAX_CLIENT_ERROR_TEXT_LENGTH: usize = 4096;
const MAX_CLIENT_ERROR_JSON_LENGTH: usize = 8192;

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct ClientErrorPayload {
    pub(crate) name: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) stack: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct ClientErrorReportPayload {
    pub(crate) source: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) user_agent: Option<String>,
    pub(crate) error: Option<ClientErrorPayload>,
    pub(crate) details: Option<serde_json::Value>,
}

fn truncate_text(value: &str, max_len: usize) -> String {
    if value.chars().count() <= max_len {
        return value.to_string();
    }
    value.chars().take(max_len).collect()
}

fn normalized_text(value: Option<&str>, max_len: usize) -> Option<String> {
    let text = value.unwrap_or("").trim();
    if text.is_empty() {
        return None;
    }
    Some(truncate_text(text, max_len))
}

fn normalized_json_text(value: Option<&serde_json::Value>, max_len: usize) -> Option<String> {
    let value = value?;
    let serialized = serde_json::to_string(value)
        .unwrap_or_else(|error| format!("<unable to serialize client error details: {error}>"));
    Some(truncate_text(&serialized, max_len))
}

pub(crate) async fn report_client_error(
    ApiJson(payload): ApiJson<ClientErrorReportPayload>,
) -> StatusCode {
    let source = normalized_text(payload.source.as_deref(), MAX_CLIENT_ERROR_TEXT_LENGTH)
        .unwrap_or_else(|| "frontend".to_string());
    let message = normalized_text(payload.message.as_deref(), MAX_CLIENT_ERROR_TEXT_LENGTH);
    let url = normalized_text(payload.url.as_deref(), MAX_CLIENT_ERROR_TEXT_LENGTH);
    let user_agent = normalized_text(payload.user_agent.as_deref(), MAX_CLIENT_ERROR_TEXT_LENGTH);
    let error_name = normalized_text(
        payload
            .error
            .as_ref()
            .and_then(|error| error.name.as_deref()),
        MAX_CLIENT_ERROR_TEXT_LENGTH,
    );
    let error_message = normalized_text(
        payload
            .error
            .as_ref()
            .and_then(|error| error.message.as_deref()),
        MAX_CLIENT_ERROR_TEXT_LENGTH,
    );
    let error_stack = normalized_text(
        payload
            .error
            .as_ref()
            .and_then(|error| error.stack.as_deref()),
        MAX_CLIENT_ERROR_JSON_LENGTH,
    );
    let details = normalized_json_text(payload.details.as_ref(), MAX_CLIENT_ERROR_JSON_LENGTH);

    error!(
        source = %source,
        client_message = message.as_deref().unwrap_or(""),
        url = url.as_deref().unwrap_or(""),
        user_agent = user_agent.as_deref().unwrap_or(""),
        error_name = error_name.as_deref().unwrap_or(""),
        error_message = error_message.as_deref().unwrap_or(""),
        error_stack = error_stack.as_deref().unwrap_or(""),
        details = details.as_deref().unwrap_or(""),
        "frontend client error reported"
    );

    StatusCode::NO_CONTENT
}

pub(crate) async fn update_config(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<UpdateConfigPayload>,
) -> ApiResult<db::ConfigView> {
    debug!("update config PUT request");
    let _config_update_guard = app_state.config_update_lock.lock().await;
    if !(1..=3).contains(&payload.iaru_region) {
        return Err(ApiError::bad_request("IARU region must be 1, 2, or 3"));
    }
    let current_region = app_state
        .db
        .iaru_region()
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let replacement_bands = if current_region == payload.iaru_region {
        None
    } else {
        let user_data_dir = app_state.user_data_dir.clone();
        let installed_data_dir = app_state.installed_data_dir.clone();
        let region = payload.iaru_region;
        Some(
            app_state
                .blocking_work
                .run("load_region_bands", move || {
                    bands::load_region_bands(&user_data_dir, &installed_data_dir, region)
                })
                .await
                .map_err(ApiError::internal)?,
        )
    };
    let login_password = match validation::validate_auth_config(
        &payload.login_user,
        payload.login_password_change.as_deref(),
        payload.login_password_confirm.as_deref(),
        payload.disable_login,
    ) {
        Ok(validation::LoginPasswordChange::Preserve) => db::LoginPasswordUpdate::Preserve,
        Ok(validation::LoginPasswordChange::Disable) => db::LoginPasswordUpdate::Disable,
        Ok(validation::LoginPasswordChange::Change(password)) => db::LoginPasswordUpdate::Set(
            app_state
                .auth
                .hash_password(password)
                .await
                .map_err(ApiError::internal)?,
        ),
        Err(error) => return Err(ApiError::bad_request(error)),
    };
    if let Err(error) = validation::validate_dxcluster_config(
        &payload.dxcluster_host,
        payload.dxcluster_port,
        &payload.dxcluster_callsign,
        payload.dxcluster_max_age_min,
        &payload.dxcluster_commands,
    ) {
        return Err(ApiError::bad_request(error));
    }

    app_state
        .db
        .update_config(db::UpdateConfig {
            iaru_region: payload.iaru_region,
            login_user: payload.login_user,
            login_password,
            dxcluster_enabled: payload.dxcluster_enabled,
            dxcluster_host: payload.dxcluster_host,
            dxcluster_port: payload.dxcluster_port,
            dxcluster_callsign: payload.dxcluster_callsign,
            dxcluster_max_age_min: payload.dxcluster_max_age_min,
            dxcluster_commands: payload.dxcluster_commands,
        })
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;

    if let Some(replacement_bands) = replacement_bands {
        app_state.bands.replace(replacement_bands);
        info!(
            iaru_region = payload.iaru_region,
            bands = app_state.bands.snapshot().len(),
            "updated amateur radio band catalog"
        );
    }

    app_state
        .db
        .with_auth_config(|config| app_state.auth.replace_config(config.clone()));
    match app_state.db.dxcluster_config().await {
        Ok(config) => {
            app_state
                .bandmap
                .set_max_age(Duration::from_secs(u64::from(config.max_age_min) * 60));
            app_state.dxcluster.apply_config(config).await;
        }
        Err(error) => warn!(%error, "failed to reload DX Cluster config after update"),
    }

    app_state
        .db
        .config_view()
        .await
        .map(Json)
        .map_err(|error| ApiError::internal(error.to_string()))
}

// Keep reference-data response bodies cached, but revalidate their ETags so
// CTY updates after a backend restart and dynamic SCP updates are picked up.
pub(crate) const REVALIDATED_REFERENCE_DATA_CACHE_CONTROL: &str = "private, no-cache";

pub(crate) fn cached_json_response_with_cache_control<T: serde::Serialize>(
    request_headers: &HeaderMap,
    value: &T,
    cache_control: &str,
) -> Response {
    let body = serde_json::to_vec(value).expect("reference data should serialize");
    let etag = reference_data_etag(&body);
    let response = Response::builder()
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::ETAG, &etag);

    if if_none_match_matches(request_headers, &etag) {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .expect("not modified response should build");
    }

    response
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("json response should build")
}

pub(crate) fn if_none_match_matches(request_headers: &HeaderMap, etag: &str) -> bool {
    request_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|candidate| candidate == "*" || candidate == etag)
        })
        .unwrap_or(false)
}

pub(crate) fn reference_data_etag(body: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    hasher.write(body);
    format!("W/\"{:x}-{}\"", hasher.finish(), body.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use serde_json::json;

    #[test]
    fn config_update_payload_defaults_to_region_two_and_accepts_all_regions() {
        let default_payload: UpdateConfigPayload =
            serde_json::from_value(json!({})).expect("default config payload parses");
        assert_eq!(default_payload.iaru_region, db::DEFAULT_IARU_REGION);

        for region in 1..=3 {
            let payload: UpdateConfigPayload = serde_json::from_value(json!({
                "iaru_region": region
            }))
            .expect("configured region parses");
            assert_eq!(payload.iaru_region, region);
        }
    }

    #[test]
    fn cached_json_response_sets_revalidation_cache_headers_and_etag() {
        let headers = HeaderMap::new();
        let response = cached_json_response_with_cache_control(
            &headers,
            &json!({ "ok": true }),
            REVALIDATED_REFERENCE_DATA_CACHE_CONTROL,
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static(
                REVALIDATED_REFERENCE_DATA_CACHE_CONTROL
            ))
        );
        assert!(response.headers().contains_key(header::ETAG));
    }

    #[test]
    fn revalidated_reference_data_cache_response_requires_revalidation() {
        let headers = HeaderMap::new();
        for value in [
            json!({ "dxcc": { "entities": [], "rules": [] } }),
            json!({ "callsigns": ["K1ABC"] }),
        ] {
            let response = cached_json_response_with_cache_control(
                &headers,
                &value,
                REVALIDATED_REFERENCE_DATA_CACHE_CONTROL,
            );

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL),
                Some(&HeaderValue::from_static(
                    REVALIDATED_REFERENCE_DATA_CACHE_CONTROL
                ))
            );
            assert!(response.headers().contains_key(header::ETAG));
        }
    }

    #[test]
    fn cached_json_response_returns_not_modified_for_matching_etag() {
        let body = serde_json::to_vec(&json!({ "ok": true, "callsigns": ["K1ABC"] }))
            .expect("json should serialize");
        let etag = reference_data_etag(&body);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&etag).expect("etag header should parse"),
        );

        let response = cached_json_response_with_cache_control(
            &headers,
            &json!({ "ok": true, "callsigns": ["K1ABC"] }),
            REVALIDATED_REFERENCE_DATA_CACHE_CONTROL,
        );

        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            response.headers().get(header::ETAG),
            Some(&HeaderValue::from_str(&etag).expect("etag header should parse"))
        );
    }
}
