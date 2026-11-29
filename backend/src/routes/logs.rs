use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use tracing::{debug, error};

use super::{require_log, send_score_update};
use crate::adif;
use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::cabrillo;
use crate::db;
use crate::logging::debug_payload_log;
use crate::radio::ServerMessage;
use crate::scoring::score_contacts;
use crate::stats::LogStatsSnapshot;
use crate::validation;

pub(crate) async fn logs(State(app_state): State<AppState>) -> ApiResult<Vec<db::Log>> {
    app_state.db.logs().await.map(Json).map_err(|error| {
        error!(%error, "failed to load logs");
        ApiError::internal(error.to_string())
    })
}

pub(crate) async fn log(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<db::Log> {
    match app_state.db.log(id).await {
        Ok(Some(log)) => Ok(Json(log)),
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

pub(crate) async fn create_log(
    State(app_state): State<AppState>,
    ApiJson(payload): ApiJson<db::NewLog>,
) -> ApiResult<db::Log> {
    debug!(payload = %debug_payload_log(&payload), "create log POST body");
    if let Err(error) = validation::validate_new_log(&app_state.contest_rules, &payload) {
        return Err(ApiError::bad_request(error));
    }
    app_state
        .db
        .create_log(payload)
        .await
        .map(Json)
        .map_err(|error| ApiError::internal(error.to_string()))
}

pub(crate) async fn update_log(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
    ApiJson(payload): ApiJson<db::UpdateLog>,
) -> ApiResult<db::Log> {
    debug!(id, payload = %debug_payload_log(&payload), "update log PUT body");
    let log = match app_state.db.log(id).await {
        Ok(Some(log)) => log,
        Ok(None) => return Err(ApiError::not_found("not found")),
        Err(error) => return Err(ApiError::internal(error.to_string())),
    };
    let Some(rules) = app_state.contest_rules.get(&log.contest_id) else {
        return Err(ApiError::bad_request(format!(
            "unknown contest: {}",
            log.contest_id
        )));
    };
    if let Err(error) = validation::validate_update_log(rules, &payload) {
        return Err(ApiError::bad_request(error));
    }
    match app_state.db.update_log(id, payload).await {
        Ok(Some(log)) => {
            app_state.log_cache.remove_log(id).await;
            Ok(Json(log))
        }
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct CabrilloExportPayload {
    #[serde(default)]
    pub(crate) export_params: serde_json::Value,
}

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct AdifImportPayload {
    #[serde(default)]
    pub(crate) adif: String,
    #[serde(default)]
    pub(crate) mappings: adif::ImportMappings,
}

pub(crate) async fn export_cabrillo(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
    ApiJson(payload): ApiJson<CabrilloExportPayload>,
) -> Result<Response, ApiError> {
    let snapshot = app_state
        .db
        .log_snapshot(id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("not found"))?;
    let log = snapshot.log;
    let rules = app_state
        .contest_rules
        .get(&log.contest_id)
        .ok_or_else(|| ApiError::bad_request(format!("unknown contest: {}", log.contest_id)))?;
    validation::validate_cabrillo_export_params(rules, &payload.export_params)
        .map_err(ApiError::bad_request)?;
    let mut contacts = snapshot.contacts.to_vec();
    contacts.sort_by_key(contact_score_order);
    let mut scored_contacts = contacts.clone();
    let claimed_score =
        score_contacts(rules, log.contest_params.clone(), &mut scored_contacts).score;
    let band_snapshot = app_state.bands.snapshot();
    let text = cabrillo::render_log(
        rules,
        &log,
        &contacts,
        &payload.export_params,
        claimed_score,
        band_snapshot.as_ref(),
    )
    .map_err(ApiError::bad_request)?;
    Ok(download_response(
        text,
        "text/plain; charset=utf-8",
        &cabrillo::export_filename(&log),
    ))
}

pub(crate) async fn export_adif(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let snapshot = app_state
        .db
        .log_snapshot(id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found("not found"))?;
    let log = snapshot.log;
    let text = adif::render_log(&log, &snapshot.contacts.to_vec()).map_err(ApiError::internal)?;
    Ok(download_response(
        text,
        "text/plain; charset=utf-8",
        &adif::export_filename(&log),
    ))
}

pub(crate) async fn import_adif(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
    ApiJson(payload): ApiJson<AdifImportPayload>,
) -> ApiResult<serde_json::Value> {
    let log = match app_state.db.log(id).await {
        Ok(Some(log)) => log,
        Ok(None) => return Err(ApiError::not_found("not found")),
        Err(error) => return Err(ApiError::internal(error.to_string())),
    };
    let Some(rules) = app_state.contest_rules.get(&log.contest_id) else {
        return Err(ApiError::bad_request(format!(
            "unknown contest: {}",
            log.contest_id
        )));
    };

    let imported = match adif::import_contacts(&log, rules, &payload.adif, &payload.mappings) {
        Ok(imported) => imported,
        Err(error) => {
            return Err(import_api_error(
                ApiError::bad_request(error.error.clone()),
                error,
            ));
        }
    };
    let contacts = imported
        .iter()
        .map(|imported| imported.contact.clone())
        .collect::<Vec<_>>();

    if let Err((index, error)) = validation::validate_import_contacts(
        &app_state.db,
        &app_state.contest_rules,
        app_state.bands.snapshot().as_ref(),
        id,
        &contacts,
    )
    .await
    {
        let line = imported
            .get(index)
            .map(|imported| imported.line)
            .unwrap_or(1);
        let import_error = adif::ImportError {
            line,
            error: error.to_string(),
        };
        return Err(import_api_error(error.into(), import_error));
    }

    match app_state.log_cache.upsert_contacts(id, contacts).await {
        Ok(result) => {
            for contact in &result.contacts {
                let _ = app_state.log_events.send(ServerMessage::LogEntry {
                    contact: contact.clone(),
                });
            }
            for contact in result.changed_contacts {
                let _ = app_state
                    .log_events
                    .send(ServerMessage::LogEntry { contact });
            }

            let totals = app_state.incremental_scoring.totals(id).unwrap_or_default();
            send_score_update(&app_state, id, &totals);

            let imported = result.contacts.len();
            Ok(Json(serde_json::json!({
                "imported": imported,
                "contacts": result.contacts,
            })))
        }
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

fn import_api_error(error: ApiError, diagnostic: adif::ImportError) -> ApiError {
    error
        .with_detail("line", diagnostic.line)
        .with_detail("errors", serde_json::json!([diagnostic]))
}

fn download_response(body: String, content_type: &str, filename: &str) -> axum::response::Response {
    let mut response = body.into_response();
    if let Ok(content_type) = HeaderValue::from_str(content_type) {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
    }
    let filename = sanitize_download_filename(filename);
    if let Ok(disposition) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
    {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, disposition);
    }
    response
}

fn sanitize_download_filename(filename: &str) -> String {
    let trimmed = filename.trim();
    let (stem, extension) = match trimmed.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            (stem, Some(extension))
        }
        _ => (trimmed, None),
    };

    let sanitized_stem = stem
        .chars()
        .map(|character| match character {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '-' => character,
            _ => '_',
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    let sanitized_stem = if sanitized_stem.is_empty() {
        "download".to_string()
    } else {
        sanitized_stem
    };

    match extension {
        Some(extension) => {
            let sanitized_extension = extension
                .chars()
                .map(|character| match character {
                    'A'..='Z' | 'a'..='z' | '0'..='9' => character,
                    _ => '_',
                })
                .collect::<String>();
            format!("{sanitized_stem}.{}", sanitized_extension)
        }
        None => sanitized_stem,
    }
}

pub(crate) async fn delete_log(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<serde_json::Value> {
    match app_state.db.delete_log(id).await {
        Ok(deleted) => {
            if deleted {
                app_state.log_cache.remove_log(id).await;
            }
            if !deleted {
                return Err(ApiError::not_found("not found"));
            }
            Ok(Json(serde_json::json!({ "deleted": true })))
        }
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

pub(crate) async fn log_qso_count(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<serde_json::Value> {
    match app_state.db.log(id).await {
        Ok(Some(_)) => {}
        Ok(None) => return Err(ApiError::not_found("not found")),
        Err(error) => return Err(ApiError::internal(error.to_string())),
    }

    match app_state.db.log_qso_count(id).await {
        Ok(qso_count) => Ok(Json(serde_json::json!({ "qso_count": qso_count }))),
        Err(error) => Err(ApiError::internal(error.to_string())),
    }
}

pub(crate) async fn log_stats(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<LogStatsSnapshot> {
    require_log(&app_state, id).await?;
    app_state
        .log_cache
        .ensure_loaded(id)
        .await
        .map_err(ApiError::internal)?;
    app_state
        .stats
        .snapshot(id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("not found"))
}

fn contact_score_order(contact: &db::Contact) -> (i64, i64) {
    (contact_epoch(contact), db::contact_id(contact).unwrap_or(0))
}

fn contact_epoch(contact: &db::Contact) -> i64 {
    db::contact_adif_value(contact, "QSO_DATE_TIME_ON")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn download_response_sanitizes_content_disposition_filename() {
        let response = download_response(
            "test".to_string(),
            "text/plain; charset=utf-8",
            "N0/CALL:\"bad\".adi",
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_DISPOSITION),
            Some(&HeaderValue::from_static(
                "attachment; filename=\"N0_CALL__bad.adi\""
            ))
        );
    }
}
