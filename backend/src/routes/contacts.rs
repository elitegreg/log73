use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, Query, State},
};
use tracing::{debug, error};

use super::{require_log, send_score_update};
use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::db;
use crate::logging::debug_payload_log;
use crate::radio::ServerMessage;
use crate::validation;

const DEFAULT_CONTACTS_PAGE_LIMIT: usize = 200;
const MAX_CONTACTS_PAGE_LIMIT: usize = 1000;

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct ContactsQuery {
    pub(crate) limit: Option<usize>,
    pub(crate) offset: Option<usize>,
    pub(crate) callsign_prefix: Option<String>,
}

fn contacts_page(query: &ContactsQuery) -> Option<(usize, usize)> {
    if query.limit.is_none() && query.offset.is_none() {
        return None;
    }

    let limit = query
        .limit
        .unwrap_or(DEFAULT_CONTACTS_PAGE_LIMIT)
        .clamp(1, MAX_CONTACTS_PAGE_LIMIT);
    let offset = query.offset.unwrap_or(0);

    Some((limit, offset))
}

pub(crate) async fn contacts(
    State(app_state): State<AppState>,
    Path(log_id): Path<i64>,
    Query(query): Query<ContactsQuery>,
) -> ApiResult<Vec<db::Contact>> {
    require_log(&app_state, log_id).await?;
    let (limit, offset) = contacts_page(&query).unwrap_or((usize::MAX, 0));
    let callsign_prefix = query
        .callsign_prefix
        .as_deref()
        .map(str::trim)
        .filter(|callsign_prefix| !callsign_prefix.is_empty())
        .map(str::to_uppercase);

    let contacts = app_state
        .log_cache
        .contacts_display_page(log_id, offset, limit, callsign_prefix)
        .await
        .map_err(ApiError::internal)?;

    let totals = app_state
        .incremental_scoring
        .totals(log_id)
        .unwrap_or_default();
    send_score_update(&app_state, log_id, &totals);
    Ok(Json(contacts))
}

pub(crate) async fn commit_contact(
    State(app_state): State<AppState>,
    Path(log_id): Path<i64>,
    ApiJson(payload): ApiJson<serde_json::Value>,
) -> ApiResult<serde_json::Value> {
    debug!(log_id, payload = %debug_payload_log(&payload), "commit contact POST body");
    let input_contacts = match contacts_from_payload(payload) {
        Ok(contacts) => contacts,
        Err(error) => return Err(ApiError::bad_request(error)),
    };

    // Strip client-supplied warnings: diagnostics are recomputed server-side
    // on every commit. Client force flags are still honored.
    let mut contacts = input_contacts;
    for contact in &mut contacts {
        crate::db::remove_contact_meta(contact, "warnings");
    }

    // Contacts already carrying persisted warnings take the diagnostic path
    // even without force, so later corrections stay committable.
    let mut diagnostic_ids = HashSet::new();
    for contact in &contacts {
        if validation::force_commit_requested(contact) {
            continue;
        }
        if let Some(id) = db::contact_id(contact) {
            match app_state.db.contact_has_warnings(id).await {
                Ok(true) => {
                    diagnostic_ids.insert(id);
                }
                Ok(false) => {}
                Err(error) => {
                    return Err(ApiError::internal(error.to_string()));
                }
            }
        }
    }

    if let Err(error) = validation::validate_contacts(
        &app_state.db,
        &app_state.contest_rules,
        app_state.bands.snapshot().as_ref(),
        log_id,
        &contacts,
        &diagnostic_ids,
    )
    .await
    {
        return Err(ApiError::from(error).with_detail("status", "failed"));
    }

    // Diagnose force-path and warned contacts on the same enriched values
    // scoring sees, and attach server-generated warnings for persistence.
    let needs_diagnosis = contacts.iter().any(|contact| {
        validation::force_commit_requested(contact)
            || db::contact_id(contact).is_some_and(|id| diagnostic_ids.contains(&id))
    });
    if needs_diagnosis {
        let log = require_log(&app_state, log_id).await?;
        let rules = app_state
            .contest_rules
            .get(&log.contest_id)
            .ok_or_else(|| ApiError::bad_request(format!("unknown contest: {}", log.contest_id)))?;
        let bands = app_state.bands.snapshot();
        let mut enriched = contacts.clone();
        app_state.log_cache.enrich_contacts(&mut enriched);
        for (contact, enriched_contact) in contacts.iter_mut().zip(enriched.iter()) {
            let diagnostic = validation::force_commit_requested(contact)
                || db::contact_id(contact).is_some_and(|id| diagnostic_ids.contains(&id));
            if !diagnostic {
                continue;
            }
            let findings =
                validation::diagnose_contact(rules, bands.as_ref(), log_id, enriched_contact);
            let warnings = serde_json::Value::Array(
                findings
                    .into_iter()
                    .map(|message| serde_json::json!({ "message": message }))
                    .collect(),
            );
            db::set_contact_meta(contact, "warnings", warnings);
        }
    }

    let session_ids = contacts.iter().map(contact_session_id).collect::<Vec<_>>();

    match app_state.log_cache.upsert_contacts(log_id, contacts).await {
        Ok(mut result) => {
            for (contact, session_id) in result.contacts.iter_mut().zip(session_ids) {
                if let Some(session_id) = session_id {
                    db::set_contact_meta(
                        contact,
                        "sessionId",
                        serde_json::Value::String(session_id),
                    );
                }
                let _ = app_state.log_events.send(ServerMessage::LogEntry {
                    contact: contact.clone(),
                });
            }

            for contact in result.changed_contacts {
                let _ = app_state
                    .log_events
                    .send(ServerMessage::LogEntry { contact });
            }

            let totals = app_state
                .incremental_scoring
                .totals(log_id)
                .unwrap_or_default();
            send_score_update(&app_state, log_id, &totals);

            let contact = result.contacts.first().cloned();
            Ok(Json(serde_json::json!({
                "contact": contact,
                "contacts": result.contacts
            })))
        }
        Err(error) => {
            error!(log_id, %error, "failed to commit contacts");
            Err(ApiError::internal(error))
        }
    }
}

