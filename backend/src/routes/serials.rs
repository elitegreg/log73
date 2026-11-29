use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, Query, State},
};

use super::require_log;
use crate::api_error::{ApiError, ApiJson, ApiResult};
use crate::app_state::AppState;
use crate::contest_rules::{
    ContestRules, ExchangeDirection, ExchangeField, FieldInputKind, SerialScope,
};
use crate::db;

#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct SerialStateQuery {
    pub(crate) field_adif: String,
}

#[derive(Debug, serde::Deserialize)]
pub(crate) struct SerialAllocationPayload {
    pub(crate) field_adif: String,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct SerialState {
    pub(crate) field_adif: String,
    pub(crate) scope: SerialScope,
    pub(crate) reservation_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) next: Option<i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) next_by_band: BTreeMap<String, i64>,
}

fn sent_serial_field<'a>(rules: &'a ContestRules, field_adif: &str) -> Option<&'a ExchangeField> {
    rules.exchange.iter().find(|field| {
        field.direction == ExchangeDirection::Sent
            && field.adif.eq_ignore_ascii_case(field_adif)
            && field.input.kind == FieldInputKind::Serial
    })
}

fn normalized_param_value(value: Option<&serde_json::Value>) -> Option<String> {
    let value = match value? {
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::Bool(value) => value.to_string(),
        _ => return None,
    };
    let normalized = value.trim().to_uppercase();
    (!normalized.is_empty()).then_some(normalized)
}

fn category_transmitter(rules: &ContestRules, log: &db::Log) -> Option<String> {
    let cabrillo = rules.cabrillo.as_ref()?;
    if let Some(field) = cabrillo
        .fixed_headers
        .iter()
        .find(|field| field.name.eq_ignore_ascii_case("CATEGORY-TRANSMITTER"))
    {
        return normalized_param_value(Some(&serde_json::Value::String(field.value.clone())));
    }

    let field = rules.setup_fields.iter().find(|field| {
        field
            .cabrillo_header
            .as_deref()
            .is_some_and(|header| header.eq_ignore_ascii_case("CATEGORY-TRANSMITTER"))
    })?;
    let configured = log
        .contest_params
        .as_object()
        .and_then(|params| params.get(&field.key));
    normalized_param_value(configured)
        .or_else(|| normalized_param_value(field.default.as_ref()))
        .or_else(|| {
            (field.validation.values.len() == 1)
                .then(|| field.validation.values[0].trim().to_uppercase())
        })
}

fn serial_reservation_required(rules: &ContestRules, log: &db::Log, field: &ExchangeField) -> bool {
    effective_serial_scope(rules, log, field) == SerialScope::Global
        && category_transmitter(rules, log).is_some_and(|value| value != "ONE")
}

fn effective_serial_scope(
    rules: &ContestRules,
    log: &db::Log,
    field: &ExchangeField,
) -> SerialScope {
    match field.serial_scope {
        SerialScope::CategoryTransmitter => match category_transmitter(rules, log).as_deref() {
            Some("TWO" | "UNLIMITED") => SerialScope::Band,
            _ => SerialScope::Global,
        },
        scope => scope,
    }
}

#[cfg(test)]
fn contact_serial_value(contact: &db::Contact, field_adif: &str) -> Option<i64> {
    match db::contact_adif_value(contact, field_adif)? {
        serde_json::Value::Number(value) => value.as_i64(),
        serde_json::Value::String(value) => value.trim().parse().ok(),
        _ => None,
    }
    .filter(|value| *value > 0)
}

fn next_serial_after(maximum: Option<i64>) -> Result<i64, String> {
    maximum
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| "serial value overflow".to_string())
}

