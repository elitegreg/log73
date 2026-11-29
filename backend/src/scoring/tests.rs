use super::rules::{contact_id_for, field_value, normalized_callsign, wae_multiplier};
use super::*;
use crate::contest_rules::{
    BonusPointRule, ContestRules, ContestRulesStore, GeographyQsoPoints, GridDistanceQsoPoints,
    MultiplierCountBonusRule, MultiplierRule, ParamMultiplierRule, QsoCountBonusRule, QsoPointRule,
    QsoPoints, ScoringRules, TimeBonusPointRule, test_multiplier_rule, test_scoring_condition,
    test_setup_field,
};
use crate::db::{Contact, contact_meta_value};
use crate::log_cache::LogCacheProcessor;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

fn test_rules(
    qso_points: QsoPoints,
    dupe_key: Vec<&str>,
    multipliers: Vec<MultiplierRule>,
    bonus_points: Vec<BonusPointRule>,
    score_factors: Vec<i64>,
    category_power_values: Vec<&str>,
) -> ContestRules {
    let factor_values = category_power_values
        .iter()
        .zip(score_factors)
        .map(|(value, factor)| ((*value).to_string(), factor))
        .collect::<BTreeMap<_, _>>();
    let mut category_power = test_setup_field(
        "category-power",
        "CATEGORY-POWER",
        "Category Power",
        "String:16",
    );
    category_power.validation.values = category_power_values
        .iter()
        .map(|value| (*value).to_string())
        .collect();
    ContestRules {
        id: "TEST".to_string(),
        name: "Test".to_string(),
        setup_fields: (!category_power_values.is_empty())
            .then_some(category_power)
            .into_iter()
            .collect(),
        scoring: ScoringRules {
            qso_points: Some(qso_points),
            minimum_multiplier_count: 0,
            dupe_key: dupe_key.into_iter().map(str::to_string).collect(),
            multipliers,
            bonus_points,
            param_multipliers: (!factor_values.is_empty())
                .then_some(ParamMultiplierRule {
                    id: "category-power".to_string(),
                    param: "CATEGORY-POWER".to_string(),
                    values: factor_values,
                })
                .into_iter()
                .collect(),
            multiplier_count_bonus_points: Vec::new(),
            qso_count_bonus_points: Vec::new(),
        },
        ..ContestRules::default()
    }
}

fn fixed_points(points: i64) -> QsoPoints {
    QsoPoints {
        new_multiplier_only_when: None,
        points: Some(points),
        rules: Vec::new(),
        time_bonus_points: Vec::new(),
        geography: None,
        grid_distance: None,
        category_band_param: None,
    }
}

fn mode_points() -> QsoPoints {
    QsoPoints {
        new_multiplier_only_when: None,
        points: None,
        rules: vec![
            QsoPointRule {
                id: "ssb".to_string(),
                when: Some(test_scoring_condition("MODE", &["SSB"])),
                when_all: Vec::new(),
                points: 1,
            },
            QsoPointRule {
                id: "default".to_string(),
                when: None,
                when_all: Vec::new(),
                points: 2,
            },
        ],
        time_bonus_points: Vec::new(),
        geography: None,
        grid_distance: None,
        category_band_param: None,
    }
}

fn state_multiplier() -> MultiplierRule {
    let mut multiplier = test_multiplier_rule("state", "State", "STATE");
    multiplier.key = vec!["STATE".to_string()];
    multiplier
}

fn geography_points() -> QsoPoints {
    QsoPoints {
        new_multiplier_only_when: None,
        points: None,
        rules: Vec::new(),
        time_bonus_points: Vec::new(),
        geography: Some(GeographyQsoPoints {
            country_field: "APP_LOG73_DXCC_PFX".to_string(),
            station_country_field: "APP_LOG73_MY_DXCC_PFX".to_string(),
            continent_field: "CONT".to_string(),
            station_continent_field: "MY_CONT".to_string(),
            same_country: 0.into(),
            different_country_north_america: 2.into(),
            different_country_same_continent: 1.into(),
            different_continent: 3.into(),
            unresolved: 0.into(),
        }),
        grid_distance: None,
        category_band_param: None,
    }
}

fn bonus_station(points: i64) -> BonusPointRule {
    BonusPointRule {
        id: "bonus-station".to_string(),
        name: "Bonus Station".to_string(),
        field: "CALL".to_string(),
        key: vec!["CALL".to_string(), "BAND".to_string()],
        values: BTreeMap::from([("W4CAE".to_string(), points)]),
    }
}

fn contact(fields: Vec<(&str, Value)>) -> Contact {
    let mut meta = Map::new();
    let mut adif = Map::new();
    for (key, value) in fields {
        match key {
            "id" | "logId" | "status" | "sessionId" | "clientId" | "force" | "error" | "pts"
            | "mult" | "bonus" | "dupe" => {
                meta.insert(key.to_string(), value);
            }
            _ => {
                adif.insert(key.to_string(), value);
            }
        }
    }
    crate::db::build_contact(meta, adif)
}

#[test]
fn derived_contest_fields_normalize_grid_dok_and_sac_area_values() {
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let contact = contact(vec![
        ("GRIDSQUARE", json!("fn31")),
        ("SRX_STRING", json!("C25")),
        ("DXCC", json!(284)),
        ("PFX", json!("SI3")),
    ]);

    assert_eq!(
        field_value(&contact, &rules, "GRID_FIELD").as_deref(),
        Some("FN")
    );
    assert_eq!(
        field_value(&contact, &rules, "DOK_AREA").as_deref(),
        Some("C")
    );
    assert_eq!(
        field_value(&contact, &rules, "SAC_AREA").as_deref(),
        Some("SM3")
    );
}

#[test]
fn derived_jarl_fields_separate_mainland_call_areas_and_entities() {
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let ja = contact(vec![("CALL", json!("JA1ABC")), ("DXCC", json!(339))]);
    let jd1 = contact(vec![("CALL", json!("JD1ABC")), ("DXCC", json!(339))]);
    let us = contact(vec![("CALL", json!("W7ABC")), ("DXCC", json!(291))]);

    assert_eq!(
        field_value(&ja, &rules, "JARL_CALL_AREA").as_deref(),
        Some("JA1")
    );
    assert_eq!(field_value(&ja, &rules, "JARL_ENTITY"), None);
    assert_eq!(field_value(&jd1, &rules, "JARL_CALL_AREA"), None);
    assert_eq!(
        field_value(&jd1, &rules, "JARL_ENTITY").as_deref(),
        Some("339")
    );
    assert_eq!(
        field_value(&us, &rules, "JARL_CALL_AREA").as_deref(),
        Some("W7")
    );
    assert_eq!(field_value(&us, &rules, "JARL_ENTITY"), None);
}

#[test]
fn qso_time_bonuses_handle_overnight_utc_windows() {
    let mut points = fixed_points(1);
    points.time_bonus_points = vec![TimeBonusPointRule {
        id: "overnight".to_string(),
        start_utc: "23:00".to_string(),
        end_utc: "05:00".to_string(),
        points: 2,
    }];
    let rules = test_rules(
        points,
        vec!["CALL"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = [
        ("W1AAA", 22 * 60 * 60 + 59 * 60),
        ("W1BBB", 23 * 60 * 60),
        ("W1CCC", 4 * 60 * 60 + 59 * 60),
        ("W1DDD", 5 * 60 * 60),
    ]
    .into_iter()
    .map(|(call, timestamp)| {
        contact(vec![
            ("CALL", json!(call)),
            ("QSO_DATE_TIME_ON", json!(timestamp)),
        ])
    })
    .collect::<Vec<_>>();

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 8);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(3)));
    assert_eq!(contact_meta_value(&contacts[2], "pts"), Some(&json!(3)));
    assert_eq!(contact_meta_value(&contacts[3], "pts"), Some(&json!(1)));
}

