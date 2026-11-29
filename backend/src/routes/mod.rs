pub(crate) mod bandmap;
pub(crate) mod config;
pub(crate) mod contacts;
pub(crate) mod dxcluster;
pub(crate) mod logs;
pub(crate) mod serials;

use axum::{
    Extension, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    middleware,
    response::Response,
    routing::{delete, get, post, put},
};

use super::{
    client_radio_heartbeat, client_radio_offline, create_radio, cw_labels, default_cw_messages,
    default_digital_messages, default_voice_messages, delete_radio, input_audio_devices,
    message_labels, output_audio_devices, radio, radio_kinds, radios, register_client_radio,
    serial_ports, update_radio, validate_cw_messages, validate_digital_messages,
    validate_voice_messages, ws_handler,
};
use crate::api_error::{ApiError, api_error_response};
use crate::app_state::{AppState, AuthMiddlewareState};
use crate::auth;
use crate::db;
use crate::diagnostics;
use crate::radio::ServerMessage;
use crate::scoring::ScoreTotals;

pub(crate) async fn require_log(app_state: &AppState, id: i64) -> Result<db::Log, ApiError> {
    app_state
        .db
        .log(id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("log {id} not found")))
}

pub(crate) fn send_score_update(app_state: &AppState, log_id: i64, totals: &ScoreTotals) {
    let _ = app_state
        .log_events
        .send(score_update_message(log_id, totals));
}

pub(crate) fn score_update_message(log_id: i64, totals: &ScoreTotals) -> ServerMessage {
    ServerMessage::ScoreUpdate {
        log_id,
        qso_count: totals.qso_count,
        multipliers: totals.multipliers,
        bonus_points: totals.bonus_points,
        total_score: totals.score,
    }
}

pub(crate) fn app_router(app_state: AppState, radio_io: radio_io::RadioWebSocketState) -> Router {
    let api = Router::new()
        .route("/contest-rules", get(config::list_contest_rules))
        .route("/contest-settings", get(config::contest_settings))
        .route("/bands", get(config::bands_catalog))
        .route("/modes", get(config::modes_catalog))
        .route("/config", get(config::config).put(config::update_config))
        .route("/client-errors", post(config::report_client_error))
        .route("/supercheckpartial", get(config::supercheckpartial_matches))
        .route("/dxcc", get(config::dxcc_data))
        .route(
            "/bandmap/spots",
            get(bandmap::bandmap_spots).post(bandmap::save_bandmap_spot),
        )
        .route("/bandmap/spots/{id}", delete(bandmap::delete_bandmap_spot))
        .route(
            "/dxcluster/spots",
            get(dxcluster::dxcluster_spots)
                .post(dxcluster::save_dxcluster_spot)
                .delete(dxcluster::clear_dxcluster_spots),
        )
        .route("/logs", get(logs::logs).post(logs::create_log))
        .route(
            "/logs/{id}",
            get(logs::log)
                .put(logs::update_log)
                .delete(logs::delete_log),
        )
        .route("/logs/{id}/qso-count", get(logs::log_qso_count))
        .route("/logs/{id}/stats", get(logs::log_stats))
        .route("/logs/{id}/adif", post(logs::export_adif))
        .route(
            "/logs/{id}/adif/import",
            post(logs::import_adif).layer(DefaultBodyLimit::max(64 * 1024 * 1024)),
        )
        .route("/logs/{id}/cabrillo", post(logs::export_cabrillo))
        .route(
            "/logs/{id}/serial-allocation",
            get(serials::serial_state).post(serials::allocate_serial),
        )
        .route(
            "/logs/{log_id}/contacts",
            get(contacts::contacts).post(contacts::commit_contact),
        )
        .route("/contacts/{id}", delete(contacts::delete_contact))
        .route("/audio-devices/input", get(input_audio_devices))
        .route("/audio-devices/output", get(output_audio_devices))
        .route("/radio-kinds", get(radio_kinds))
        .route("/serial-ports", get(serial_ports))
        .route("/radios", get(radios).post(create_radio))
        .route(
            "/radio-clients/{client_instance_id}",
            put(register_client_radio),
        )
        .route(
            "/radio-clients/{client_instance_id}/heartbeat",
            post(client_radio_heartbeat),
        )
        .route(
            "/radio-clients/{client_instance_id}/offline",
            post(client_radio_offline),
        )
        .route("/radios/cw-messages/default", get(default_cw_messages))
        .route("/radios/cw-messages/validate", post(validate_cw_messages))
        .route(
            "/radios/digital-messages/default",
            get(default_digital_messages),
        )
        .route(
            "/radios/digital-messages/validate",
            post(validate_digital_messages),
        )
        .route(
            "/radios/voice-messages/default",
            get(default_voice_messages),
        )
        .route(
            "/radios/voice-messages/validate",
            post(validate_voice_messages),
        )
        .route(
            "/radios/{id}",
            get(radio).put(update_radio).delete(delete_radio),
        )
        .route("/radios/{id}/cw-labels", get(cw_labels))
        .route("/radios/{id}/message-labels", get(message_labels))
        .layer(middleware::from_fn(api_error_response));

    Router::new()
        .nest("/api", api)
        .route("/ws", get(ws_handler))
        .route("/radiows", get(radio_io::radio_ws_handler))
        .fallback(crate::static_assets::static_handler)
        .layer(Extension(radio_io))
        .layer(middleware::from_fn_with_state(
            AuthMiddlewareState {
                db: app_state.db.clone(),
                auth: app_state.auth.clone(),
            },
            cached_basic_auth,
        ))
        .layer(middleware::from_fn(diagnostics::request_timing))
        .with_state(app_state)
}

