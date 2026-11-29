use crate::contest_rules::ContestRules;
use crate::db::{Contact, contact_adif_value, contact_id, contact_meta_value};
use crate::dxcc::callsign_prefix;
use serde_json::{Map, Value};

pub(crate) fn field_value(
    contact: &Map<String, Value>,
    rules: &ContestRules,
    field: &str,
) -> Option<String> {
    if field.eq_ignore_ascii_case("WAE_ELIGIBLE") {
        return Some(
            if wae_eligible(contact, rules) {
                "YES"
            } else {
                "NO"
            }
            .to_string(),
        );
    }
    if field.eq_ignore_ascii_case("WAE_MULTIPLIER") {
        return wae_multiplier(contact);
    }
    if field.eq_ignore_ascii_case("MODE_CLASS") {
        let mode = json_string(contact_adif_value(contact, "MODE"))?;
        return Some(match mode.trim().to_uppercase().as_str() {
            "CW" | "CW-R" => "CW".to_string(),
            "SSB" | "FM" | "AM" => "PHONE".to_string(),
            other => other.to_string(),
        });
    }
    if field.eq_ignore_ascii_case("WPX_PREFIX") {
        return contact_prefix(contact);
    }
    if field.eq_ignore_ascii_case("GRID_FIELD") {
        return json_string(contact_adif_value(contact, "GRIDSQUARE"))
            .map(|grid| grid.trim().to_uppercase())
            .filter(|grid| grid.chars().count() >= 2)
            .map(|grid| grid.chars().take(2).collect());
    }
    if field.eq_ignore_ascii_case("JARL_CALL_AREA") {
        return jarl_call_area(contact);
    }
    if field.eq_ignore_ascii_case("JARL_ENTITY") {
        let entity = json_string(contact_adif_value(contact, "DXCC"))
            .map(|value| value.trim().to_uppercase())
            .filter(|value| !value.is_empty());
        return jarl_call_area(contact)
            .is_none()
            .then_some(entity)
            .flatten();
    }
    if field.eq_ignore_ascii_case("DOK_AREA") {
        return json_string(contact_adif_value(contact, "SRX_STRING"))
            .or_else(|| json_string(contact_adif_value(contact, "SRX")))
            .and_then(|exchange| {
                exchange
                    .chars()
                    .find(|character| character.is_ascii_alphabetic())
                    .map(|character| character.to_ascii_uppercase().to_string())
            });
    }
    if field.eq_ignore_ascii_case("SAC_AREA") {
        return sac_area(contact);
    }
    json_string(contact_adif_value(contact, field))
        .or_else(|| json_string(contact_meta_value(contact, field)))
        .map(|value| normalized_field_value(field, &value))
        .filter(|value| !value.is_empty())
}

// WAE uses the CTY WAE entities, rather than geographical continent alone.
// In particular TA1 is European, while Russian areas 8/9/0 count as DX even
// when their physical location is in Europe.
pub(crate) fn wae_european_entity(contact: &Contact, station: bool) -> Option<String> {
    let (prefix_field, continent_field) = if station {
        ("APP_LOG73_MY_DXCC_PFX", "MY_CONT")
    } else {
        ("APP_LOG73_DXCC_PFX", "CONT")
    };
    let continent = json_string(contact_adif_value(contact, continent_field))?;
    if !continent.trim().eq_ignore_ascii_case("EU") {
        return None;
    }
    if matches!(
        wae_call_area(contact, station).as_deref(),
        Some("RA8" | "RA9" | "RA0")
    ) {
        return None;
    }
    let prefix = json_string(contact_adif_value(contact, prefix_field))?
        .trim()
        .to_uppercase();
    let canonical = match prefix.as_str() {
        "1A" => "1A0",
        "IT9" => "IT",
        "R1FJ" => "R1F",
        "UA" => "RA",
        "UA2" => "RA2",
        other => other,
    };
    const COUNTRIES: &[&str] = &[
        "1A0", "3A", "4O", "4U1I", "4U1V", "9A", "9H", "C3", "CT", "CU", "DL", "E7", "EA", "EA6",
        "EI", "ER", "ES", "EU", "F", "G", "GD", "GI", "GJ", "GM", "GM/S", "GU", "GW", "HA", "HB",
        "HB0", "HV", "I", "IS", "IT", "JW", "JW/B", "JX", "LA", "LX", "LY", "LZ", "OE", "OH",
        "OH0", "OJ0", "OK", "OM", "ON", "OY", "OZ", "PA", "R1F", "RA", "RA2", "S5", "SM", "SP",
        "SV", "SV/A", "SV5", "SV9", "T7", "TA1", "TF", "TK", "UR", "YL", "YO", "YU", "Z6", "Z3",
        "ZA", "ZB",
    ];
    COUNTRIES
        .contains(&canonical)
        .then(|| canonical.to_string())
}