#[test]
fn bundled_new_contests_score_their_special_multiplier_rules() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let mut nine_a = vec![contact(vec![
        ("CALL", json!("9A1AAA")),
        ("BAND", json!("160M")),
        ("MODE", json!("CW")),
        ("DXCC", json!(497)),
        ("CONT", json!("EU")),
        ("SRX_STRING", json!("15")),
        ("QSO_DATE_TIME_ON", json!(23 * 60 * 60)),
    ])];
    let nine_a_totals = score_contacts(
        store.get("9A-DX").expect("9A rules should load"),
        Value::Null,
        &mut nine_a,
    );
    assert_eq!(nine_a_totals.qso_points, 3);
    assert_eq!(nine_a_totals.multipliers, 2);
    assert_eq!(nine_a_totals.score, 6);

    let mut ukraine = vec![contact(vec![
        ("CALL", json!("UT1AAA")),
        ("BAND", json!("20M")),
        ("MODE", json!("SSB")),
        ("DXCC", json!(288)),
        ("SRX_STRING", json!("CH")),
    ])];
    let ukraine_totals = score_contacts(
        store
            .get("UKRAINDX (DX)")
            .expect("Ukrainian DX rules should load"),
        Value::Null,
        &mut ukraine,
    );
    assert_eq!(ukraine_totals.qso_points, 10);
    assert_eq!(ukraine_totals.multipliers, 3);
    assert_eq!(ukraine_totals.score, 30);

    let mut wag = vec![
        contact(vec![
            ("CALL", json!("DL1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(230)),
            ("SRX_STRING", json!("C25")),
        ]),
        contact(vec![
            ("CALL", json!("DL2BBB")),
            ("BAND", json!("20M")),
            ("MODE", json!("SSB")),
            ("DXCC", json!(230)),
            ("SRX_STRING", json!("C29")),
        ]),
    ];
    let wag_totals = score_contacts(
        store.get("WAG (DX)").expect("WAG rules should load"),
        Value::Null,
        &mut wag,
    );
    assert_eq!(wag_totals.qso_points, 6);
    assert_eq!(wag_totals.multipliers, 2);
    assert_eq!(wag_totals.score, 12);

    let mut sac = vec![
        contact(vec![
            ("CALL", json!("SM3AAA")),
            ("PFX", json!("SI3")),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(284)),
        ]),
        contact(vec![
            ("CALL", json!("SK3BBB")),
            ("PFX", json!("SK3")),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(284)),
        ]),
        contact(vec![
            ("CALL", json!("OH1CCC")),
            ("PFX", json!("OH1")),
            ("BAND", json!("40M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(224)),
        ]),
    ];
    let sac_totals = score_contacts(
        store.get("SAC-CW (DX)").expect("SAC rules should load"),
        Value::Null,
        &mut sac,
    );
    assert_eq!(sac_totals.qso_points, 5);
    assert_eq!(sac_totals.multipliers, 2);
    assert_eq!(sac_totals.score, 10);

    let mut digi = vec![
        contact(vec![
            ("CALL", json!("W1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("FT4")),
            ("MY_GRIDSQUARE", json!("FN31")),
            ("GRIDSQUARE", json!("FN31")),
        ]),
        contact(vec![
            ("CALL", json!("W1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("FT8")),
            ("MY_GRIDSQUARE", json!("FN31")),
            ("GRIDSQUARE", json!("FN31")),
        ]),
    ];
    let digi_totals = score_contacts(
        store.get("WW-DIGI").expect("WW Digi rules should load"),
        Value::Null,
        &mut digi,
    );
    assert_eq!(digi_totals.qso_points, 1);
    assert_eq!(digi_totals.multipliers, 1);
    assert_eq!(digi_totals.score, 1);
    assert_eq!(contact_meta_value(&digi[1], "dupe"), Some(&json!(true)));

    let mut iota_world = vec![
        contact(vec![
            ("CALL", json!("W1IOTA")),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("SRX_STRING", json!("0")),
        ]),
        contact(vec![
            ("CALL", json!("EA5IOTA")),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("SRX_STRING", json!("EU-005")),
        ]),
    ];
    let iota_world_totals = score_contacts(
        store
            .get("RSGB-IOTA (World)")
            .expect("IOTA World rules should load"),
        Value::Null,
        &mut iota_world,
    );
    assert_eq!(iota_world_totals.qso_points, 17);
    assert_eq!(iota_world_totals.multipliers, 1);
    assert_eq!(iota_world_totals.score, 17);

    let mut iota_island = vec![
        contact(vec![
            ("CALL", json!("W1IOTA")),
            ("BAND", json!("20M")),
            ("MODE", json!("SSB")),
            ("MY_IOTA_REF", json!("EU-005")),
            ("SRX_STRING", json!("0")),
        ]),
        contact(vec![
            ("CALL", json!("M6IOTA")),
            ("BAND", json!("20M")),
            ("MODE", json!("SSB")),
            ("MY_IOTA_REF", json!("EU-005")),
            ("SRX_STRING", json!("EU-005")),
        ]),
        contact(vec![
            ("CALL", json!("EA5IOTA")),
            ("BAND", json!("20M")),
            ("MODE", json!("SSB")),
            ("MY_IOTA_REF", json!("EU-005")),
            ("SRX_STRING", json!("EU-123")),
        ]),
    ];
    let iota_island_totals = score_contacts(
        store
            .get("RSGB-IOTA (Island)")
            .expect("IOTA Island rules should load"),
        Value::Null,
        &mut iota_island,
    );
    assert_eq!(iota_island_totals.qso_points, 25);
    assert_eq!(iota_island_totals.multipliers, 2);
    assert_eq!(iota_island_totals.score, 50);

    let mut jarl = vec![
        contact(vec![
            ("CALL", json!("JA1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(339)),
            ("CONT", json!("AS")),
            ("MY_CONT", json!("EU")),
        ]),
        contact(vec![
            ("CALL", json!("JD1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(339)),
            ("CONT", json!("AS")),
            ("MY_CONT", json!("EU")),
        ]),
        contact(vec![
            ("CALL", json!("W1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(291)),
            ("CONT", json!("NA")),
            ("MY_CONT", json!("EU")),
        ]),
        contact(vec![
            ("CALL", json!("DL1AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(230)),
            ("CONT", json!("EU")),
            ("MY_CONT", json!("EU")),
        ]),
        contact(vec![
            ("CALL", json!("W2AAA")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(291)),
            ("CONT", json!("NA")),
            ("MY_CONT", json!("EU")),
        ]),
        contact(vec![
            ("CALL", json!("W3AAA/MM")),
            ("BAND", json!("20M")),
            ("MODE", json!("RTTY")),
            ("DXCC", json!(291)),
            ("CONT", json!("NA")),
            ("MY_CONT", json!("EU")),
        ]),
    ];
    let jarl_totals = score_contacts(
        store.get("JARL-RTTY").expect("JARL rules should load"),
        Value::Null,
        &mut jarl,
    );
    assert_eq!(jarl_totals.qso_points, 16);
    assert_eq!(jarl_totals.multipliers, 5);
    assert_eq!(jarl_totals.score, 80);
}

fn seed_scoring_field(contact: &mut Contact, field: &str, value: &str) {
    crate::db::set_contact_adif(contact, field, json!(value));
}

fn representative_mode(rules: &ContestRules) -> String {
    let preferred = rules
        .scoring
        .qso_points
        .as_ref()
        .and_then(|qso_points| {
            qso_points.rules.iter().find_map(|rule| {
                let condition = rule.when.as_ref()?;
                if !condition.field.eq_ignore_ascii_case("MODE_CLASS") {
                    return None;
                }
                condition
                    .values
                    .iter()
                    .find_map(|value| match value.to_uppercase().as_str() {
                        "PHONE" => Some("SSB"),
                        "CW" => Some("CW"),
                        "DIGITAL" => Some("RTTY"),
                        _ => None,
                    })
            })
        })
        .unwrap_or_else(|| rules.modes.first().map(String::as_str).unwrap_or("CW"));
    match preferred.to_uppercase().as_str() {
        "PHONE" => "SSB".to_string(),
        "DIGITAL" => "RTTY".to_string(),
        _ => preferred.to_string(),
    }
}

fn representative_bundled_contact(rules: &ContestRules) -> Contact {
    let mut result = contact(vec![
        ("CALL", json!("W1ABC")),
        (
            "BAND",
            json!(rules.bands.first().map(String::as_str).unwrap_or("20M")),
        ),
        ("MODE", json!(representative_mode(rules))),
        ("DXCC", json!(230)),
        ("MY_DXCC", json!(291)),
        ("CONT", json!("EU")),
        ("MY_CONT", json!("NA")),
        ("APP_LOG73_DXCC_PFX", json!("DL")),
        ("APP_LOG73_MY_DXCC_PFX", json!("K")),
        ("GRID_SQUARE", json!("FN20")),
        ("MY_GRIDSQUARE", json!("FN20")),
        ("PFX", json!("K1")),
        ("STX", json!("1")),
        ("SRX", json!("1")),
    ]);

    if rules.id.starts_with("AADX-") {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(339));
        crate::db::set_contact_adif(&mut result, "CONT", json!("AS"));
        crate::db::set_contact_adif(&mut result, "APP_LOG73_DXCC_PFX", json!("JA"));
        crate::db::set_contact_adif(&mut result, "PFX", json!("JA1"));
    }
    if rules.id == "PACC (DX)" {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(263));
        crate::db::set_contact_adif(&mut result, "APP_LOG73_DXCC_PFX", json!("PA"));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
    }
    if rules.id == "UKRAINDX (DX)" {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(288));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "SRX_STRING", json!("CH"));
    }
    if rules.id == "WAG (DX)" {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(230));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "SRX_STRING", json!("C25"));
    }
    if rules.id.ends_with("SAC-CW (DX)") || rules.id.ends_with("SAC-SSB (DX)") {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(284));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "PFX", json!("SM3"));
    }

    for field in &rules.exchange {
        let value = field
            .validation
            .values
            .first()
            .map(String::as_str)
            .unwrap_or_else(|| {
                if field.adif.to_uppercase().contains("GRID") {
                    "FN20"
                } else if field.adif.to_uppercase().contains("RST") {
                    "59"
                } else {
                    "DX"
                }
            });
        seed_scoring_field(&mut result, &field.adif, value);
    }

    let mut conditions = Vec::new();
    if let Some(qso_points) = &rules.scoring.qso_points {
        conditions.extend(
            qso_points
                .rules
                .iter()
                .filter_map(|rule| rule.when.as_ref()),
        );
        for rule in &qso_points.rules {
            conditions.extend(rule.when_all.iter());
        }
    }
    for multiplier in &rules.scoring.multipliers {
        conditions.extend(multiplier.when.iter());
        conditions.extend(multiplier.when_all.iter());
        if let Some(value) = multiplier.values.first() {
            seed_scoring_field(&mut result, &multiplier.field, value);
        }
    }
    for condition in conditions {
        if condition.field.eq_ignore_ascii_case("MODE_CLASS") {
            continue;
        }
        if let Some(value) = condition.values.first() {
            seed_scoring_field(&mut result, &condition.field, value);
        }
    }
    if rules.id == "UKRAINDX (DX)" {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(288));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "SRX_STRING", json!("CH"));
    }
    if rules.id == "WAG (DX)" {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(230));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "SRX_STRING", json!("C25"));
    }
    if rules.id.ends_with("SAC-CW (DX)") || rules.id.ends_with("SAC-SSB (DX)") {
        crate::db::set_contact_adif(&mut result, "DXCC", json!(284));
        crate::db::set_contact_adif(&mut result, "CONT", json!("EU"));
        crate::db::set_contact_adif(&mut result, "PFX", json!("SM3"));
    }
    result
}

#[test]
fn wpx_prefix_field_prefers_pfx_and_falls_back_to_callsign() {
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let stored = contact(vec![("CALL", json!("K1ABC")), ("PFX", json!(" w7 "))]);
    let derived = contact(vec![("CALL", json!("W7DX"))]);
    let empty = contact(vec![("CALL", json!("W7DX")), ("PFX", json!(" "))]);

    assert_eq!(
        field_value(&stored, &rules, "WPX_PREFIX").as_deref(),
        Some("W7")
    );
    assert_eq!(
        field_value(&derived, &rules, "WPX_PREFIX").as_deref(),
        Some("W7")
    );
    assert_eq!(
        field_value(&empty, &rules, "WPX_PREFIX").as_deref(),
        Some("W7")
    );
}

#[test]
fn shared_fixture_matches_scoring_dupe_identity() {
    let fixture = crate::callsign::load_fixture();
    assert_eq!(fixture.version, 1);
    for case in &fixture.cases {
        assert_eq!(
            normalized_callsign(&case.input),
            case.dupe_identity,
            "dupe identity for {:?}",
            case.input
        );
    }
}

/// One row of `tests/fixtures/domain/dupe-keys.json`. See
/// `tests/fixtures/domain/README.md` for the format contract.
#[derive(Debug, serde::Deserialize)]
struct DupeKeyFixtureCase {
    name: String,
    dupe_key: Vec<String>,
    contacts: Vec<Map<String, Value>>,
    keys: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct DupeKeyFixture {
    version: u32,
    cases: Vec<DupeKeyFixtureCase>,
}

fn load_dupe_key_fixture() -> DupeKeyFixture {
    let text = include_str!("../../../tests/fixtures/domain/dupe-keys.json");
    serde_json::from_str(text).expect("dupe-keys fixture should parse")
}

#[test]
fn shared_dupe_keys_fixture_matches_scoring_keys() {
    let fixture = load_dupe_key_fixture();
    assert_eq!(fixture.version, 1);
    assert!(!fixture.cases.is_empty());
    for case in &fixture.cases {
        let rules = test_rules(
            fixed_points(1),
            case.dupe_key.iter().map(String::as_str).collect(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        // Fresh modules per case: ScoringModules caches by contest id,
        // and every synthetic case shares the TEST id with its own key.
        let module = ScoringModules::new().get(&rules, Value::Null);
        let keys = case
            .contacts
            .iter()
            .map(|adif| {
                let contact = crate::db::build_contact(Map::new(), adif.clone());
                module.dupe_key_for(&contact).unwrap_or_default()
            })
            .collect::<Vec<_>>();
        assert_eq!(keys, case.keys, "keys for {}", case.name);
    }
}

fn dupe_key_for_rules(rules: &ContestRules, fields: Vec<(&str, Value)>) -> String {
    ScoringModules::new()
        .get(rules, Value::Null)
        .dupe_key_for(&contact(fields))
        .unwrap_or_default()
}

#[test]
fn arrl_10_mode_class_dupe_groups_phone_and_separates_cw() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store.get("ARRL-10").expect("ARRL-10 rules should load");

    assert_eq!(
        dupe_key_for_rules(rules, vec![("CALL", json!("K1ABC")), ("MODE", json!("CW"))]),
        "K1ABC|CW"
    );
    assert_eq!(
        dupe_key_for_rules(
            rules,
            vec![("CALL", json!("K1ABC")), ("MODE", json!("SSB"))]
        ),
        "K1ABC|PHONE"
    );
    assert_eq!(
        dupe_key_for_rules(rules, vec![("CALL", json!("K1ABC")), ("MODE", json!("FM"))]),
        "K1ABC|PHONE"
    );
}

#[test]
fn mo_qso_party_mode_dupe_groups_digital_modes() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("MO-QSO-PARTY (In State)")
        .expect("MO-QSO-PARTY rules should load");

    let key = |mode: &str| {
        dupe_key_for_rules(
            rules,
            vec![
                ("CALL", json!("K1ABC")),
                ("BAND", json!("20m")),
                ("MODE", json!(mode)),
            ],
        )
    };
    assert_eq!(key("PKT"), "K1ABC|20M|DATA");
    assert_eq!(key("RTTY"), key("FT8"));
    assert_ne!(key("CW"), key("SSB"));
}

#[test]
fn portable_prefix_stations_score_independently_and_repeats_dupe() {
    let rules = test_rules(
        mode_points(),
        vec!["CALL", "BAND", "MODE"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("VE3/K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
        contact(vec![
            ("CALL", json!("VE3/N2XYZ")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
        contact(vec![
            ("CALL", json!("VE3/K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_count, 3);
    assert_eq!(totals.qso_points, 4);
    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(
        contact_meta_value(&contacts[1], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[2], "dupe"), Some(&json!(true)));
    assert_eq!(contact_meta_value(&contacts[2], "pts"), Some(&json!(0)));
}

#[test]
fn diagnostic_warnings_do_not_change_scoring() {
    let fields = vec![
        ("CALL", json!("K1ABC")),
        ("BAND", json!("20m")),
        ("MODE", json!("SSB")),
    ];
    let mut warned = contact(fields.clone());
    crate::db::set_contact_meta(
        &mut warned,
        "warnings",
        json!([{"message": "serial is required"}]),
    );

    let mut warned_batch = vec![warned];
    let warned_totals = score_contacts(
        &test_rules(
            mode_points(),
            vec!["CALL", "BAND", "MODE"],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
        Value::Null,
        &mut warned_batch,
    );
    let mut plain_batch = vec![contact(fields)];
    let plain_totals = score_contacts(
        &test_rules(
            mode_points(),
            vec!["CALL", "BAND", "MODE"],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ),
        Value::Null,
        &mut plain_batch,
    );

    assert_eq!(warned_totals.qso_points, plain_totals.qso_points);
    assert_eq!(warned_totals.qso_points, 1);
}

#[test]
fn scores_without_multipliers_use_qso_points_directly() {
    let rules = test_rules(
        mode_points(),
        vec!["CALL", "BAND", "MODE"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("SSB")),
        ]),
        contact(vec![
            ("CALL", json!("N1XYZ")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_count, 2);
    assert_eq!(totals.qso_points, 3);
    assert_eq!(totals.multipliers, 0);
    assert_eq!(totals.score, 3);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(2)));
}

#[test]
fn bundled_arrl_10_scores_per_mode_and_classifies_multiplier_types() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store.get("ARRL-10").expect("ARRL-10 rules should load");
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("MODE", json!("CW")),
            ("DXCC", json!(291)),
            ("SRX_STRING", json!("CT")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("MODE", json!("SSB")),
            ("DXCC", json!(291)),
            ("SRX_STRING", json!("CT")),
        ]),
        contact(vec![
            ("CALL", json!("DL1ABC")),
            ("MODE", json!("CW")),
            ("DXCC", json!(230)),
            ("SRX_STRING", json!(12)),
        ]),
        contact(vec![
            ("CALL", json!("F1ABC/MM")),
            ("MODE", json!("CW")),
            ("DXCC", json!(230)),
            ("SRX_STRING", json!(2)),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("MODE", json!("CW")),
            ("DXCC", json!(291)),
            ("SRX_STRING", json!("CT")),
        ]),
    ];

    let totals = score_contacts(rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 14);
    assert_eq!(totals.multipliers, 4);
    assert_eq!(totals.score, 56);
    assert_eq!(contact_meta_value(&contacts[4], "dupe"), Some(&json!(true)));
}

#[test]
fn grid_distance_points_round_up_each_500_kilometers() {
    let points = QsoPoints {
        new_multiplier_only_when: None,
        points: None,
        rules: Vec::new(),
        time_bonus_points: Vec::new(),
        geography: None,
        grid_distance: Some(GridDistanceQsoPoints {
            station_grid_field: "MY_GRIDSQUARE".to_string(),
            contact_grid_field: "GRIDSQUARE".to_string(),
            base_points: 1,
            kilometers_per_point: 500,
            minimum_distance_points: 1,
        }),
        category_band_param: None,
    };
    let rules = test_rules(
        points,
        vec!["CALL", "BAND"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("W1AW")),
            ("BAND", json!("20m")),
            ("MY_GRIDSQUARE", json!("FN31")),
            ("GRIDSQUARE", json!("FN31")),
        ]),
        contact(vec![
            ("CALL", json!("K9XYZ")),
            ("BAND", json!("20m")),
            ("MY_GRIDSQUARE", json!("FN31")),
            ("GRIDSQUARE", json!("EN50")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(2)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(4)));
    assert_eq!(totals.qso_points, 6);
}

#[test]
fn conditional_point_rules_distinguish_arrl_160_domestic_and_dx_contacts() {
    let domestic = || test_scoring_condition("DXCC", &["1", "291"]);
    let station_domestic = || test_scoring_condition("MY_DXCC", &["1", "291"]);
    let points = QsoPoints {
        new_multiplier_only_when: None,
        points: None,
        rules: vec![
            QsoPointRule {
                id: "both-domestic".to_string(),
                when: None,
                when_all: vec![domestic(), station_domestic()],
                points: 2,
            },
            QsoPointRule {
                id: "worked-domestic".to_string(),
                when: Some(domestic()),
                when_all: Vec::new(),
                points: 5,
            },
            QsoPointRule {
                id: "station-domestic".to_string(),
                when: Some(station_domestic()),
                when_all: Vec::new(),
                points: 5,
            },
            QsoPointRule {
                id: "default".to_string(),
                when: None,
                when_all: Vec::new(),
                points: 0,
            },
        ],
        time_bonus_points: Vec::new(),
        geography: None,
        grid_distance: None,
        category_band_param: None,
    };
    let rules = test_rules(
        points,
        vec!["CALL"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1AAA")),
            ("DXCC", json!(291)),
            ("MY_DXCC", json!(1)),
        ]),
        contact(vec![
            ("CALL", json!("F1AAA")),
            ("DXCC", json!(227)),
            ("MY_DXCC", json!(291)),
        ]),
        contact(vec![
            ("CALL", json!("VE1AAA")),
            ("DXCC", json!(1)),
            ("MY_DXCC", json!(227)),
        ]),
        contact(vec![
            ("CALL", json!("DL1AAA")),
            ("DXCC", json!(230)),
            ("MY_DXCC", json!(227)),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 12);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(2)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(5)));
    assert_eq!(contact_meta_value(&contacts[2], "pts"), Some(&json!(5)));
    assert_eq!(contact_meta_value(&contacts[3], "pts"), Some(&json!(0)));
}

#[test]
fn geography_points_use_only_stamped_contact_fields() {
    let rules = test_rules(
        geography_points(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let station = vec![
        ("APP_LOG73_MY_DXCC_PFX", json!("K")),
        ("MY_CONT", json!("NA")),
    ];
    let mut contacts = vec![
        contact(
            station
                .clone()
                .into_iter()
                .chain([("APP_LOG73_DXCC_PFX", json!("K")), ("CONT", json!("NA"))])
                .collect(),
        ),
        contact(
            station
                .clone()
                .into_iter()
                .chain([("APP_LOG73_DXCC_PFX", json!("VE")), ("CONT", json!("NA"))])
                .collect(),
        ),
        contact(
            station
                .into_iter()
                .chain([("APP_LOG73_DXCC_PFX", json!("F")), ("CONT", json!("EU"))])
                .collect(),
        ),
        contact(vec![
            ("APP_LOG73_MY_DXCC_PFX", json!("F")),
            ("MY_CONT", json!("EU")),
            ("APP_LOG73_DXCC_PFX", json!("DL")),
            ("CONT", json!("EU")),
        ]),
        contact(vec![
            ("APP_LOG73_MY_DXCC_PFX", json!("K")),
            ("MY_CONT", json!("NA")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 6);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(0)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(2)));
    assert_eq!(contact_meta_value(&contacts[2], "pts"), Some(&json!(3)));
    assert_eq!(contact_meta_value(&contacts[3], "pts"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[4], "pts"), Some(&json!(0)));
}

#[test]
fn bundled_cqwpx_scores_band_weighted_geography_and_unique_prefixes() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store.get("CQ-WPX-CW").expect("CQ-WPX-CW rules should load");
    let station = [
        ("APP_LOG73_MY_DXCC_PFX", json!("K")),
        ("MY_CONT", json!("NA")),
    ];
    let mut contacts = [
        ("K1ABC", "20m", "K", "NA"),
        ("VE3XYZ", "20m", "VE", "NA"),
        ("DL1ABC", "20m", "DL", "EU"),
        ("DL1ZZZ", "40m", "DL", "EU"),
        ("F2ABC", "40m", "F", "EU"),
        ("K1ABC", "40m", "K", "NA"),
    ]
    .into_iter()
    .map(|(call, band, country, continent)| {
        contact(
            station
                .clone()
                .into_iter()
                .chain([
                    ("CALL", json!(call)),
                    ("BAND", json!(band)),
                    ("MODE", json!("CW")),
                    ("APP_LOG73_DXCC_PFX", json!(country)),
                    ("CONT", json!(continent)),
                ])
                .collect(),
        )
    })
    .collect::<Vec<_>>();

    let totals = score_contacts(rules, json!({ "CATEGORY-BAND": "ALL" }), &mut contacts);

    assert_eq!(totals.qso_count, 6);
    assert_eq!(totals.qso_points, 19);
    assert_eq!(totals.multipliers, 4);
    assert_eq!(totals.score, 76);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(2)));
    assert_eq!(contact_meta_value(&contacts[2], "pts"), Some(&json!(3)));
    assert_eq!(contact_meta_value(&contacts[3], "pts"), Some(&json!(6)));
    assert_eq!(contact_meta_value(&contacts[5], "pts"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[3], "mult"), Some(&json!(0)));
    assert_eq!(
        contact_meta_value(&contacts[5], "dupe"),
        Some(&json!(false))
    );

    let european_station = [
        ("APP_LOG73_MY_DXCC_PFX", json!("F")),
        ("MY_CONT", json!("EU")),
    ];
    let mut same_continent_contacts = [
        ("F1ABC", "40m", "F"),
        ("DL1ABC", "20m", "DL"),
        ("DL1XYZ", "40m", "DL"),
    ]
    .into_iter()
    .map(|(call, band, country)| {
        contact(
            european_station
                .clone()
                .into_iter()
                .chain([
                    ("CALL", json!(call)),
                    ("BAND", json!(band)),
                    ("MODE", json!("CW")),
                    ("APP_LOG73_DXCC_PFX", json!(country)),
                    ("CONT", json!("EU")),
                ])
                .collect(),
        )
    })
    .collect::<Vec<_>>();

    let same_continent_totals = score_contacts(
        rules,
        json!({ "CATEGORY-BAND": "ALL" }),
        &mut same_continent_contacts,
    );
    assert_eq!(same_continent_totals.qso_points, 4);
    assert_eq!(same_continent_totals.multipliers, 2);
    assert_eq!(same_continent_totals.score, 8);
}

#[test]
fn category_band_limits_points_and_multipliers() {
    let mut points = fixed_points(1);
    points.category_band_param = Some("CATEGORY-BAND".to_string());
    let rules = test_rules(
        points,
        Vec::new(),
        vec![state_multiplier()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![("BAND", json!("20m")), ("STATE", json!("SC"))]),
        contact(vec![("BAND", json!("40m")), ("STATE", json!("NC"))]),
    ];

    let totals = score_contacts(&rules, json!({ "CATEGORY-BAND": "20M" }), &mut contacts);

    assert_eq!(totals.qso_count, 2);
    assert_eq!(totals.qso_points, 1);
    assert_eq!(totals.multipliers, 1);
    assert_eq!(totals.score, 1);
}

#[test]
fn multiplier_excludes_configured_callsign_suffixes() {
    let mut country = state_multiplier();
    country.name = "Country".to_string();
    country.field = "APP_LOG73_DXCC_PFX".to_string();
    country.key = vec!["APP_LOG73_DXCC_PFX".to_string(), "BAND".to_string()];
    country.exclude_call_suffixes = vec!["/MM".to_string()];
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![country],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![contact(vec![
        ("CALL", json!("K1ABC/MM")),
        ("BAND", json!("20m")),
        ("APP_LOG73_DXCC_PFX", json!("K")),
    ])];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 1);
    assert_eq!(totals.multipliers, 0);
}

#[test]
fn scores_with_multipliers_multiply_qso_points_by_multiplier_count() {
    let rules = test_rules(
        fixed_points(2),
        Vec::new(),
        vec![state_multiplier()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![("STATE", json!("SC"))]),
        contact(vec![("STATE", json!("NC"))]),
        contact(vec![("STATE", json!("SC"))]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 6);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 12);
    assert_eq!(contact_meta_value(&contacts[0], "mult"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[1], "mult"), Some(&json!(1)));
    assert_eq!(contact_meta_value(&contacts[2], "mult"), Some(&json!(0)));
}

#[test]
fn fixed_multiplier_key_collapses_matching_values() {
    let mut county = state_multiplier();
    county.name = "Kansas".to_string();
    county.field = "COUNTY".to_string();
    county.key = vec!["COUNTY".to_string()];
    county.fixed_key = Some("KS".to_string());
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![county],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![("COUNTY", json!("ALL"))]),
        contact(vec![("COUNTY", json!("WYA"))]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.multipliers, 1);
    assert_eq!(totals.score, 2);
}

#[test]
fn parameter_multiplier_scales_score_as_separate_multiplier() {
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![state_multiplier()],
        Vec::new(),
        vec![1, 2, 5],
        vec!["HIGH", "LOW", "QRP"],
    );
    let mut contacts = vec![
        contact(vec![("STATE", json!("SC"))]),
        contact(vec![("STATE", json!("NC"))]),
    ];

    let totals = score_contacts(
        &rules,
        json!({
            "CATEGORY-POWER": "LOW"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 8);
}

#[test]
fn parameter_multiplier_defaults_to_one_when_not_configured() {
    let rules = test_rules(
        fixed_points(2),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![contact(vec![("CALL", json!("K1ABC"))])];

    let totals = score_contacts(
        &rules,
        json!({
            "CATEGORY-POWER": "QRP"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.score, 2);
}

#[test]
fn parameter_multiplier_defaults_to_one_for_invalid_value() {
    let rules = test_rules(
        fixed_points(2),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![1, 2],
        vec!["HIGH", "LOW", "QRP"],
    );
    let mut contacts = vec![contact(vec![("CALL", json!("K1ABC"))])];

    let totals = score_contacts(
        &rules,
        json!({
            "CATEGORY-POWER": "QRP"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.score, 2);
}

#[test]
fn parameter_multipliers_are_combined() {
    let mut rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![state_multiplier()],
        Vec::new(),
        vec![1, 2, 3],
        vec!["HIGH", "LOW", "QRP"],
    );
    rules.scoring.param_multipliers.push(ParamMultiplierRule {
        id: "category-station".to_string(),
        param: "CATEGORY-STATION".to_string(),
        values: BTreeMap::from([
            ("FIXED".to_string(), 1),
            ("MOBILE".to_string(), 2),
            ("ROVER".to_string(), 4),
        ]),
    });
    let mut contacts = vec![
        contact(vec![("STATE", json!("SC"))]),
        contact(vec![("STATE", json!("NC"))]),
    ];

    let totals = score_contacts(
        &rules,
        json!({
            "CATEGORY-POWER": "LOW",
            "CATEGORY-STATION": "ROVER"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 32);
}

#[test]
fn mode_class_groups_phone_modes_for_dupes() {
    let rules = test_rules(
        fixed_points(1),
        vec!["CALL", "BAND", "MODE_CLASS"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("SSB")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("FM")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW-R")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 2);
    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));
    assert_eq!(
        contact_meta_value(&contacts[2], "dupe"),
        Some(&json!(false))
    );
}

#[test]
fn mode_dupe_key_groups_digital_modes_and_keeps_ssb_cw_and_fm_distinct() {
    let rules = test_rules(
        fixed_points(1),
        vec!["CALL", "BAND", "MODE"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("RTTY")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("FT8")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("PSK")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("SSB")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("CW")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("10m")),
            ("MODE", json!("FM")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 4);
    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));
    assert_eq!(contact_meta_value(&contacts[2], "dupe"), Some(&json!(true)));
    assert_eq!(
        contact_meta_value(&contacts[3], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(
        contact_meta_value(&contacts[4], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(
        contact_meta_value(&contacts[5], "dupe"),
        Some(&json!(false))
    );
}

#[test]
fn multiplier_excludes_configured_values() {
    let mut country = state_multiplier();
    country.name = "Country".to_string();
    country.field = "DXCC".to_string();
    country.key = vec!["DXCC".to_string()];
    country.exclude_values = vec!["1".to_string(), "291".to_string()];
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![country],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![("DXCC", json!(291))]),
        contact(vec![("DXCC", json!(1))]),
        contact(vec![("DXCC", json!(230))]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.multipliers, 1);
    assert_eq!(totals.score, 3);
}

#[test]
fn multiplier_max_count_limits_distinct_values() {
    let mut state = state_multiplier();
    state.max_count = Some(2);
    let rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![state],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![("STATE", json!("AL"))]),
        contact(vec![("STATE", json!("AK"))]),
        contact(vec![("STATE", json!("AZ"))]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 3);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 6);
}

#[test]
fn qso_count_bonus_applies_per_sent_location_and_category() {
    let mut rules = test_rules(
        fixed_points(1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    rules
        .scoring
        .qso_count_bonus_points
        .push(QsoCountBonusRule {
            id: "mobile-county".to_string(),
            name: "Mobile County".to_string(),
            field: "STX_STRING".to_string(),
            param: Some("CATEGORY-STATION".to_string()),
            values: vec!["MOBILE".to_string(), "ROVER".to_string()],
            thresholds: BTreeMap::from([(2, 500)]),
        });
    let mut contacts = vec![
        contact(vec![("STX_STRING", json!("AAA"))]),
        contact(vec![("STX_STRING", json!("AAA"))]),
        contact(vec![("STX_STRING", json!("BBB"))]),
    ];

    let mobile = score_contacts(&rules, json!({"CATEGORY-STATION": "MOBILE"}), &mut contacts);
    assert_eq!(mobile.qso_points, 3);
    assert_eq!(mobile.bonus_points, 500);
    assert_eq!(mobile.score, 503);

    let fixed = score_contacts(&rules, json!({"CATEGORY-STATION": "FIXED"}), &mut contacts);
    assert_eq!(fixed.bonus_points, 0);
    assert_eq!(fixed.score, 3);
}

#[test]
fn bundled_cqp_paqp_and_ilqp_use_declarative_scoring_extensions() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let cqp = store
        .get("CA-QSO-PARTY (In State)")
        .expect("California rules should load");
    let mut cqp_locations = cqp.value_sets["States"]
        .iter()
        .chain(cqp.value_sets["Canadian Provinces"].iter())
        .cloned()
        .collect::<Vec<_>>();
    cqp_locations.push("ALAM".to_string());
    let mut cqp_contacts = cqp_locations
        .iter()
        .enumerate()
        .map(|(index, location)| {
            contact(vec![
                ("CALL", json!(format!("K{index}CA"))),
                ("BAND", json!("20M")),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("ALAM")),
                ("SRX_STRING", json!(location)),
            ])
        })
        .collect::<Vec<_>>();
    let cqp_totals = score_contacts(cqp, Value::Null, &mut cqp_contacts);
    assert_eq!(cqp_totals.qso_points, 189);
    assert_eq!(cqp_totals.multipliers, 58);
    assert_eq!(cqp_totals.score, 10_962);

    let paqp = store
        .get("PA-QSO-PARTY (In State)")
        .expect("Pennsylvania rules should load");
    let mut paqp_contacts = (0..10)
        .map(|index| {
            contact(vec![
                ("CALL", json!(format!("K{index}PA"))),
                ("BAND", json!("20M")),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("ADA")),
                ("SRX_STRING", json!("CO")),
            ])
        })
        .collect::<Vec<_>>();
    let paqp_totals = score_contacts(
        paqp,
        json!({"CATEGORY-STATION": "MOBILE", "CATEGORY-POWER": "LOW"}),
        &mut paqp_contacts,
    );
    assert_eq!(paqp_totals.qso_points, 20);
    assert_eq!(paqp_totals.bonus_points, 500);

    let ilqp = store
        .get("IL-QSO-PARTY (In State)")
        .expect("Illinois rules should load");
    let mut ilqp_contacts = (230..236)
        .map(|dxcc| {
            contact(vec![
                ("CALL", json!(format!("DL{dxcc}ABC"))),
                ("BAND", json!("20M")),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("ADAM")),
                ("SRX_STRING", json!("DX")),
                ("DXCC", json!(dxcc)),
            ])
        })
        .collect::<Vec<_>>();
    let ilqp_totals = score_contacts(ilqp, Value::Null, &mut ilqp_contacts);
    assert_eq!(ilqp_totals.qso_points, 12);
    assert_eq!(ilqp_totals.multipliers, 5);
    assert_eq!(ilqp_totals.score, 60);
}

#[test]
fn multiplier_count_bonus_uses_only_highest_reached_threshold() {
    let mut rules = test_rules(
        fixed_points(1),
        Vec::new(),
        vec![state_multiplier()],
        vec![bonus_station(50)],
        Vec::new(),
        Vec::new(),
    );
    rules
        .scoring
        .multiplier_count_bonus_points
        .push(MultiplierCountBonusRule {
            id: "state-sweep".to_string(),
            name: "State Sweep".to_string(),
            multiplier: "State".to_string(),
            thresholds: BTreeMap::from([(2, 250), (3, 500)]),
        });
    let mut contacts = vec![
        contact(vec![("CALL", json!("W4CAE")), ("STATE", json!("SC"))]),
        contact(vec![("CALL", json!("K1ABC")), ("STATE", json!("NC"))]),
        contact(vec![("CALL", json!("K1XYZ")), ("STATE", json!("GA"))]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 3);
    assert_eq!(totals.multipliers, 3);
    assert_eq!(totals.bonus_points, 550);
    assert_eq!(totals.score, 559);
    assert_eq!(contact_meta_value(&contacts[0], "bonus"), Some(&json!(50)));
    assert_eq!(contact_meta_value(&contacts[1], "bonus"), Some(&json!(0)));
    assert_eq!(contact_meta_value(&contacts[2], "bonus"), Some(&json!(0)));
}

#[test]
fn bundled_outside_mdc_rules_score_category_factors_and_jurisdiction_bonus() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("MDC-QSO-PARTY")
        .expect("outside-MDC rules should load");
    let jurisdictions = [
        "ALY", "ANA", "BAL", "BCT", "CLV", "CLN", "CRL", "CEC", "CHS", "DRC", "FRD", "GAR", "HFD",
    ];
    let mut contacts = jurisdictions
        .iter()
        .enumerate()
        .map(|(index, jurisdiction)| {
            contact(vec![
                ("CALL", json!(if index == 0 { "W3VPR" } else { "K1ABC" })),
                ("BAND", json!("20m")),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("VA")),
                ("SRX_STRING", json!(jurisdiction)),
            ])
        })
        .collect::<Vec<_>>();

    let totals = score_contacts(
        rules,
        json!({
            "CATEGORY-POWER": "QRP",
            "CATEGORY-STATION": "ROVER"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 39);
    assert_eq!(totals.multipliers, 13);
    assert_eq!(totals.bonus_points, 300);
    assert_eq!(totals.score, 6_384);
}

#[test]
fn bundled_outside_hi_rules_score_modes_districts_per_band_and_dupes() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("HI-QSO-PARTY")
        .expect("outside-Hawaii rules should load");
    let mut contacts = [
        ("KH6AAA", "20m", "CW", "HIL"),
        ("KH6AAA", "20m", "CW", "HIL"),
        ("KH6AAA", "20m", "CW", "KON"),
        ("KH6BBB", "40m", "SSB", "HIL"),
        ("KH6CCC", "20m", "SSB", "HIL"),
    ]
    .into_iter()
    .map(|(call, band, mode, district)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!("CA")),
            ("SRX_STRING", json!(district)),
        ])
    })
    .collect::<Vec<_>>();

    let totals = score_contacts(rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 10);
    assert_eq!(totals.multipliers, 3);
    assert_eq!(totals.score, 30);
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));
    assert_eq!(
        contact_meta_value(&contacts[2], "dupe"),
        Some(&json!(false))
    );
}

#[test]
fn bundled_in_state_hi_rules_score_location_and_dxcc_multipliers_once() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("HI-QSO-PARTY (In State)")
        .expect("in-state Hawaii rules should load");
    let mut contacts = [
        ("KH6AAA", "20m", "CW", "HIL", 110),
        ("KH6BBB", "40m", "SSB", "HIL", 110),
        ("K1ABC", "20m", "CW", "CA", 291),
        ("W3ABC", "20m", "CW", "DC", 291),
        ("VE3ABC", "20m", "CW", "ON", 1),
        ("DL1ABC", "20m", "CW", "DX", 230),
        ("F1ABC", "20m", "CW", "DX", 227),
        ("KL7ABC", "20m", "CW", "AK", 6),
        ("KH6CCC", "20m", "CW", "KON", 110),
    ]
    .into_iter()
    .map(|(call, band, mode, exchange, dxcc)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!("MAU")),
            ("SRX_STRING", json!(exchange)),
            ("DXCC", json!(dxcc)),
        ])
    })
    .collect::<Vec<_>>();

    let totals = score_contacts(rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 26);
    assert_eq!(totals.multipliers, 8);
    assert_eq!(totals.score, 208);
}