pub(crate) async fn cached_basic_auth(
    State(app_state): State<AuthMiddlewareState>,
    request: Request<Body>,
    next: middleware::Next,
) -> Response {
    // Also recovers auth state when a config request was cancelled after its
    // SQLite commit. The callback is synchronous under the raw cache read lock.
    let refresh_timer =
        diagnostics::StageTimer::new(diagnostics::Stage::Authentication, "refresh_auth_config");
    app_state
        .db
        .with_auth_config(|config| app_state.auth.replace_config(config.clone()));
    drop(refresh_timer);
    auth::basic_auth(State(app_state.auth), request, next).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::set_contact_adif;
    use crate::tests::{cache_test_contact, cache_test_state};
    use crate::validation;
    use axum::extract::{Path, Query};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use serde_json::json;

    mod auth_router_tests {
        use super::*;
        use crate::tests::auth_test_state;
        use axum::body::Body;
        use axum::http::{Request, StatusCode, header};
        use tower::ServiceExt;

        fn auth_header(user: &str, pass: &str) -> String {
            use base64::Engine;
            let credentials = format!("{}:{}", user, pass);
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(credentials)
            )
        }

        #[tokio::test]
        async fn router_rejects_unauthenticated_requests_when_auth_enabled() {
            let state = auth_test_state();
            let radio_io = state.radio_io.clone();
            let app = app_router(state, radio_io);

            let endpoints = vec!["/api/modes", "/ws", "/radiows", "/", "/help/"];

            for endpoint in endpoints {
                let request = Request::builder()
                    .uri(endpoint)
                    .body(Body::empty())
                    .unwrap();

                let response = app.clone().oneshot(request).await.unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::UNAUTHORIZED,
                    "Failed on endpoint {}",
                    endpoint
                );
                assert_eq!(
                    response.headers().get(header::WWW_AUTHENTICATE).unwrap(),
                    "Basic realm=\"Log73\""
                );
            }
        }

        #[tokio::test]
        async fn router_accepts_authenticated_requests_when_auth_enabled() {
            let state = auth_test_state();
            let radio_io = state.radio_io.clone();
            let app = app_router(state, radio_io);

            let endpoints = vec!["/api/modes", "/ws", "/radiows", "/", "/help/"];

            for endpoint in endpoints {
                let request = Request::builder()
                    .uri(endpoint)
                    .header(header::AUTHORIZATION, auth_header("user", "pass"))
                    .body(Body::empty())
                    .unwrap();

                let response = app.clone().oneshot(request).await.unwrap();

                if endpoint == "/ws" || endpoint == "/radiows" {
                    assert_eq!(
                        response.status(),
                        StatusCode::BAD_REQUEST,
                        "Failed on endpoint {}",
                        endpoint
                    );
                } else {
                    assert_eq!(
                        response.status(),
                        StatusCode::OK,
                        "Failed on endpoint {}",
                        endpoint
                    );
                }
            }
        }

        #[tokio::test]
        async fn router_allows_all_requests_when_auth_disabled() {
            let state = cache_test_state();
            let radio_io = state.radio_io.clone();
            let app = app_router(state, radio_io);

            let endpoints = vec!["/api/modes", "/ws", "/radiows", "/", "/help/"];

            for endpoint in endpoints {
                let request = Request::builder()
                    .uri(endpoint)
                    .body(Body::empty())
                    .unwrap();

                let response = app.clone().oneshot(request).await.unwrap();

                if endpoint == "/ws" || endpoint == "/radiows" {
                    assert_eq!(
                        response.status(),
                        StatusCode::BAD_REQUEST,
                        "Failed on endpoint {}",
                        endpoint
                    );
                } else {
                    assert_eq!(
                        response.status(),
                        StatusCode::OK,
                        "Failed on endpoint {}",
                        endpoint
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn warm_handlers_exports_and_validation_execute_no_sql_or_commands() {
        let state = cache_test_state();
        let log = state
            .db
            .create_log(db::NewLog {
                name: "Cached handlers".into(),
                contest_id: "CQ-WW-CW".into(),
                station_callsign: "N0CALL".into(),
                contest_params: json!({ "CQ_ZONE": "4" }),
            })
            .await
            .unwrap();
        let saved = state
            .log_cache
            .upsert_contacts(log.id, vec![cache_test_contact("W1AW")])
            .await
            .unwrap()
            .contacts;
        let serial_log = state
            .db
            .create_log(db::NewLog {
                name: "Serial".into(),
                contest_id: "CQ-WPX-CW".into(),
                station_callsign: "N0CALL".into(),
                contest_params: json!({ "CATEGORY-TRANSMITTER": "TWO" }),
            })
            .await
            .unwrap();
        let mut serial = cache_test_contact("K1ABC");
        set_contact_adif(&mut serial, "STX", json!(17));
        state
            .db
            .upsert_contacts(serial_log.id, vec![serial])
            .await
            .unwrap();
        let before = state.db.test_counters();
        let _ = config::config(State(state.clone())).await.unwrap();
        let _ = logs::logs(State(state.clone())).await.unwrap();
        let _ = logs::log(State(state.clone()), Path(log.id)).await.unwrap();
        assert_eq!(
            logs::log_qso_count(State(state.clone()), Path(log.id))
                .await
                .unwrap()
                .0["qso_count"],
            json!(1)
        );
        assert_eq!(
            contacts::contacts(
                State(state.clone()),
                Path(log.id),
                Query(contacts::ContactsQuery::default())
            )
            .await
            .unwrap()
            .0
            .len(),
            1
        );
        assert!(
            logs::log_stats(State(state.clone()), Path(log.id))
                .await
                .is_ok()
        );
        let _ = super::super::radios(State(state.clone())).await.unwrap();
        validation::validate_contacts(
            &state.db,
            &state.contest_rules,
            state.bands.snapshot().as_ref(),
            log.id,
            &saved,
            &std::collections::HashSet::new(),
        )
        .await
        .unwrap();
        validation::validate_import_contacts(
            &state.db,
            &state.contest_rules,
            state.bands.snapshot().as_ref(),
            log.id,
            &saved,
        )
        .await
        .unwrap();
        let mut serial_update = state.db.contacts(serial_log.id).await.unwrap();
        set_contact_adif(&mut serial_update[0], "SRX", json!(8));
        validation::validate_contacts(
            &state.db,
            &state.contest_rules,
            state.bands.snapshot().as_ref(),
            serial_log.id,
            &serial_update,
            &std::collections::HashSet::new(),
        )
        .await
        .unwrap();
        set_contact_adif(&mut serial_update[0], "STX", json!(18));
        assert!(
            validation::validate_contacts(
                &state.db,
                &state.contest_rules,
                state.bands.snapshot().as_ref(),
                serial_log.id,
                &serial_update,
                &std::collections::HashSet::new()
            )
            .await
            .is_err()
        );
        let serial_state = serials::serial_state(
            State(state.clone()),
            Path(serial_log.id),
            Query(serials::SerialStateQuery {
                field_adif: "STX".into(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(serial_state.next_by_band["20M"], 18);
        let adif_response = logs::export_adif(State(state.clone()), Path(log.id))
            .await
            .into_response();
        assert_eq!(adif_response.status(), StatusCode::OK);
        let adif_body = axum::body::to_bytes(adif_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let adif_text = std::str::from_utf8(&adif_body).unwrap();
        assert!(adif_text.contains("W1AW"));
        assert!(!adif_text.contains("sessionId"));
        let cabrillo_response = logs::export_cabrillo(
            State(state.clone()),
            Path(log.id),
            crate::api_error::ApiJson(logs::CabrilloExportPayload {
                export_params: json!({ "LOCATION": "OH", "NAME": "Benchmark" }),
            }),
        )
        .await
        .into_response();
        assert_eq!(cabrillo_response.status(), StatusCode::OK);
        assert_eq!(state.db.test_counters(), before);
    }

    #[tokio::test]
    async fn bandmap_and_callsign_reads_refresh_unprocessed_raw_mutations_without_sql() {
        let state = cache_test_state();
        let log = state
            .db
            .create_log(db::NewLog {
                name: "Derived readers".into(),
                contest_id: "CQ-WW-CW".into(),
                station_callsign: "N0CALL".into(),
                contest_params: json!({ "CQ_ZONE": "4" }),
            })
            .await
            .unwrap();
        state.log_cache.ensure_loaded(log.id).await.unwrap();
        state
            .db
            .upsert_contacts(log.id, vec![cache_test_contact("W1AW")])
            .await
            .unwrap();
        let before = state.db.test_counters();
        let response =
            config::supercheckpartial_matches(State(state.clone()), HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(state.supercheckpartial.callsigns().contains(&"W1AW".into()));
        let _ = bandmap::bandmap_spots(
            State(state.clone()),
            Query(bandmap::BandMapSpotsQuery {
                log_id: Some(log.id),
            }),
        )
        .await;
        assert_eq!(
            state.incremental_scoring.totals(log.id).unwrap().qso_count,
            1
        );
        assert_eq!(state.db.test_counters(), before);
        state.db.delete_log(log.id).await.unwrap();
        let before = state.db.test_counters();
        let _ = bandmap::bandmap_spots(
            State(state.clone()),
            Query(bandmap::BandMapSpotsQuery::default()),
        )
        .await;
        assert!(state.stats.snapshot(log.id).is_none());
        assert!(state.incremental_scoring.totals(log.id).is_none());
        assert_eq!(state.db.test_counters(), before);
    }
}