pub(crate) fn wae_call_area(contact: &Contact, station: bool) -> Option<String> {
    let (call_field, dxcc_field) = if station {
        ("STATION_CALLSIGN", "MY_DXCC")
    } else {
        ("CALL", "DXCC")
    };
    let callsign = json_string(contact_adif_value(contact, call_field))?;
    let prefix = callsign_prefix(&callsign)?;
    let area = prefix.chars().rev().find(char::is_ascii_digit)?;
    let dxcc: u16 = json_string(contact_adif_value(contact, dxcc_field))?
        .trim()
        .parse()
        .ok()?;
    let country = match dxcc {
        291 => "W",
        1 => "VE",
        150 => "VK",
        170 => "ZL",
        462 => "ZS",
        339 => "JA",
        318 => "BY",
        108 => "PY",
        15 | 54 if matches!(area, '8' | '9' | '0') => "RA",
        _ => return None,
    };
    Some(format!("{country}{area}"))
}

pub(crate) fn wae_side(contact: &Contact, station: bool) -> Option<&'static str> {
    let dxcc_field = if station { "MY_DXCC" } else { "DXCC" };
    let dxcc = json_string(contact_adif_value(contact, dxcc_field))?
        .trim()
        .parse::<u16>()
        .ok()?;
    if dxcc == 0 {
        return None;
    }
    Some(if wae_european_entity(contact, station).is_some() {
        "EU"
    } else {
        "DX"
    })
}

pub(crate) fn wae_multiplier(contact: &Contact) -> Option<String> {
    wae_side(contact, false)?;
    wae_european_entity(contact, false)
        .or_else(|| wae_call_area(contact, false))
        .or_else(|| {
            json_string(contact_adif_value(contact, "DXCC"))
                .map(|dxcc| format!("DXCC{}", dxcc.trim()))
        })
}

pub(crate) fn wae_eligible(contact: &Contact, rules: &ContestRules) -> bool {
    let mode = json_string(contact_adif_value(contact, "MODE"))
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    let mode = if mode == "CW-R" { "CW" } else { mode.as_str() };
    if !rules
        .modes
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(mode))
    {
        return false;
    }
    let band = json_string(contact_adif_value(contact, "BAND")).unwrap_or_default();
    if !rules
        .bands
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(band.trim()))
    {
        return false;
    }
    match (wae_side(contact, true), wae_side(contact, false)) {
        (Some(station), Some(remote)) => mode == "RTTY" || station != remote,
        _ => false,
    }
}

pub(crate) fn contact_prefix(contact: &Contact) -> Option<String> {
    json_string(contact_adif_value(contact, "PFX"))
        .map(|prefix| prefix.trim().to_uppercase())
        .filter(|prefix| !prefix.is_empty())
        .or_else(|| {
            json_string(contact_adif_value(contact, "CALL"))
                .and_then(|callsign| callsign_prefix(&callsign))
        })
}

pub(crate) fn jarl_call_area(contact: &Contact) -> Option<String> {
    let callsign = json_string(contact_adif_value(contact, "CALL"))?;
    let prefix = callsign_prefix(&callsign)?;
    let area = prefix
        .chars()
        .rev()
        .find(|character| character.is_ascii_digit())
        .unwrap_or('0');
    let dxcc = json_string(contact_adif_value(contact, "DXCC"))
        .and_then(|value| value.trim().parse::<u16>().ok());

    match dxcc {
        Some(339) if !prefix.starts_with("JD1") => Some(format!("JA{area}")),
        Some(291) if is_jarl_us_mainland_prefix(&prefix) => Some(format!("W{area}")),
        Some(1) if is_jarl_canadian_prefix(&prefix) => Some(format!("VE{area}")),
        Some(150) if is_jarl_australian_prefix(&prefix) => Some(format!("VK{area}")),
        Some(_) => None,
        None if is_jarl_japanese_prefix(&prefix) && !prefix.starts_with("JD1") => {
            Some(format!("JA{area}"))
        }
        None if is_jarl_us_mainland_prefix(&prefix) => Some(format!("W{area}")),
        None if is_jarl_canadian_prefix(&prefix) => Some(format!("VE{area}")),
        None if is_jarl_australian_prefix(&prefix) => Some(format!("VK{area}")),
        None => None,
    }
}