#[test]
fn bundled_in_state_mdc_rules_combine_jurisdiction_state_province_and_dxcc_multipliers() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("MDC-QSO-PARTY (In State)")
        .expect("in-state MDC rules should load");
    let mut contacts = [
        ("K1ALY", "ALY", 291),
        ("K1NC", "NC", 291),
        ("VE3ABC", "ON", 1),
        ("DL1ABC", "DL", 230),
        ("KH6ABC", "HI", 110),
        ("K1MD", "MD", 291),
    ]
    .into_iter()
    .map(|(call, exchange, dxcc)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STX_STRING", json!("ANA")),
            ("SRX_STRING", json!(exchange)),
            ("DXCC", json!(dxcc)),
        ])
    })
    .collect::<Vec<_>>();

    let totals = score_contacts(
        rules,
        json!({
            "CATEGORY-POWER": "HIGH",
            "CATEGORY-STATION": "FIXED"
        }),
        &mut contacts,
    );

    assert_eq!(totals.qso_points, 18);
    assert_eq!(totals.multipliers, 5);
    assert_eq!(totals.bonus_points, 0);
    assert_eq!(totals.score, 90);
}

#[test]
fn bundled_new_state_qso_party_rules_score_basic_contacts() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let cases = [
        ("VT-QSO-PARTY (In State)", "ADD", "BEN", "CW", 3),
        ("MN-QSO-PARTY (In State)", "AIT", "AIT", "SSB", 2),
        ("NC-QSO-PARTY (In State)", "ALA", "CAB", "SSB", 2),
        ("OK-QSO-PARTY (In State)", "ADA", "CAD", "SSB", 2),
        ("ID-QSO-PARTY (In State)", "ADA", "WA", "CW", 2),
        ("WI-QSO-PARTY (In State)", "ADA", "ASH", "SSB", 1),
        ("VA-QSO-PARTY (In State)", "ACC", "ALB", "SSB", 1),
    ];

    for (contest_id, sent, received, mode, points) in cases {
        let rules = store
            .get(contest_id)
            .expect("new contest rules should load");
        let mut contacts = vec![contact(vec![
            ("CALL", json!("W1ABC")),
            ("BAND", json!("20M")),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])];
        let totals = score_contacts(rules, Value::Null, &mut contacts);
        assert_eq!(totals.qso_points, points, "{contest_id}");
        assert_eq!(totals.multipliers, 1, "{contest_id}");
        assert_eq!(totals.score, points, "{contest_id}");
    }
}