#[cfg(test)]
fn serial_state_from_contacts(
    rules: &ContestRules,
    log: &db::Log,
    field: &ExchangeField,
    contacts: &[db::Contact],
) -> Result<SerialState, String> {
    let scope = effective_serial_scope(rules, log, field);
    let reservation_required = serial_reservation_required(rules, log, field);
    if scope == SerialScope::Band {
        let mut next_by_band = BTreeMap::new();
        for band in &rules.bands {
            let maximum = contacts
                .iter()
                .filter(|contact| {
                    db::contact_adif_value(contact, "BAND")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|value| value.eq_ignore_ascii_case(band))
                })
                .filter_map(|contact| contact_serial_value(contact, &field.adif))
                .max();
            next_by_band.insert(band.clone(), next_serial_after(maximum)?);
        }
        return Ok(SerialState {
            field_adif: field.adif.clone(),
            scope,
            reservation_required,
            next: None,
            next_by_band,
        });
    }

    let maximum = contacts
        .iter()
        .filter_map(|contact| contact_serial_value(contact, &field.adif))
        .max();
    Ok(SerialState {
        field_adif: field.adif.clone(),
        scope,
        reservation_required,
        next: Some(next_serial_after(maximum)?),
        next_by_band: BTreeMap::new(),
    })
}

pub(crate) async fn serial_state(
    State(app_state): State<AppState>,
    Path(log_id): Path<i64>,
    Query(query): Query<SerialStateQuery>,
) -> ApiResult<SerialState> {
    let snapshot = app_state
        .db
        .log_snapshot(log_id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("log {log_id} not found")))?;
    let log = &snapshot.log;
    let rules = app_state
        .contest_rules
        .get(&log.contest_id)
        .ok_or_else(|| ApiError::bad_request(format!("unknown contest: {}", log.contest_id)))?;
    let field = sent_serial_field(rules, query.field_adif.trim()).ok_or_else(|| {
        ApiError::bad_request(format!(
            "{} is not a sent serial field for contest {}",
            query.field_adif, rules.id
        ))
    })?;
    serial_state_from_snapshot(rules, log, field, &snapshot)
        .map(Json)
        .map_err(ApiError::internal)
}

fn serial_state_from_snapshot(
    rules: &ContestRules,
    log: &db::Log,
    field: &ExchangeField,
    snapshot: &db::LogSnapshot,
) -> Result<SerialState, String> {
    let scope = effective_serial_scope(rules, log, field);
    let reservation_required = serial_reservation_required(rules, log, field);
    let (next, next_by_band) = if scope == SerialScope::Band {
        let mut by_band = BTreeMap::new();
        for band in &rules.bands {
            by_band.insert(
                band.clone(),
                next_serial_after(
                    snapshot
                        .contacts
                        .serial_max(&field.adif, Some(band))
                        .filter(|value| *value > 0),
                )?,
            );
        }
        (None, by_band)
    } else {
        (
            Some(next_serial_after(
                snapshot
                    .contacts
                    .serial_max(&field.adif, None)
                    .filter(|value| *value > 0),
            )?),
            BTreeMap::new(),
        )
    };
    Ok(SerialState {
        field_adif: field.adif.clone(),
        scope,
        reservation_required,
        next,
        next_by_band,
    })
}