pub(crate) async fn delete_contact(
    State(app_state): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<bool> {
    match app_state.log_cache.delete_contact(id).await {
        Ok(Some(result)) => {
            let _ = app_state.log_events.send(ServerMessage::ContactDeleted {
                id,
                log_id: result.log_id,
            });
            for contact in result.changed_contacts {
                let _ = app_state
                    .log_events
                    .send(ServerMessage::LogEntry { contact });
            }

            let totals = app_state
                .incremental_scoring
                .totals(result.log_id)
                .unwrap_or_default();
            send_score_update(&app_state, result.log_id, &totals);
            Ok(Json(true))
        }
        Ok(None) => Err(ApiError::not_found("not found")),
        Err(error) => Err(ApiError::internal(error)),
    }
}

fn contact_session_id(contact: &db::Contact) -> Option<String> {
    db::contact_meta_value(contact, "sessionId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn contacts_from_payload(payload: serde_json::Value) -> Result<Vec<db::Contact>, String> {
    match payload {
        serde_json::Value::Array(values) => values
            .into_iter()
            .map(|value| match value {
                serde_json::Value::Object(contact) => Ok(normalize_contact_adif_fields(contact)),
                _ => Err("contact list must contain objects".to_string()),
            })
            .collect(),
        serde_json::Value::Object(contact) => Ok(vec![normalize_contact_adif_fields(contact)]),
        _ => Err("contacts payload must be an object or list of objects".to_string()),
    }
}

fn normalize_contact_adif_fields(mut contact: db::Contact) -> db::Contact {
    if let Some(serde_json::Value::Object(adif)) = contact.remove("adif") {
        contact.insert(
            "adif".to_string(),
            serde_json::Value::Object(db::normalize_contact_adif(adif)),
        );
    }
    contact
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{contact_adif_value, contact_meta_value, set_contact_adif, set_contact_meta};
    use crate::tests::{cache_test_contact, cache_test_state, wpx_test_log};
    use axum::http::StatusCode;
    use serde_json::json;

    #[test]
    fn contacts_from_payload_normalizes_adif_field_names() {
        let contacts = contacts_from_payload(json!({
            "meta": {},
            "adif": { "call": "K1ABC", "BaNd": "20m" }
        }))
        .expect("contact payload should parse");

        assert_eq!(contacts.len(), 1);
        assert_eq!(
            contact_adif_value(&contacts[0], "CALL"),
            Some(&json!("K1ABC"))
        );
        assert_eq!(
            contact_adif_value(&contacts[0], "BAND"),
            Some(&json!("20m"))
        );
    }

    #[tokio::test]
    async fn force_commit_with_missing_exchange_succeeds_with_warnings() {
        let state = cache_test_state();
        let log = wpx_test_log(&state).await;

        let mut contact = cache_test_contact("K1ABC");
        set_contact_meta(&mut contact, "force", json!(true));
        // Forged client warnings must be replaced by server diagnostics.
        set_contact_meta(&mut contact, "warnings", json!([{"message": "forged"}]));

        let body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(contact)),
        )
        .await
        .unwrap()
        .0;
        let warnings = body["contact"]["meta"]["warnings"]
            .as_array()
            .expect("response carries warnings");
        assert!(!warnings.is_empty());
        assert!(
            warnings
                .iter()
                .all(|warning| warning["message"] != json!("forged"))
        );

        let id = body["contact"]["meta"]["id"]
            .as_i64()
            .expect("response carries id");
        let reloaded = state
            .db
            .contact(id)
            .await
            .unwrap()
            .expect("contact reloads");
        assert_eq!(
            contact_meta_value(&reloaded, "warnings").cloned(),
            body["contact"]["meta"].get("warnings").cloned()
        );
    }

    #[tokio::test]
    async fn warned_contact_edits_recompute_and_clear_incrementally() {
        let state = cache_test_state();
        let log = wpx_test_log(&state).await;

        // Sent serials are immutable once logged, so the initial commit sets
        // STX and leaves the mutable received serial missing.
        let mut contact = cache_test_contact("K1ABC");
        set_contact_adif(&mut contact, "STX", json!(1));
        set_contact_meta(&mut contact, "force", json!(true));
        let body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(contact)),
        )
        .await
        .unwrap()
        .0;
        assert!(
            body["contact"]["meta"]["warnings"]
                .as_array()
                .is_some_and(|warnings| !warnings.is_empty())
        );
        let id = body["contact"]["meta"]["id"].as_i64().unwrap();

        // Ordinary re-commit while problems remain: still committable via the
        // persisted-warnings path, still warned.
        let partial = state.db.contact(id).await.unwrap().unwrap();
        let partial_body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(partial)),
        )
        .await
        .unwrap()
        .0;
        assert!(
            partial_body["contact"]["meta"]["warnings"]
                .as_array()
                .is_some_and(|warnings| !warnings.is_empty())
        );

        // Completing the exchange clears warnings without force.
        let mut fixed = state.db.contact(id).await.unwrap().unwrap();
        set_contact_adif(&mut fixed, "SRX", json!(1));
        let fixed_body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(fixed)),
        )
        .await
        .unwrap()
        .0;
        assert!(fixed_body["contact"]["meta"].get("warnings").is_none());
    }

    #[tokio::test]
    async fn ordinary_commit_with_missing_exchange_still_fails() {
        let state = cache_test_state();
        let log = wpx_test_log(&state).await;

        let body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(cache_test_contact("K1ABC"))),
        )
        .await
        .unwrap_err();
        assert_eq!(body.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn force_commit_with_malformed_payload_still_fails() {
        let state = cache_test_state();
        let log = wpx_test_log(&state).await;

        let mut contact = cache_test_contact("K1ABC");
        set_contact_meta(&mut contact, "force", json!(true));
        contact.insert("bogus".to_string(), json!(1));

        let body = commit_contact(
            State(state.clone()),
            Path(log.id),
            ApiJson(serde_json::Value::Object(contact)),
        )
        .await
        .unwrap_err();
        assert_eq!(body.status, StatusCode::BAD_REQUEST);
    }
}