fn wae_test_contact(
    station: &str,
    remote: &str,
    band: &str,
    mode: &str,
    serial: &str,
    id: i64,
) -> Contact {
    let db = crate::dxcc::DxccDatabase::from_str(include_str!("../../../data/cty.csv"))
        .expect("CTY data");
    let local = db.lookup(station).expect("station DXCC");
    let dx = db.lookup(remote).expect("contact DXCC");
    contact(vec![
        ("id", json!(id)),
        ("QSO_DATE_TIME_ON", json!(id)),
        ("CALL", json!(remote)),
        ("STATION_CALLSIGN", json!(station)),
        ("BAND", json!(band)),
        ("MODE", json!(mode)),
        ("SRX", json!(serial)),
        ("DXCC", json!(dx.adif)),
        ("CONT", json!(dx.continent)),
        ("APP_LOG73_DXCC_PFX", json!(dx.primary_prefix)),
        ("MY_DXCC", json!(local.adif)),
        ("MY_CONT", json!(local.continent)),
        ("APP_LOG73_MY_DXCC_PFX", json!(local.primary_prefix)),
    ])
}

#[test]
fn wae_rules_score_band_weights_and_per_band_dupes_for_all_modes() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([dir]).expect("rules load");
    for (id, mode) in [("WAE-CW", "CW"), ("WAE-SSB", "SSB"), ("WAE-RTTY", "RTTY")] {
        let rules = store.get(id).expect("WAE rules");
        let mut contacts: Vec<_> = ["80M", "40M", "20M", "15M", "10M"]
            .iter()
            .enumerate()
            .map(|(i, band)| wae_test_contact("K1ABC", "DL1ABC", band, mode, "001", i as i64 + 1))
            .collect();
        contacts.push(wae_test_contact("K1ABC", "DL1ABC", "20M", mode, "002", 6));
        let totals = score_contacts(rules, Value::Null, &mut contacts);
        assert_eq!(
            (totals.qso_points, totals.multipliers, totals.score),
            (5, 13, 65),
            "{id}"
        );
        assert_eq!(contact_meta_value(&contacts[5], "dupe"), Some(&json!(true)));
        assert_eq!(rules.modes, [mode]);
        assert_eq!(
            rules.cabrillo.as_ref().unwrap().fixed_headers[0].value,
            mode
        );
    }
}