pub(crate) async fn allocate_serial(
    State(app_state): State<AppState>,
    Path(log_id): Path<i64>,
    ApiJson(payload): ApiJson<SerialAllocationPayload>,
) -> ApiResult<db::SerialAllocation> {
    let field_adif = payload.field_adif.trim();
    if field_adif.is_empty() {
        return Err(ApiError::bad_request("serial field ADIF name is required"));
    }
    let log = require_log(&app_state, log_id).await?;
    let rules = app_state
        .contest_rules
        .get(&log.contest_id)
        .ok_or_else(|| ApiError::bad_request(format!("unknown contest: {}", log.contest_id)))?;
    let serial_field = sent_serial_field(rules, field_adif).ok_or_else(|| {
        ApiError::bad_request(format!(
            "{} is not a sent serial field for contest {}",
            field_adif, rules.id
        ))
    })?;
    if !serial_reservation_required(rules, &log, serial_field) {
        return Err(ApiError::bad_request(format!(
            "{} does not require serial reservation for contest {}",
            field_adif, rules.id
        )));
    }
    app_state
        .db
        .allocate_serial(log_id, serial_field.adif.clone())
        .await
        .map(Json)
        .map_err(|error| ApiError::internal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{bundled_rules, cache_test_state};
    use serde_json::json;

    fn serial_contact(serial: i64, band: &str) -> db::Contact {
        db::build_contact(
            serde_json::Map::new(),
            serde_json::Map::from_iter([
                ("STX".to_string(), json!(serial)),
                ("BAND".to_string(), json!(band)),
            ]),
        )
    }

    #[tokio::test]
    async fn indexed_serial_state_matches_reference_for_global_band_and_nonpositive_values() {
        let state = cache_test_state();
        for category in ["ONE", "TWO", "UNLIMITED"] {
            let log = state
                .db
                .create_log(db::NewLog {
                    name: category.into(),
                    contest_id: "CQ-WPX-CW".into(),
                    station_callsign: "N0CALL".into(),
                    contest_params: json!({ "CATEGORY-TRANSMITTER": category }),
                })
                .await
                .unwrap();
            let mut contacts = Vec::new();
            for (serial, band) in [(0, "20m"), (-2, "80m"), (9, "40M"), (12, "20m")] {
                let mut contact = crate::tests::cache_test_contact("W1AW");
                db::set_contact_adif(&mut contact, "STX", json!(serial));
                db::set_contact_adif(&mut contact, "BAND", json!(band));
                contacts.push(contact);
            }
            state.db.upsert_contacts(log.id, contacts).await.unwrap();
            let snapshot = state.db.log_snapshot(log.id).await.unwrap().unwrap();
            let rules = state.contest_rules.get(&log.contest_id).unwrap();
            let field = sent_serial_field(rules, "STX").unwrap();
            let indexed =
                serial_state_from_snapshot(rules, &snapshot.log, field, &snapshot).unwrap();
            let reference = serial_state_from_contacts(
                rules,
                &snapshot.log,
                field,
                &snapshot.contacts.to_vec(),
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(indexed).unwrap(),
                serde_json::to_value(reference).unwrap()
            );
        }
    }

    #[test]
    fn serial_state_uses_committed_global_maximum() {
        let store = bundled_rules();
        let rules = store.get("ARRL-SS-CW").expect("ARRL SS rules load");
        let field = sent_serial_field(rules, "STX").expect("sent serial field exists");
        let log = db::Log {
            id: 1,
            name: "Sweepstakes".to_string(),
            contest_id: rules.id.clone(),
            station_callsign: "N0CALL".to_string(),
            contest_params: json!({
                "Precedence": "A",
                "Check": "00",
                "Section": "SC",
                "CATEGORY-TRANSMITTER": "ONE"
            }),
        };

        let state = serial_state_from_contacts(
            rules,
            &log,
            field,
            &[serial_contact(122, "20m"), serial_contact(123, "40m")],
        )
        .expect("serial state resolves");

        assert_eq!(state.scope, SerialScope::Global);
        assert!(!state.reservation_required);
        assert_eq!(state.next, Some(124));
    }

    #[test]
    fn serial_state_tracks_independent_band_maximums() {
        let store = bundled_rules();
        let rules = store.get("ARRL-SS-CW").expect("ARRL SS rules load");
        let mut field = sent_serial_field(rules, "STX")
            .expect("sent serial field exists")
            .clone();
        field.serial_scope = SerialScope::Band;
        let log = db::Log {
            id: 1,
            name: "Per-band serials".to_string(),
            contest_id: rules.id.clone(),
            station_callsign: "N0CALL".to_string(),
            contest_params: json!({}),
        };

        let state = serial_state_from_contacts(
            rules,
            &log,
            &field,
            &[
                serial_contact(66, "20m"),
                serial_contact(7, "15m"),
                serial_contact(8, "15m"),
            ],
        )
        .expect("serial state resolves");

        assert_eq!(state.scope, SerialScope::Band);
        assert!(!state.reservation_required);
        assert_eq!(state.next, None);
        assert_eq!(state.next_by_band.get("20M"), Some(&67));
        assert_eq!(state.next_by_band.get("15M"), Some(&9));
        assert_eq!(state.next_by_band.get("40M"), Some(&1));
    }

    #[test]
    fn only_multi_transmitter_global_serials_require_reservation() {
        let store = bundled_rules();
        let serial_rules = store.get("ARRL-SS-CW").expect("ARRL SS rules load");
        let field = sent_serial_field(serial_rules, "STX").expect("sent serial field exists");
        let multi_rules = store.get("CQ-WW-CW").expect("CQWW rules load");
        let multi_log = db::Log {
            id: 1,
            name: "Multi-two".to_string(),
            contest_id: multi_rules.id.clone(),
            station_callsign: "N0CALL".to_string(),
            contest_params: json!({
                "CATEGORY-OPERATOR": "MULTI-OP",
                "CATEGORY-TRANSMITTER": "TWO"
            }),
        };

        assert!(serial_reservation_required(multi_rules, &multi_log, field));

        let mut per_band_field = field.clone();
        per_band_field.serial_scope = SerialScope::Band;
        assert!(!serial_reservation_required(
            multi_rules,
            &multi_log,
            &per_band_field
        ));

        let one_log = db::Log {
            contest_params: json!({
                "CATEGORY-OPERATOR": "SINGLE-OP",
                "CATEGORY-TRANSMITTER": "ONE"
            }),
            ..multi_log
        };
        assert!(!serial_reservation_required(multi_rules, &one_log, field));

        let iota_rules = store
            .get("RSGB-IOTA (Island)")
            .expect("IOTA Island rules load");
        let iota_field = sent_serial_field(iota_rules, "STX").expect("IOTA serial field exists");
        for transmitter in ["ONE", "TWO"] {
            let iota_log = db::Log {
                id: 2,
                name: "IOTA Island".to_string(),
                contest_id: iota_rules.id.clone(),
                station_callsign: "G3XTT".to_string(),
                contest_params: json!({
                    "CATEGORY-OPERATOR": "MULTI-OP",
                    "CATEGORY-TRANSMITTER": transmitter,
                }),
            };
            assert_eq!(
                serial_reservation_required(iota_rules, &iota_log, iota_field),
                transmitter == "TWO"
            );
        }
    }

    #[test]
    fn cqwpx_serial_scope_follows_transmitter_category() {
        let store = bundled_rules();
        let rules = store.get("CQ-WPX-CW").expect("CQ WPX rules load");
        let field = sent_serial_field(rules, "STX").expect("sent serial field exists");
        assert_eq!(field.serial_scope, SerialScope::CategoryTransmitter);
        let contacts = [serial_contact(12, "20m"), serial_contact(7, "40m")];
        let log_for = |transmitter: &str, station: &str| db::Log {
            id: 1,
            name: "CQ WPX".to_string(),
            contest_id: rules.id.clone(),
            station_callsign: "N0CALL".to_string(),
            contest_params: json!({
                "CATEGORY-OPERATOR": "MULTI-OP",
                "CATEGORY-TRANSMITTER": transmitter,
                "CATEGORY-STATION": station
            }),
        };

        let multi_one =
            serial_state_from_contacts(rules, &log_for("ONE", "FIXED"), field, &contacts)
                .expect("multi-one serial state resolves");
        assert_eq!(multi_one.scope, SerialScope::Global);
        assert_eq!(multi_one.next, Some(13));
        assert!(!multi_one.reservation_required);

        let multi_two =
            serial_state_from_contacts(rules, &log_for("TWO", "FIXED"), field, &contacts)
                .expect("multi-two serial state resolves");
        assert_eq!(multi_two.scope, SerialScope::Band);
        assert_eq!(multi_two.next_by_band.get("20M"), Some(&13));
        assert_eq!(multi_two.next_by_band.get("40M"), Some(&8));
        assert!(!multi_two.reservation_required);

        let distributed = serial_state_from_contacts(
            rules,
            &log_for("UNLIMITED", "DISTRIBUTED"),
            field,
            &contacts,
        )
        .expect("distributed serial state resolves");
        assert_eq!(distributed.scope, SerialScope::Band);
        assert_eq!(distributed.next_by_band.get("20M"), Some(&13));
        assert_eq!(distributed.next_by_band.get("40M"), Some(&8));
        assert!(!distributed.reservation_required);
    }
}