pub(crate) fn is_jarl_japanese_prefix(prefix: &str) -> bool {
    matches!(
        prefix.get(..2),
        Some(
            "JA" | "JE"
                | "JF"
                | "JG"
                | "JH"
                | "JI"
                | "JJ"
                | "JK"
                | "JL"
                | "JM"
                | "JN"
                | "JO"
                | "JP"
                | "JQ"
                | "JR"
                | "JS"
                | "7J"
                | "7K"
                | "7L"
                | "7M"
                | "8J"
        )
    )
}

pub(crate) fn is_jarl_us_mainland_prefix(prefix: &str) -> bool {
    matches!(prefix.chars().next(), Some('K' | 'N' | 'W'))
        || (prefix.starts_with('A')
            && prefix
                .chars()
                .nth(1)
                .is_some_and(|character| ('A'..='L').contains(&character)))
}

pub(crate) fn is_jarl_canadian_prefix(prefix: &str) -> bool {
    prefix.starts_with("VA")
        || prefix.starts_with("VE")
        || prefix.starts_with("VO")
        || prefix.starts_with("VY")
        || prefix.starts_with("CY")
}

pub(crate) fn is_jarl_australian_prefix(prefix: &str) -> bool {
    prefix.starts_with("AX") || prefix.starts_with("VI") || prefix.starts_with("VK")
}

pub(crate) fn sac_area(contact: &Contact) -> Option<String> {
    let dxcc = json_string(contact_adif_value(contact, "DXCC"))?
        .parse::<u16>()
        .ok()?;
    let country = match dxcc {
        259 => "JW",
        118 => "JX",
        266 => "LA",
        224 => "OH",
        237 => "OX",
        222 => "OY",
        221 => "OZ",
        284 => "SM",
        242 => "TF",
        _ => return None,
    };
    let area = contact_prefix(contact)
        .and_then(|prefix| prefix.chars().find(|character| character.is_ascii_digit()))
        .unwrap_or('0');
    Some(format!("{country}{area}"))
}

pub(crate) fn contact_in_category_band(
    rules: &ContestRules,
    contest_params: &Value,
    contact: &Contact,
) -> bool {
    let Some(param_name) = rules
        .scoring
        .qso_points
        .as_ref()
        .and_then(|qso_points| qso_points.category_band_param.as_deref())
    else {
        return true;
    };
    let Some(category_band) = contest_params
        .as_object()
        .and_then(|params| params.get(param_name))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return true;
    };
    if category_band.eq_ignore_ascii_case("ALL") {
        return true;
    }
    let Some(contact_band) = field_value(contact, rules, "BAND") else {
        return false;
    };
    category_band.eq_ignore_ascii_case(&contact_band)
}

pub(crate) fn normalized_field_value(field: &str, value: &str) -> String {
    let normalized = value.trim().to_uppercase();
    if field.eq_ignore_ascii_case("CALL") {
        return normalized_callsign(&normalized);
    }
    normalized
}

pub(crate) fn normalized_callsign(callsign: &str) -> String {
    crate::callsign::dupe_identity(callsign)
}

pub(crate) fn scored_i64(contact: &Contact, field: &str) -> i64 {
    contact_meta_value(contact, field)
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

pub(crate) fn contact_id_for(contact: &Contact) -> Option<i64> {
    contact_id(contact)
}

#[allow(dead_code)]
pub(crate) fn contact_score_order(contact: &Contact) -> (i64, i64) {
    (
        contact_adif_value(contact, "QSO_DATE_TIME_ON")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        contact_id_for(contact).unwrap_or(0),
    )
}

pub(crate) fn json_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}