#[test]
fn wae_entities_and_call_areas_use_real_cty_wae_exceptions() {
    for (call, expected) in [
        ("W1ABC", "W1"),
        ("KA1ABC", "W1"),
        ("K3ABC/1", "W1"),
        ("VE1ABC", "VE1"),
        ("VO1ABC", "VE1"),
        ("VY1ABC", "VE1"),
        ("JR4ABC", "JA4"),
        ("7M4ABC", "JA4"),
        ("VK6ABC", "VK6"),
        ("ZL2ABC", "ZL2"),
        ("ZL6ABC", "ZL6"),
        ("ZS1ABC", "ZS1"),
        ("BY1ABC", "BY1"),
        ("PY2ABC", "PY2"),
        ("RA8ABC", "RA8"),
        ("RA9ABC", "RA9"),
        ("RA0ABC", "RA0"),
        ("R8FABC", "RA8"),
        ("DL1ABC", "DL"),
        ("GM1ABC", "GM"),
        ("GM0AVR", "GM/S"),
        ("JW1ABC", "JW"),
        ("JW/LB2PG", "JW/B"),
        ("4U1VIC", "4U1V"),
        ("IT9ABC", "IT"),
        ("TA1ABC", "TA1"),
        ("RA2ABC", "RA2"),
        ("PY0FABC", "DXCC56"),
        ("ZS8ABC", "DXCC201"),
        ("KH6ABC", "DXCC110"),
    ] {
        let contact = wae_test_contact("DL1ABC", call, "20M", "CW", "001", 1);
        assert_eq!(
            wae_multiplier(&contact).as_deref(),
            Some(expected),
            "{call}"
        );
    }
}

#[test]
fn wae_cw_ssb_require_opposite_wae_sides_but_rtty_is_worldwide() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([dir]).expect("rules load");
    for (station, remote, cw_points) in [
        ("DL1ABC", "K1ABC", 1),
        ("K1ABC", "DL1ABC", 1),
        ("DL1ABC", "G1ABC", 0),
        ("K1ABC", "JA1ABC", 0),
        ("DL1ABC", "DL2ABC", 0),
        ("TA1ABC", "K1ABC", 1),
        ("DL1ABC", "TA1ABC", 0),
        ("DL1ABC", "TA2ABC", 1),
        ("DL1ABC", "R8FABC", 1),
        ("R8FABC", "DL1ABC", 1),
        ("DL1ABC", "IG9ABC", 1),
    ] {
        for (id, mode) in [("WAE-CW", "CW"), ("WAE-SSB", "SSB"), ("WAE-RTTY", "RTTY")] {
            let expected = if mode == "RTTY" { 1 } else { cw_points };
            let mut contacts = vec![wae_test_contact(station, remote, "20M", mode, "001", 1)];
            let totals = score_contacts(store.get(id).unwrap(), Value::Null, &mut contacts);
            assert_eq!(
                (totals.qso_points, totals.multipliers),
                (expected, expected * 2),
                "{id}: {station} -> {remote}"
            );
        }
    }
}

#[test]
fn wae_zero_serial_credit_tracks_new_multipliers_after_edits_and_deletions() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([dir]).expect("rules load");
    let rules = store.get("WAE-CW").unwrap().clone();
    let module = Arc::new(ContestScoringModule::new(rules.clone(), Value::Null));
    let tracker = IncrementalScoreTracker::default();
    let mut contacts = vec![
        wae_test_contact("K1ABC", "DL1ABC", "20M", "CW", "001", 1),
        wae_test_contact("K1ABC", "DL2ABC", "20M", "CW", "000", 2),
        wae_test_contact("K1ABC", "G1ABC", "20M", "CW", "0", 3),
    ];
    let full = score_contacts(&rules, Value::Null, &mut contacts);
    assert_eq!((full.qso_points, full.multipliers, full.score), (2, 4, 8));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(0)));
    let mut reversed = contacts.clone();
    reversed.reverse();
    let reversed_totals = score_contacts(&rules, Value::Null, &mut reversed);
    assert_eq!(reversed_totals.score, full.score);
    tracker.on_log_loaded(43, Arc::clone(&module), &mut reversed);
    assert_eq!(tracker.totals(43).unwrap().score, full.score);
    tracker.on_log_loaded(42, Arc::clone(&module), &mut contacts);
    assert_eq!(tracker.totals(42).unwrap().score, full.score);
    let deleted = contacts.remove(0);
    tracker.on_contact_deleted(42, Arc::clone(&module), &mut contacts, &deleted);
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(1)));
    assert_eq!(tracker.totals(42).unwrap().score, 8);
    let previous = contacts[0].clone();
    crate::db::set_contact_adif(&mut contacts[0], "CALL", json!("G2ABC"));
    crate::db::set_contact_adif(&mut contacts[0], "DXCC", json!(223));
    crate::db::set_contact_adif(&mut contacts[0], "APP_LOG73_DXCC_PFX", json!("G"));
    let committed = contacts[0].clone();
    tracker.on_contacts_upserted(
        42,
        Arc::clone(&module),
        &mut contacts,
        &[committed],
        &[Some(previous)],
    );
    let expected = score_contacts(&rules, Value::Null, &mut contacts.clone());
    let actual = tracker.totals(42).unwrap();
    assert_eq!(
        (actual.qso_points, actual.multipliers, actual.score),
        (expected.qso_points, expected.multipliers, expected.score)
    );
    assert_eq!(actual.score, 2);
}

#[test]
fn every_bundled_scored_contest_has_representative_scoring_coverage() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let mut scored_contests = 0;

    for summary in store.summaries() {
        let rules = store
            .get(&summary.id)
            .expect("bundled contest should resolve");
        if rules.scoring.qso_points.is_none() {
            continue;
        }
        scored_contests += 1;
        let mut contacts = vec![representative_bundled_contact(rules)];
        let totals = score_contacts(rules, Value::Null, &mut contacts);

        assert!(
            totals.qso_points > 0,
            "{} representative contact should score points",
            rules.id
        );
        let multiplier_factor = if rules.scoring.multipliers.is_empty() {
            1
        } else {
            totals.multipliers
        };
        assert_eq!(
            totals.score,
            totals.qso_points * multiplier_factor,
            "{} representative score",
            rules.id
        );
    }

    assert_eq!(scored_contests, store.summaries().len());
}

#[test]
fn eu_dx_rules_score_eu_and_dx_point_tables() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let contact = |my_continent: &str,
                   my_prefix: &str,
                   call: &str,
                   dxcc: i64,
                   prefix: &str,
                   continent: &str,
                   received: &str| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!("20M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(dxcc)),
            ("CONT", json!(continent)),
            ("MY_CONT", json!(my_continent)),
            ("APP_LOG73_DXCC_PFX", json!(prefix)),
            ("APP_LOG73_MY_DXCC_PFX", json!(my_prefix)),
            ("SRX_STRING", json!(received)),
        ])
    };

    let eu_rules = store.get("EUDX").expect("EU station rules should load");
    let mut eu_contacts = vec![
        contact("EU", "HA", "HA1ABC", 239, "HA", "EU", "HU01"),
        contact("EU", "HA", "DL1ABC", 230, "DL", "EU", "DE01"),
        contact("EU", "HA", "G1ABC", 223, "G", "EU", "27"),
        contact("EU", "HA", "K1ABC", 291, "K", "NA", "8"),
    ];
    let eu_totals = score_contacts(eu_rules, Value::Null, &mut eu_contacts);
    assert_eq!(eu_totals.qso_points, 20);
    assert_eq!(eu_totals.multipliers, 6);
    assert_eq!(eu_totals.score, 120);

    let dx_rules = store
        .get("EUDX (DX)")
        .expect("DX station rules should load");
    let mut dx_contacts = vec![
        contact("NA", "K", "DL1ABC", 230, "DL", "EU", "DE01"),
        contact("NA", "K", "K1ABC", 291, "K", "NA", "DE01"),
        contact("NA", "K", "VE3ABC", 1, "VE", "NA", "DE01"),
        contact("NA", "K", "JA1ABC", 339, "JA", "AS", "DE01"),
    ];
    let dx_totals = score_contacts(dx_rules, Value::Null, &mut dx_contacts);
    assert_eq!(dx_totals.qso_points, 20);
    assert_eq!(dx_totals.multipliers, 5);
    assert_eq!(dx_totals.score, 100);

    let mut mode_contacts = vec![
        contact("EU", "HA", "HA1ABC", 239, "HA", "EU", "HU01"),
        contact("EU", "HA", "HA1ABC", 239, "HA", "EU", "HU01"),
    ];
    crate::db::set_contact_adif(&mut mode_contacts[1], "MODE", json!("SSB"));
    let mode_totals = score_contacts(eu_rules, Value::Null, &mut mode_contacts);
    assert_eq!(mode_totals.qso_points, 4);
    assert_eq!(mode_totals.multipliers, 2);
    assert_eq!(mode_totals.score, 8);
    assert_eq!(
        contact_meta_value(&mode_contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(
        contact_meta_value(&mode_contacts[1], "dupe"),
        Some(&json!(false))
    );
}

#[test]
fn pacc_and_all_asian_rules_score_their_exchange_and_multiplier_tables() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let pacc_contact = |call: &str, mode: &str, dxcc: i64, prefix: &str, pfx: &str| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!("20M")),
            ("MODE", json!(mode)),
            ("DXCC", json!(dxcc)),
            ("APP_LOG73_DXCC_PFX", json!(prefix)),
            ("PFX", json!(pfx)),
            ("SRX_STRING", json!("NH")),
        ])
    };
    let pacc = store.get("PACC").expect("PACC rules should load");
    let mut pacc_contacts = vec![
        pacc_contact("DL1ABC", "CW", 230, "DL", "DL1"),
        pacc_contact("DL1ABC", "SSB", 230, "DL", "DL1"),
        pacc_contact("K1ABC", "CW", 291, "K", "K1"),
    ];
    let pacc_totals = score_contacts(pacc, Value::Null, &mut pacc_contacts);
    assert_eq!(pacc_totals.qso_points, 3);
    assert_eq!(pacc_totals.multipliers, 3);
    assert_eq!(pacc_totals.score, 9);

    let pacc_dx = store.get("PACC (DX)").expect("PACC DX rules should load");
    let mut pacc_dx_contacts = vec![
        pacc_contact("PA1ABC", "CW", 263, "PA", "PA1"),
        pacc_contact("DL1ABC", "CW", 230, "DL", "DL1"),
    ];
    let pacc_dx_totals = score_contacts(pacc_dx, Value::Null, &mut pacc_dx_contacts);
    assert_eq!(pacc_dx_totals.qso_points, 1);
    assert_eq!(pacc_dx_totals.multipliers, 1);
    assert_eq!(pacc_dx_totals.score, 1);

    let aadx = store
        .get("AADX-CW")
        .expect("All Asian CW rules should load");
    let aadx_contact =
        |call: &str, band: &str, dxcc: i64, continent: &str, prefix: &str, pfx: &str| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("CW")),
                ("DXCC", json!(dxcc)),
                ("MY_DXCC", json!(339)),
                ("CONT", json!(continent)),
                ("MY_CONT", json!("AS")),
                ("APP_LOG73_DXCC_PFX", json!(prefix)),
                ("PFX", json!(pfx)),
            ])
        };
    let mut asian_contacts = vec![
        aadx_contact("JA1SAME", "20M", 339, "JA", "JA1", "JA1"),
        aadx_contact("HL1ABC", "160M", 137, "AS", "HL", "HL1"),
        aadx_contact("K1ABC", "80M", 291, "NA", "K", "K1"),
    ];
    let asian_totals = score_contacts(aadx, Value::Null, &mut asian_contacts);
    assert_eq!(asian_totals.qso_points, 9);
    assert_eq!(asian_totals.multipliers, 1);
    assert_eq!(asian_totals.score, 9);

    let mut non_asian_contacts = vec![
        contact(vec![
            ("CALL", json!("JA1ABC")),
            ("BAND", json!("160M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(339)),
            ("MY_DXCC", json!(291)),
            ("CONT", json!("AS")),
            ("MY_CONT", json!("NA")),
            ("PFX", json!("JA1")),
        ]),
        contact(vec![
            ("CALL", json!("HL1ABC")),
            ("BAND", json!("80M")),
            ("MODE", json!("CW")),
            ("DXCC", json!(137)),
            ("MY_DXCC", json!(291)),
            ("CONT", json!("AS")),
            ("MY_CONT", json!("NA")),
            ("PFX", json!("HL1")),
        ]),
    ];
    let non_asian_totals = score_contacts(aadx, Value::Null, &mut non_asian_contacts);
    assert_eq!(non_asian_totals.qso_points, 5);
    assert_eq!(non_asian_totals.multipliers, 2);
    assert_eq!(non_asian_totals.score, 10);
}

#[test]
fn new_dx_rules_score_home_and_foreign_variants() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let dx_contact = |call: &str,
                      band: &str,
                      mode: &str,
                      dxcc: i64,
                      my_dxcc: i64,
                      continent: &str,
                      my_continent: &str,
                      received: &str| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("DXCC", json!(dxcc)),
            ("MY_DXCC", json!(my_dxcc)),
            ("CONT", json!(continent)),
            ("MY_CONT", json!(my_continent)),
            ("SRX_STRING", json!(received)),
        ])
    };

    let ref_rules = store.get("REF-CW").expect("REF rules should load");
    let mut ref_contacts = vec![
        dx_contact("F1REF", "20M", "CW", 227, 227, "EU", "EU", "01"),
        dx_contact("DL1REF", "20M", "CW", 230, 227, "EU", "EU", "14"),
        dx_contact("K1REF", "20M", "CW", 291, 227, "NA", "EU", "8"),
        dx_contact("MM1REF/MM", "20M", "CW", 291, 227, "NA", "EU", "9"),
    ];
    let ref_totals = score_contacts(ref_rules, Value::Null, &mut ref_contacts);
    assert_eq!(ref_totals.qso_points, 12);
    assert_eq!(ref_totals.multipliers, 3);
    assert_eq!(ref_totals.score, 36);

    let ref_dx_rules = store.get("REF-CW (DX)").expect("REF DX rules should load");
    let mut ref_dx_contacts = vec![
        dx_contact("F1DX", "20M", "CW", 227, 291, "EU", "EU", "01"),
        dx_contact("TK1DX", "20M", "CW", 214, 291, "EU", "EU", "2A"),
        dx_contact("F2DX", "20M", "CW", 227, 291, "NA", "EU", "00"),
        dx_contact("K1DX", "20M", "CW", 291, 291, "NA", "EU", "8"),
    ];
    let ref_dx_totals = score_contacts(ref_dx_rules, Value::Null, &mut ref_dx_contacts);
    assert_eq!(ref_dx_totals.qso_points, 5);
    assert_eq!(ref_dx_totals.multipliers, 3);
    assert_eq!(ref_dx_totals.score, 15);

    let rdxc_rules = store.get("RDXC").expect("RDXC rules should load");
    let mut rdxc_contacts = vec![
        dx_contact("RA1RDX", "20M", "CW", 54, 54, "EU", "EU", "SP"),
        dx_contact("R9RDX", "20M", "CW", 15, 54, "AS", "EU", "AL"),
        dx_contact("DL1RDX", "20M", "CW", 230, 54, "EU", "EU", "001"),
        dx_contact("K1RDX", "20M", "CW", 291, 54, "NA", "EU", "002"),
        dx_contact("MM1RDX/MM", "20M", "CW", 291, 54, "NA", "EU", "003"),
    ];
    let rdxc_totals = score_contacts(rdxc_rules, Value::Null, &mut rdxc_contacts);
    assert_eq!(rdxc_totals.qso_points, 20);
    assert_eq!(rdxc_totals.multipliers, 6);
    assert_eq!(rdxc_totals.score, 120);

    let rdxc_dx_rules = store.get("RDXC (DX)").expect("RDXC DX rules should load");
    let mut rdxc_dx_contacts = vec![
        dx_contact("RA1DX", "20M", "CW", 54, 291, "EU", "NA", "SP"),
        dx_contact("R9DX", "20M", "CW", 15, 291, "AS", "NA", "AL"),
        dx_contact("K1DX", "20M", "CW", 291, 291, "NA", "NA", "001"),
        dx_contact("VE1DX", "20M", "CW", 1, 291, "NA", "NA", "002"),
        dx_contact("DL1DX", "20M", "CW", 230, 291, "EU", "NA", "003"),
    ];
    let rdxc_dx_totals = score_contacts(rdxc_dx_rules, Value::Null, &mut rdxc_dx_contacts);
    assert_eq!(rdxc_dx_totals.qso_points, 30);
    assert_eq!(rdxc_dx_totals.multipliers, 7);
    assert_eq!(rdxc_dx_totals.score, 210);

    let ari_rules = store.get("ARI-DX").expect("ARI rules should load");
    let mut ari_contacts = vec![
        dx_contact("I1ARI", "20M", "CW", 248, 248, "EU", "EU", "AL"),
        dx_contact("IS0ARI", "20M", "CW", 225, 248, "EU", "EU", "CA"),
        dx_contact("DL1ARI", "20M", "CW", 230, 248, "EU", "EU", "001"),
        dx_contact("K1ARI", "20M", "CW", 291, 248, "NA", "EU", "002"),
    ];
    let ari_totals = score_contacts(ari_rules, Value::Null, &mut ari_contacts);
    assert_eq!(ari_totals.qso_points, 24);
    assert_eq!(ari_totals.multipliers, 4);
    assert_eq!(ari_totals.score, 96);

    let ari_dx_rules = store.get("ARI-DX (DX)").expect("ARI DX rules should load");
    let mut ari_dx_contacts = vec![
        dx_contact("I1DX", "20M", "CW", 248, 291, "EU", "NA", "AL"),
        dx_contact("K1DX", "20M", "CW", 291, 291, "NA", "NA", "001"),
        dx_contact("VE1DX", "20M", "CW", 1, 291, "NA", "NA", "002"),
        dx_contact("DL1DX", "20M", "CW", 230, 291, "EU", "NA", "003"),
    ];
    let ari_dx_totals = score_contacts(ari_dx_rules, Value::Null, &mut ari_dx_contacts);
    assert_eq!(ari_dx_totals.qso_points, 14);
    assert_eq!(ari_dx_totals.multipliers, 1);
    assert_eq!(ari_dx_totals.score, 14);

    let euhfc_rules = store.get("EUHFC").expect("EUHFC rules should load");
    let mut euhfc_contacts = vec![
        dx_contact("DL1EU", "20M", "CW", 230, 227, "EU", "EU", "82"),
        dx_contact("F1EU", "20M", "SSB", 227, 227, "EU", "EU", "82"),
        dx_contact("G1EU", "20M", "CW", 223, 227, "EU", "EU", "17"),
        dx_contact("K1EU", "20M", "CW", 291, 227, "NA", "EU", "99"),
    ];
    let euhfc_totals = score_contacts(euhfc_rules, Value::Null, &mut euhfc_contacts);
    assert_eq!(euhfc_totals.qso_points, 3);
    assert_eq!(euhfc_totals.multipliers, 2);
    assert_eq!(euhfc_totals.score, 6);

    let lz_rules = store.get("LZDX").expect("LZDX rules should load");
    let mut lz_contacts = vec![
        dx_contact("LZ1LZ", "20M", "CW", 212, 212, "EU", "EU", "BU"),
        dx_contact("DL1LZ", "20M", "CW", 230, 212, "EU", "EU", "14"),
        dx_contact("K1LZ", "20M", "CW", 291, 212, "NA", "EU", "8"),
    ];
    let lz_totals = score_contacts(lz_rules, Value::Null, &mut lz_contacts);
    assert_eq!(lz_totals.qso_points, 14);
    assert_eq!(lz_totals.multipliers, 5);
    assert_eq!(lz_totals.score, 70);

    let lz_dx_rules = store.get("LZDX (DX)").expect("LZDX DX rules should load");
    let mut lz_dx_contacts = vec![
        dx_contact("LZ1DX", "20M", "CW", 212, 291, "EU", "NA", "BU"),
        dx_contact("K1DX", "20M", "CW", 291, 291, "NA", "NA", "8"),
        dx_contact("DL1DX", "20M", "CW", 230, 291, "EU", "NA", "14"),
    ];
    let lz_dx_totals = score_contacts(lz_dx_rules, Value::Null, &mut lz_dx_contacts);
    assert_eq!(lz_dx_totals.qso_points, 14);
    assert_eq!(lz_dx_totals.multipliers, 3);
    assert_eq!(lz_dx_totals.score, 42);
}

#[test]
fn rac_rules_score_official_stations_and_canadian_multipliers() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");

    let rac_contact = |id: i64, call: &str, band: &str, mode: &str, dxcc: i64, received: &str| {
        contact(vec![
            ("id", json!(id)),
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("DXCC", json!(dxcc)),
            ("MY_DXCC", json!(1)),
            ("RAC_SECT", json!(received)),
        ])
    };

    let canada_day = store
        .get("CANADA-DAY")
        .expect("Canada Day rules should load");
    let mut canada_day_contacts = vec![
        rac_contact(1, "VA3RAC", "20M", "CW", 1, "ON"),
        rac_contact(2, "VE1ABC", "20M", "CW", 1, "NS"),
        rac_contact(3, "K1ABC", "20M", "CW", 291, "001"),
        rac_contact(4, "VE1ABC", "20M", "SSB", 1, "NS"),
    ];
    let canada_day_totals = score_contacts(canada_day, Value::Null, &mut canada_day_contacts);
    assert_eq!(canada_day_totals.qso_points, 42);
    assert_eq!(canada_day_totals.multipliers, 3);
    assert_eq!(canada_day_totals.score, 126);

    let mut no_canadian_contacts = vec![rac_contact(5, "K1DX", "20M", "CW", 291, "001")];
    let no_canadian_totals = score_contacts(canada_day, Value::Null, &mut no_canadian_contacts);
    assert_eq!(no_canadian_totals.qso_points, 2);
    assert_eq!(no_canadian_totals.multipliers, 1);
    assert_eq!(no_canadian_totals.score, 2);

    let canada_winter = store
        .get("CANADA-WINTER")
        .expect("Canada Winter rules should load");
    let mut canada_winter_contacts = vec![
        rac_contact(6, "VE3WIN", "2M", "CW", 1, "ON"),
        rac_contact(7, "W1WIN", "2M", "CW", 291, "001"),
    ];
    let canada_winter_totals =
        score_contacts(canada_winter, Value::Null, &mut canada_winter_contacts);
    assert_eq!(canada_winter_totals.qso_points, 12);
    assert_eq!(canada_winter_totals.multipliers, 1);
    assert_eq!(canada_winter_totals.score, 12);

    let module = Arc::new(ContestScoringModule::new(canada_day.clone(), Value::Null));
    let tracker = IncrementalScoreTracker::new();
    let mut incremental_contacts = vec![rac_contact(8, "K1INC", "20M", "CW", 291, "001")];
    tracker.on_log_loaded(8, Arc::clone(&module), &mut incremental_contacts);
    let incremental_totals = tracker.totals(8).expect("incremental totals should exist");
    assert_eq!(incremental_totals.multipliers, 1);
    assert_eq!(incremental_totals.score, 2);
}

#[test]
fn new_state_qso_parties_score_cw_contacts_and_first_multipliers() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let cases = [
        ("LA-QSO-PARTY (In State)", "Louisiana Parishes", 4),
        ("MS-QSO-PARTY (In State)", "Mississippi Counties", 2),
        ("NM-QSO-PARTY (In State)", "New Mexico Counties", 2),
        ("MO-QSO-PARTY (In State)", "Missouri Counties", 2),
        ("GA-QSO-PARTY (In State)", "Georgia Counties", 2),
        ("ND-QSO-PARTY (In State)", "North Dakota Counties", 1),
        ("MI-QSO-PARTY (In State)", "Michigan Counties", 2),
        ("NE-QSO-PARTY (In State)", "Nebraska Counties", 3),
        ("FL-QSO-PARTY (In State)", "States", 2),
    ];

    for (contest_id, value_set, expected_points) in cases {
        let rules = store
            .get(contest_id)
            .expect("new contest rules should load");
        let location = rules.value_sets[value_set]
            .first()
            .expect("contest should have a representative multiplier value");
        let mut contacts = vec![contact(vec![
            ("CALL", json!("W1ABC")),
            ("BAND", json!(rules.bands.first().expect("contest band"))),
            ("MODE", json!("CW")),
            ("STX_STRING", json!(location)),
            ("SRX_STRING", json!(location)),
            ("DXCC", json!(230)),
        ])];
        let totals = score_contacts(rules, Value::Null, &mut contacts);
        assert_eq!(totals.qso_points, expected_points, "{contest_id}");
        assert!(totals.multipliers > 0, "{contest_id}");
        assert_eq!(
            totals.score,
            expected_points * totals.multipliers,
            "{contest_id}"
        );
    }
}

#[test]
fn newly_added_qso_parties_score_representative_contacts() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let cases = [
        ("7-QSO-PARTY (In State)", "7QP Counties", "CA", 3),
        ("7-QSO-PARTY", "7QP Counties", "AZAPH", 3),
        ("IN-QSO-PARTY (In State)", "Indiana Counties", "CA", 2),
        ("IN-QSO-PARTY", "Indiana Counties", "INADA", 2),
        ("DE-QSO-PARTY (In State)", "Delaware Counties", "CA", 2),
        ("DE-QSO-PARTY", "Delaware Counties", "KDE", 20),
        (
            "NEW-ENGLAND-QSO-PARTY (In State)",
            "New England Counties",
            "CTCAP",
            2,
        ),
        ("NEW-ENGLAND-QSO-PARTY", "New England Counties", "CTCAP", 2),
        ("AR-QSO-PARTY (In State)", "Arkansas Counties", "ARK", 1),
        ("AR-QSO-PARTY", "Arkansas Counties", "ARK", 1),
        ("KY-QSO-PARTY (In State)", "Kentucky Counties", "CA", 2),
        ("KY-QSO-PARTY", "Kentucky Counties", "ADA", 2),
        ("AL-QSO-PARTY (In State)", "Alabama Counties", "CA", 2),
        ("AL-QSO-PARTY", "Alabama Counties", "AUTA", 2),
    ];

    for (contest_id, county_set, received, expected_points) in cases {
        let rules = store
            .get(contest_id)
            .expect("new contest rules should load");
        let sent = if contest_id.ends_with("(In State)") {
            rules.value_sets[county_set]
                .first()
                .expect("contest should have a representative sent location")
                .clone()
        } else {
            "CA".to_string()
        };
        let mut contacts = vec![contact(vec![
            ("CALL", json!("W1ABC")),
            ("BAND", json!(rules.bands.first().expect("contest band"))),
            ("MODE", json!("CW")),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
            ("DXCC", json!(291)),
        ])];
        let totals = score_contacts(rules, Value::Null, &mut contacts);
        assert_eq!(totals.qso_points, expected_points, "{contest_id}");
        assert!(totals.multipliers > 0, "{contest_id}");
        assert_eq!(
            totals.score,
            expected_points * totals.multipliers,
            "{contest_id}"
        );
    }
}

#[test]
fn bundled_tn_qso_party_rules_score_bands_locations_and_bonus_station() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let in_state = store
        .get("TN-QSO-PARTY (In State)")
        .expect("in-state Tennessee rules should load");
    let outside = store
        .get("TN-QSO-PARTY")
        .expect("outside-Tennessee rules should load");

    let mut in_state_contacts = [
        ("K4TCG", "20m", "CW", "ANDE", "BEDF", 291),
        ("K4TCG", "20m", "SSB", "ANDE", "BEDF", 291),
        ("K1ABC", "20m", "CW", "ANDE", "NC", 291),
        ("VE3ABC", "20m", "CW", "ANDE", "ON", 1),
        ("DL1ABC", "20m", "CW", "ANDE", "DL", 230),
        ("KL7ABC", "20m", "CW", "ANDE", "AK", 6),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received, dxcc)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
            ("DXCC", json!(dxcc)),
        ])
    })
    .collect::<Vec<_>>();
    let in_state_totals = score_contacts(in_state, Value::Null, &mut in_state_contacts);
    assert_eq!(in_state_totals.qso_points, 18);
    assert_eq!(in_state_totals.multipliers, 5);
    assert_eq!(in_state_totals.bonus_points, 200);
    assert_eq!(in_state_totals.score, 290);

    let mut outside_contacts = [
        ("W4AAA", "20m", "CW", "GA", "ANDE"),
        ("W4AAA", "20m", "SSB", "GA", "ANDE"),
        ("W4BBB", "40m", "CW", "GA", "ANDE"),
        ("K4TCG", "20m", "CW", "GA", "BEDF"),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])
    })
    .collect::<Vec<_>>();
    let outside_totals = score_contacts(outside, Value::Null, &mut outside_contacts);
    assert_eq!(outside_totals.qso_points, 12);
    assert_eq!(outside_totals.multipliers, 3);
    assert_eq!(outside_totals.bonus_points, 100);
    assert_eq!(outside_totals.score, 136);
}

#[test]
fn bundled_ks_qso_party_rules_score_county_changes_and_bonus_station() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let in_state = store
        .get("KS-QSO-PARTY (In State)")
        .expect("in-state Kansas rules should load");
    let outside = store
        .get("KS-QSO-PARTY")
        .expect("outside-Kansas rules should load");

    let mut in_state_contacts = [
        ("K0MO", "20m", "CW", "ALL", "MO"),
        ("W0WYA", "20m", "CW", "ALL", "WYA"),
        ("W0ALL", "20m", "SSB", "ALL", "ALL"),
        ("K0MO", "20m", "CW", "WYA", "MO"),
        ("KS0KS", "40m", "SSB", "WYA", "DX"),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])
    })
    .collect::<Vec<_>>();

    let in_state_totals = score_contacts(in_state, Value::Null, &mut in_state_contacts);
    assert_eq!(in_state_totals.qso_points, 13);
    assert_eq!(in_state_totals.multipliers, 3);
    assert_eq!(in_state_totals.bonus_points, 100);
    assert_eq!(in_state_totals.score, 139);
    assert_eq!(
        contact_meta_value(&in_state_contacts[3], "dupe"),
        Some(&json!(false))
    );

    let mut outside_contacts = [
        ("W0ALL", "20m", "CW", "MO", "ALL"),
        ("W0WYA", "20m", "CW", "MO", "WYA"),
        ("W0ALL", "20m", "SSB", "MO", "ALL"),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])
    })
    .collect::<Vec<_>>();

    let outside_totals = score_contacts(outside, Value::Null, &mut outside_contacts);
    assert_eq!(outside_totals.qso_points, 8);
    assert_eq!(outside_totals.multipliers, 2);
    assert_eq!(outside_totals.score, 16);
}

#[test]
fn bundled_oh_qso_party_rules_score_modes_and_mobile_locations() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let in_state = store
        .get("OH-QSO-PARTY (In State)")
        .expect("in-state Ohio rules should load");
    let outside = store
        .get("OH-QSO-PARTY")
        .expect("outside-Ohio rules should load");

    let mut in_state_contacts = [
        ("K1AAA", "20m", "CW", "FRAN", "MD"),
        ("K1AAA", "20m", "CW", "FRAN", "MD"),
        ("K1AAA", "20m", "CW", "DELA", "MD"),
        ("K1BBB", "40m", "SSB", "DELA", "MD"),
        ("K8CCC", "20m", "CW", "DELA", "ADAM"),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])
    })
    .collect::<Vec<_>>();
    let in_state_totals = score_contacts(in_state, Value::Null, &mut in_state_contacts);
    assert_eq!(in_state_totals.qso_points, 7);
    assert_eq!(in_state_totals.multipliers, 3);
    assert_eq!(in_state_totals.score, 21);
    assert_eq!(
        contact_meta_value(&in_state_contacts[1], "dupe"),
        Some(&json!(true))
    );
    assert_eq!(
        contact_meta_value(&in_state_contacts[2], "dupe"),
        Some(&json!(false))
    );

    let mut outside_contacts = [
        ("K8AAA", "20m", "CW", "PA", "ADAM"),
        ("K8AAA", "20m", "CW", "WV", "ADAM"),
        ("K8BBB", "40m", "SSB", "WV", "ADAM"),
    ]
    .into_iter()
    .map(|(call, band, mode, sent, received)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!(mode)),
            ("STX_STRING", json!(sent)),
            ("SRX_STRING", json!(received)),
        ])
    })
    .collect::<Vec<_>>();
    let outside_totals = score_contacts(outside, Value::Null, &mut outside_contacts);
    assert_eq!(outside_totals.qso_points, 5);
    assert_eq!(outside_totals.multipliers, 2);
    assert_eq!(outside_totals.score, 10);
}

#[test]
fn duplicate_qsos_score_zero() {
    let rules = test_rules(
        fixed_points(2),
        vec!["CALL", "BAND", "MODE"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
        contact(vec![
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_count, 2);
    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.score, 2);
    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));
    assert_eq!(contact_meta_value(&contacts[1], "pts"), Some(&json!(0)));
}

#[test]
fn bonus_points_are_awarded_once_per_bonus_key() {
    let rules = test_rules(
        fixed_points(2),
        Vec::new(),
        vec![state_multiplier()],
        vec![bonus_station(350)],
        Vec::new(),
        Vec::new(),
    );
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("W4CAE")),
            ("BAND", json!("20m")),
            ("STATE", json!("SC")),
        ]),
        contact(vec![
            ("CALL", json!("W4CAE")),
            ("BAND", json!("20m")),
            ("STATE", json!("NC")),
        ]),
    ];

    let totals = score_contacts(&rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_points, 4);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.bonus_points, 350);
    assert_eq!(totals.score, 358);
    assert_eq!(contact_meta_value(&contacts[0], "bonus"), Some(&json!(350)));
    assert_eq!(contact_meta_value(&contacts[1], "bonus"), Some(&json!(0)));
}

#[test]
fn incremental_tracker_promotes_dupe_when_owner_is_deleted() {
    let rules = test_rules(
        fixed_points(2),
        vec!["CALL", "BAND", "MODE"],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let module = Arc::new(ContestScoringModule::new(rules, Value::Null));
    let tracker = IncrementalScoreTracker::new();
    let mut contacts = vec![
        contact(vec![
            ("id", json!(1)),
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
        contact(vec![
            ("id", json!(2)),
            ("CALL", json!("K1ABC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
        ]),
    ];

    tracker.on_log_loaded(1, Arc::clone(&module), &mut contacts);
    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));

    let deleted = contacts.remove(0);
    let changed = tracker.on_contact_deleted(1, module, &mut contacts, &deleted);

    assert_eq!(
        contact_meta_value(&contacts[0], "dupe"),
        Some(&json!(false))
    );
    assert_eq!(contact_meta_value(&contacts[0], "pts"), Some(&json!(2)));
    assert_eq!(changed.len(), 1);
    assert_eq!(contact_id_for(&changed[0]), Some(2));

    let totals = tracker.totals(1).expect("totals should exist");
    assert_eq!(totals.qso_count, 1);
    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.score, 2);
}

#[test]
fn incremental_tracker_reclaims_multipliers_after_owner_delete() {
    let rules = test_rules(
        fixed_points(1),
        vec!["CALL", "BAND", "MODE"],
        vec![state_multiplier()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let module = Arc::new(ContestScoringModule::new(rules, Value::Null));
    let tracker = IncrementalScoreTracker::new();
    let mut contacts = vec![
        contact(vec![
            ("id", json!(1)),
            ("CALL", json!("K1AAA")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("SC")),
        ]),
        contact(vec![
            ("id", json!(2)),
            ("CALL", json!("K1BBB")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("NC")),
        ]),
        contact(vec![
            ("id", json!(3)),
            ("CALL", json!("K1CCC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("SC")),
        ]),
    ];

    tracker.on_log_loaded(7, Arc::clone(&module), &mut contacts);
    assert_eq!(
        contact_meta_value(&contact_by_id(&contacts, 1), "mult"),
        Some(&json!(1))
    );
    assert_eq!(
        contact_meta_value(&contact_by_id(&contacts, 2), "mult"),
        Some(&json!(1))
    );
    assert_eq!(
        contact_meta_value(&contact_by_id(&contacts, 3), "mult"),
        Some(&json!(0))
    );

    let deleted = contacts.remove(0);
    let changed = tracker.on_contact_deleted(7, module, &mut contacts, &deleted);

    assert_eq!(
        contact_meta_value(&contact_by_id(&contacts, 3), "mult"),
        Some(&json!(1))
    );
    assert_eq!(changed.len(), 1);
    assert_eq!(contact_id_for(&changed[0]), Some(3));

    let totals = tracker.totals(7).expect("totals should exist");
    assert_eq!(totals.qso_count, 2);
    assert_eq!(totals.qso_points, 2);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 4);
}

#[test]
fn incremental_tracker_transfers_ownership_after_owner_edit_or_delete() {
    for edit in [false, true] {
        for duplicate in [false, true] {
            let rules = test_rules(
                fixed_points(2),
                vec!["CALL", "BAND", "MODE"],
                vec![state_multiplier()],
                vec![bonus_station(350)],
                Vec::new(),
                Vec::new(),
            );
            let module = Arc::new(ContestScoringModule::new(rules.clone(), Value::Null));
            let tracker = IncrementalScoreTracker::new();
            let mut contacts = vec![
                contact(vec![
                    ("id", json!(1)),
                    ("CALL", json!("W4CAE")),
                    ("BAND", json!("20m")),
                    ("MODE", json!("CW")),
                    ("STATE", json!("SC")),
                ]),
                contact(vec![
                    ("id", json!(2)),
                    ("CALL", json!("W4CAE")),
                    ("BAND", json!("20m")),
                    ("MODE", json!(if duplicate { "CW" } else { "SSB" })),
                    ("STATE", json!("SC")),
                ]),
            ];
            tracker.on_log_loaded(1, Arc::clone(&module), &mut contacts);
            assert_eq!(contact_meta_value(&contacts[0], "bonus"), Some(&json!(350)));
            assert_eq!(contact_meta_value(&contacts[1], "bonus"), Some(&json!(0)));
            assert_eq!(
                contact_meta_value(&contacts[1], "dupe"),
                Some(&json!(duplicate))
            );

            let changed = if edit {
                let previous = contacts[0].clone();
                crate::db::set_contact_adif(&mut contacts[0], "CALL", json!("K1ABC"));
                crate::db::set_contact_adif(&mut contacts[0], "STATE", json!("NC"));
                let committed = contacts[0].clone();
                tracker.on_contacts_upserted(
                    1,
                    module,
                    &mut contacts,
                    &[committed],
                    &[Some(previous)],
                )
            } else {
                let deleted = contacts.remove(0);
                tracker.on_contact_deleted(1, module, &mut contacts, &deleted)
            };

            assert_eq!(changed.len(), 1);
            assert_eq!(contact_id_for(&changed[0]), Some(2));
            let replacement = contact_by_id(&contacts, 2);
            assert_eq!(
                contact_meta_value(&replacement, "dupe"),
                Some(&json!(false))
            );
            assert_eq!(contact_meta_value(&replacement, "pts"), Some(&json!(2)));
            assert_eq!(contact_meta_value(&replacement, "mult"), Some(&json!(1)));
            assert_eq!(contact_meta_value(&replacement, "bonus"), Some(&json!(350)));

            let mut rescored = contacts.clone();
            let expected = score_contacts(&rules, Value::Null, &mut rescored);
            assert_eq!(contacts, rescored, "edit={edit}, duplicate={duplicate}");
            let actual = tracker.totals(1).expect("totals should exist");
            assert_eq!(actual.qso_count, expected.qso_count);
            assert_eq!(actual.qso_points, expected.qso_points);
            assert_eq!(actual.multipliers, expected.multipliers);
            assert_eq!(actual.bonus_points, expected.bonus_points);
            assert_eq!(actual.score, expected.score);
        }
    }
}

#[test]
fn incremental_tracker_recalculates_multiplier_count_bonus_after_delete() {
    let mut rules = test_rules(
        fixed_points(1),
        vec!["CALL", "BAND", "MODE"],
        vec![state_multiplier()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    rules
        .scoring
        .multiplier_count_bonus_points
        .push(MultiplierCountBonusRule {
            id: "state-sweep".to_string(),
            name: "State Sweep".to_string(),
            multiplier: "State".to_string(),
            thresholds: BTreeMap::from([(2, 250), (3, 500)]),
        });
    let module = Arc::new(ContestScoringModule::new(rules, Value::Null));
    let tracker = IncrementalScoreTracker::new();
    let mut contacts = vec![
        contact(vec![
            ("id", json!(1)),
            ("CALL", json!("K1AAA")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("SC")),
        ]),
        contact(vec![
            ("id", json!(2)),
            ("CALL", json!("K1BBB")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("NC")),
        ]),
        contact(vec![
            ("id", json!(3)),
            ("CALL", json!("K1CCC")),
            ("BAND", json!("20m")),
            ("MODE", json!("CW")),
            ("STATE", json!("GA")),
        ]),
    ];

    tracker.on_log_loaded(9, Arc::clone(&module), &mut contacts);
    let totals = tracker.totals(9).expect("totals should exist");
    assert_eq!(totals.bonus_points, 500);
    assert_eq!(totals.score, 509);

    let deleted = contacts.remove(2);
    tracker.on_contact_deleted(9, module, &mut contacts, &deleted);

    let totals = tracker.totals(9).expect("totals should exist");
    assert_eq!(totals.bonus_points, 250);
    assert_eq!(totals.score, 254);
}

#[test]
fn bundled_arrl_sweepstakes_scores_sections_once_and_dupes_calls_across_bands() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let rules = store
        .get("ARRL-SS-CW")
        .expect("ARRL Sweepstakes CW rules should load");
    let mut contacts = vec![
        contact(vec![
            ("CALL", json!("W1AW")),
            ("BAND", json!("20m")),
            ("ARRL_SECT", json!("CT")),
        ]),
        contact(vec![
            ("CALL", json!("W1AW")),
            ("BAND", json!("40m")),
            ("ARRL_SECT", json!("CT")),
        ]),
        contact(vec![
            ("CALL", json!("VE3ABC")),
            ("BAND", json!("20m")),
            ("ARRL_SECT", json!("ONE")),
        ]),
    ];

    let totals = score_contacts(rules, Value::Null, &mut contacts);

    assert_eq!(totals.qso_count, 3);
    assert_eq!(totals.qso_points, 4);
    assert_eq!(totals.multipliers, 2);
    assert_eq!(totals.score, 8);
    assert_eq!(contact_meta_value(&contacts[1], "dupe"), Some(&json!(true)));
}

#[test]
fn bundled_na_sprint_ssb_scores_na_and_dx_entries() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let north_america = store
        .get("NA-SPRINT-SSB (North America)")
        .expect("North America NA Sprint rules should load");
    let dx = store
        .get("NA-SPRINT-SSB (DX)")
        .expect("DX NA Sprint rules should load");

    let mut north_america_contacts = [
        ("DL1ABC", "20m", "DX"),
        ("VE3ABC", "40m", "ON"),
        ("XE1ABC", "80m", "XE"),
    ]
    .into_iter()
    .map(|(call, band, qth)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!("SSB")),
            ("STX_STRING", json!("MA")),
            ("SRX_STRING", json!(qth)),
        ])
    })
    .collect::<Vec<_>>();
    let north_america_totals =
        score_contacts(north_america, Value::Null, &mut north_america_contacts);
    assert_eq!(north_america_totals.qso_points, 3);
    assert_eq!(north_america_totals.multipliers, 2);
    assert_eq!(north_america_totals.score, 6);

    let mut dx_contacts = [("K1ABC", "20m", "MA"), ("VE3ABC", "40m", "ON")]
        .into_iter()
        .map(|(call, band, qth)| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("SSB")),
                ("STX_STRING", json!("DX")),
                ("SRX_STRING", json!(qth)),
            ])
        })
        .collect::<Vec<_>>();
    let dx_totals = score_contacts(dx, Value::Null, &mut dx_contacts);
    assert_eq!(dx_totals.qso_points, 2);
    assert_eq!(dx_totals.multipliers, 2);
    assert_eq!(dx_totals.score, 4);
}

#[test]
fn bundled_na_sprint_cw_scores_na_and_dx_entries() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let north_america = store
        .get("NA-SPRINT-CW (North America)")
        .expect("North America NA Sprint CW rules should load");
    let dx = store
        .get("NA-SPRINT-CW (DX)")
        .expect("DX NA Sprint CW rules should load");

    let mut north_america_contacts = [("DL1ABC", "20m", "DX"), ("VP9ABC", "40m", "VP9")]
        .into_iter()
        .map(|(call, band, qth)| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("MA")),
                ("SRX_STRING", json!(qth)),
            ])
        })
        .collect::<Vec<_>>();
    let north_america_totals =
        score_contacts(north_america, Value::Null, &mut north_america_contacts);
    assert_eq!(north_america_totals.qso_points, 2);
    assert_eq!(north_america_totals.multipliers, 1);
    assert_eq!(north_america_totals.score, 2);

    let mut dx_contacts = [("K1ABC", "20m", "MA"), ("DL1ABC", "40m", "DX")]
        .into_iter()
        .map(|(call, band, qth)| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("CW")),
                ("STX_STRING", json!("DX")),
                ("SRX_STRING", json!(qth)),
            ])
        })
        .collect::<Vec<_>>();
    let dx_totals = score_contacts(dx, Value::Null, &mut dx_contacts);
    assert_eq!(dx_totals.qso_points, 1);
    assert_eq!(dx_totals.multipliers, 1);
    assert_eq!(dx_totals.score, 1);
}

#[test]
fn bundled_arrl_dx_scores_wve_and_dx_entries_per_band() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let wve = store
        .get("ARRL-DX-CW")
        .expect("W/VE ARRL DX rules should load");
    let dx = store
        .get("ARRL-DX-CW (DX)")
        .expect("DX ARRL DX rules should load");

    let mut wve_contacts = [
        ("DL1ABC", "20m", 230, "KW"),
        ("DL1ABC", "40m", 230, "KW"),
        ("F1ABC", "20m", 227, "500"),
        ("VE3ABC", "20m", 1, "100"),
    ]
    .into_iter()
    .map(|(call, band, dxcc, power)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!("CW")),
            ("DXCC", json!(dxcc)),
            ("SRX_STRING", json!(power)),
        ])
    })
    .collect::<Vec<_>>();
    let wve_totals = score_contacts(wve, Value::Null, &mut wve_contacts);
    assert_eq!(wve_totals.qso_points, 9);
    assert_eq!(wve_totals.multipliers, 3);
    assert_eq!(wve_totals.score, 27);
    assert_eq!(contact_meta_value(&wve_contacts[3], "pts"), Some(&json!(0)));

    let mut single_band_contacts = [("DL1ABC", "20m", 230), ("F1ABC", "40m", 227)]
        .into_iter()
        .map(|(call, band, dxcc)| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("CW")),
                ("DXCC", json!(dxcc)),
                ("SRX_STRING", json!("KW")),
            ])
        })
        .collect::<Vec<_>>();
    let single_band_totals = score_contacts(
        wve,
        json!({ "CATEGORY-BAND": "20M" }),
        &mut single_band_contacts,
    );
    assert_eq!(single_band_totals.qso_points, 3);
    assert_eq!(single_band_totals.multipliers, 1);
    assert_eq!(single_band_totals.score, 3);

    let mut dx_contacts = [
        ("K1ABC", "20m", 291, "MA"),
        ("K1ABC", "40m", 291, "MA"),
        ("VE1ABC", "20m", 1, "LB"),
        ("KL7ABC", "20m", 6, "AK"),
    ]
    .into_iter()
    .map(|(call, band, dxcc, location)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!("CW")),
            ("DXCC", json!(dxcc)),
            ("SRX_STRING", json!(location)),
        ])
    })
    .collect::<Vec<_>>();
    let dx_totals = score_contacts(dx, Value::Null, &mut dx_contacts);
    assert_eq!(dx_totals.qso_points, 9);
    assert_eq!(dx_totals.multipliers, 3);
    assert_eq!(dx_totals.score, 27);
    assert_eq!(contact_meta_value(&dx_contacts[3], "pts"), Some(&json!(0)));
}

#[test]
fn bundled_naqp_scores_per_band_and_excludes_dx_entries() {
    let rules_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data/contest-rules");
    let store = ContestRulesStore::load_dirs([rules_dir.as_path()])
        .expect("bundled contest rules should load");
    let north_america = store
        .get("NAQP-CW (North America)")
        .expect("North America NAQP CW rules should load");
    let dx = store
        .get("NAQP-CW (DX)")
        .expect("DX NAQP CW rules should load");

    let mut north_america_contacts = [
        ("DL1ABC", "20m", "DX"),
        ("VE3ABC", "20m", "ON"),
        ("VE3ABC", "40m", "ON"),
        ("VE3ABC", "40m", "ON"),
    ]
    .into_iter()
    .map(|(call, band, qth)| {
        contact(vec![
            ("CALL", json!(call)),
            ("BAND", json!(band)),
            ("MODE", json!("CW")),
            ("SRX_STRING", json!(qth)),
        ])
    })
    .collect::<Vec<_>>();
    let north_america_totals =
        score_contacts(north_america, Value::Null, &mut north_america_contacts);
    assert_eq!(north_america_totals.qso_points, 3);
    assert_eq!(north_america_totals.multipliers, 2);
    assert_eq!(north_america_totals.score, 6);

    let mut dx_contacts = [("K1ABC", "20m", "MA"), ("DL1ABC", "40m", "DX")]
        .into_iter()
        .map(|(call, band, qth)| {
            contact(vec![
                ("CALL", json!(call)),
                ("BAND", json!(band)),
                ("MODE", json!("CW")),
                ("SRX_STRING", json!(qth)),
            ])
        })
        .collect::<Vec<_>>();
    let dx_totals = score_contacts(dx, Value::Null, &mut dx_contacts);
    assert_eq!(dx_totals.qso_points, 1);
    assert_eq!(dx_totals.multipliers, 1);
    assert_eq!(dx_totals.score, 1);
}

fn contact_by_id(contacts: &[Contact], id: i64) -> Contact {
    contacts
        .iter()
        .find(|contact| contact_id_for(contact) == Some(id))
        .cloned()
        .expect("contact id should exist")
}
