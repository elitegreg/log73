use super::rules::{contact_id_for, contact_in_category_band, field_value, json_string};
use crate::contest_rules::{ContestRules, MultiplierRule, QsoPoints, ScoringCondition};
use crate::db::{Contact, contact_adif_value, contact_meta_value, set_contact_meta};
use crate::grid_distance::grid_distance_kilometers;
use crate::qso_time::parse_utc_minute;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ScoringModules {
    modules: Arc<Mutex<HashMap<String, Arc<ContestScoringModule>>>>,
}

impl ScoringModules {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, rules: &ContestRules, contest_params: Value) -> Arc<ContestScoringModule> {
        let cache_key = scoring_module_key(&rules.id, &contest_params);
        let mut modules = self.modules.lock().expect("scoring modules mutex poisoned");
        if let Some(module) = modules.get(&cache_key) {
            return Arc::clone(module);
        }

        let module = Arc::new(ContestScoringModule::new(rules.clone(), contest_params));
        modules.insert(cache_key, Arc::clone(&module));
        module
    }
}

fn scoring_module_key(contest_id: &str, contest_params: &Value) -> String {
    format!(
        "{}:{}",
        contest_id,
        serde_json::to_string(contest_params).unwrap_or_default()
    )
}

pub struct ContestScoringModule {
    rules: ContestRules,
    #[allow(dead_code)]
    contest_params: Value,
    score_factor: i64,
}

#[derive(Debug, Clone, Default)]
pub struct ScoreTotals {
    pub qso_count: usize,
    pub qso_points: i64,
    pub multipliers: i64,
    pub bonus_points: i64,
    pub score: i64,
}

#[derive(Clone, Default)]
pub struct ContestScorer {
    module: Arc<ContestScoringModule>,
    dupe_keys: HashMap<String, usize>,
    raw_multiplier_count: i64,
    multiplier_keys: HashSet<String>,
    multiplier_counts: HashMap<String, usize>,
    bonus_keys: HashSet<String>,
    qso_count_bonus_counts: HashMap<String, usize>,
    direct_bonus_points: i64,
    totals: ScoreTotals,
}

#[derive(Clone)]
pub(crate) struct MultiplierCandidate {
    pub(crate) id: String,
    pub(crate) cap_group: Option<String>,
    pub(crate) key: String,
    pub(crate) max_count: Option<usize>,
}

impl ContestScoringModule {
    pub(crate) fn new(rules: ContestRules, contest_params: Value) -> Self {
        let score_factor = score_factor_for(&rules, &contest_params);
        Self {
            rules,
            contest_params,
            score_factor,
        }
    }

    pub fn scorer(self: &Arc<Self>) -> ContestScorer {
        ContestScorer {
            module: Arc::clone(self),
            ..ContestScorer::default()
        }
    }

    pub fn has_multipliers(&self) -> bool {
        !self.rules.scoring.multipliers.is_empty()
    }

    pub(crate) fn minimum_multiplier_count(&self) -> i64 {
        self.rules.scoring.minimum_multiplier_count
    }

    pub(crate) fn requires_full_rescore(&self) -> bool {
        if self
            .rules
            .scoring
            .qso_points
            .as_ref()
            .is_some_and(|points| points.new_multiplier_only_when.is_some())
        {
            return true;
        }
        self.rules
            .scoring
            .multipliers
            .iter()
            .any(|multiplier| multiplier.max_count.is_some())
    }

    pub(crate) fn points_after_multipliers(
        &self,
        contact: &Contact,
        points: i64,
        mults: i64,
    ) -> i64 {
        if mults == 0
            && self
                .rules
                .scoring
                .qso_points
                .as_ref()
                .and_then(|rule| rule.new_multiplier_only_when.as_ref())
                .is_some_and(|condition| condition_matches(condition, contact, &self.rules))
        {
            0
        } else {
            points
        }
    }

    pub(crate) fn scoring_order(&self, contacts: &[Contact]) -> Vec<usize> {
        let mut order = (0..contacts.len()).collect::<Vec<_>>();
        if self
            .rules
            .scoring
            .qso_points
            .as_ref()
            .is_some_and(|rule| rule.new_multiplier_only_when.is_some())
        {
            order.sort_by_key(|index| {
                (
                    contact_adif_value(&contacts[*index], "QSO_DATE_TIME_ON")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    contact_id_for(&contacts[*index]).unwrap_or(0),
                    *index,
                )
            });
        }
        order
    }

    pub fn score_factor(&self) -> i64 {
        self.score_factor
    }

    pub fn dupe_key_for(&self, contact: &Contact) -> Option<String> {
        if self.rules.scoring.dupe_key.is_empty() {
            return None;
        }
        Some(dupe_scoring_key(
            contact,
            &self.rules,
            &self.rules.scoring.dupe_key,
        ))
    }

    pub fn qso_points_for(&self, contact: &Contact) -> i64 {
        if !contact_in_category_band(&self.rules, &self.contest_params, contact) {
            return 0;
        }
        let Some(qso_points) = &self.rules.scoring.qso_points else {
            return 0;
        };

        score_qso_points(qso_points, contact, &self.rules).unwrap_or(0)
    }

    pub fn multiplier_keys_for(&self, contact: &Contact) -> Vec<String> {
        self.multiplier_candidates_for(contact)
            .into_iter()
            .map(|candidate| candidate.key)
            .collect()
    }

    pub(crate) fn multiplier_candidates_for(&self, contact: &Contact) -> Vec<MultiplierCandidate> {
        if !contact_in_category_band(&self.rules, &self.contest_params, contact) {
            return Vec::new();
        }
        self.rules
            .scoring
            .multipliers
            .iter()
            .filter(|multiplier| multiplier_matches(multiplier, contact, &self.rules))
            .map(|multiplier| {
                let key = multiplier
                    .fixed_key
                    .clone()
                    .unwrap_or_else(|| scoring_key(contact, &self.rules, &multiplier.key));
                MultiplierCandidate {
                    id: multiplier.id.clone(),
                    cap_group: multiplier.cap_group.clone(),
                    key: format!("{}:{}", multiplier.name.to_uppercase(), key),
                    max_count: multiplier.max_count,
                }
            })
            .collect()
    }

    pub fn bonus_keys_for(&self, contact: &Contact) -> Vec<(String, i64)> {
        let mut keys = Vec::new();
        for bonus in &self.rules.scoring.bonus_points {
            let Some(value) = field_value(contact, &self.rules, &bonus.field) else {
                continue;
            };
            let Some(points) = bonus.values.get(&value) else {
                continue;
            };

            keys.push((
                format!(
                    "{}:{}",
                    bonus.name.to_uppercase(),
                    scoring_key(contact, &self.rules, &bonus.key)
                ),
                *points,
            ));
        }
        keys
    }

    pub(crate) fn qso_count_bonus_keys_for(&self, contact: &Contact) -> Vec<String> {
        self.rules
            .scoring
            .qso_count_bonus_points
            .iter()
            .filter(|bonus| {
                let Some(param) = &bonus.param else {
                    return true;
                };
                let selected = self
                    .contest_params
                    .as_object()
                    .and_then(|params| {
                        params
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(param))
                    })
                    .and_then(|(_, value)| value.as_str())
                    .map(str::trim);
                let Some(selected) = selected else {
                    return false;
                };
                bonus.values.is_empty()
                    || bonus
                        .values
                        .iter()
                        .any(|value| value.eq_ignore_ascii_case(selected))
            })
            .filter_map(|bonus| {
                field_value(contact, &self.rules, &bonus.field)
                    .map(|value| format!("{}:{value}", bonus.id))
            })
            .collect()
    }

    pub(crate) fn multiplier_count_bonus_points<'a, I>(&self, multiplier_keys: I) -> i64
    where
        I: IntoIterator<Item = &'a String>,
    {
        let multiplier_keys = multiplier_keys.into_iter().collect::<Vec<_>>();
        self.rules
            .scoring
            .multiplier_count_bonus_points
            .iter()
            .map(|bonus| {
                let prefix = format!("{}:", bonus.multiplier.trim().to_uppercase());
                let count = multiplier_keys
                    .iter()
                    .filter(|key| key.starts_with(&prefix))
                    .count();
                bonus
                    .thresholds
                    .iter()
                    .rfind(|(threshold, _)| **threshold <= count)
                    .map(|(_, points)| *points)
                    .unwrap_or(0)
            })
            .sum()
    }

    pub(crate) fn qso_count_bonus_points(&self, counts: &HashMap<String, usize>) -> i64 {
        self.rules
            .scoring
            .qso_count_bonus_points
            .iter()
            .map(|bonus| {
                let prefix = format!("{}:", bonus.id);
                counts
                    .iter()
                    .filter(|(key, _)| key.starts_with(&prefix))
                    .map(|(_, count)| {
                        bonus
                            .thresholds
                            .iter()
                            .rfind(|(threshold, _)| **threshold <= *count)
                            .map(|(_, points)| *points)
                            .unwrap_or(0)
                    })
                    .sum::<i64>()
            })
            .sum()
    }
}

impl Default for ContestScoringModule {
    fn default() -> Self {
        Self {
            rules: ContestRules::default(),
            contest_params: Value::Null,
            score_factor: 1,
        }
    }
}

impl ContestScorer {
    pub fn reset(&mut self) {
        self.dupe_keys.clear();
        self.raw_multiplier_count = 0;
        self.multiplier_keys.clear();
        self.multiplier_counts.clear();
        self.bonus_keys.clear();
        self.qso_count_bonus_counts.clear();
        self.direct_bonus_points = 0;
        self.totals = ScoreTotals::default();
    }

    pub fn add_qso(&mut self, contact: &mut Contact) -> ScoreTotals {
        self.totals.qso_count += 1;

        let is_dupe = self.is_dupe(contact);
        let (points, mults, bonus) = if is_dupe {
            (0, 0, 0)
        } else {
            (
                self.qso_points(contact),
                self.multipliers(contact),
                self.bonus_points(contact),
            )
        };

        let points = self.module.points_after_multipliers(contact, points, mults);
        self.totals.qso_points += points;
        self.raw_multiplier_count += mults;
        self.direct_bonus_points += bonus;
        if !is_dupe && points > 0 {
            for key in self.module.qso_count_bonus_keys_for(contact) {
                *self.qso_count_bonus_counts.entry(key).or_default() += 1;
            }
        }
        self.recalculate_score();

        set_contact_meta(contact, "pts", Value::Number(points.into()));
        set_contact_meta(contact, "mult", Value::Number(mults.into()));
        set_contact_meta(contact, "bonus", Value::Number(bonus.into()));
        set_contact_meta(contact, "dupe", Value::Bool(is_dupe));

        self.totals.clone()
    }

    #[allow(dead_code)]
    pub fn totals(&self) -> ScoreTotals {
        self.totals.clone()
    }

    pub fn dupe_key(&self, contact: &Contact) -> Option<String> {
        self.module.dupe_key_for(contact)
    }

    fn recalculate_score(&mut self) {
        let multiplier_factor = if self.module.has_multipliers() {
            self.raw_multiplier_count
                .max(self.module.minimum_multiplier_count())
        } else {
            1
        };
        self.totals.multipliers = if self.module.has_multipliers() {
            multiplier_factor
        } else {
            0
        };
        self.totals.bonus_points = self.direct_bonus_points
            + self
                .module
                .multiplier_count_bonus_points(self.multiplier_keys.iter())
            + self
                .module
                .qso_count_bonus_points(&self.qso_count_bonus_counts);
        self.totals.score = self.totals.qso_points * multiplier_factor * self.module.score_factor()
            + self.totals.bonus_points;
    }

    fn is_dupe(&mut self, contact: &Contact) -> bool {
        let Some(key) = self.dupe_key(contact) else {
            return false;
        };

        let count = self.dupe_keys.entry(key).or_insert(0);
        let is_dupe = *count > 0;
        *count += 1;
        is_dupe
    }

    fn qso_points(&self, contact: &Contact) -> i64 {
        self.module.qso_points_for(contact)
    }

    fn multipliers(&mut self, contact: &Contact) -> i64 {
        self.module
            .multiplier_candidates_for(contact)
            .into_iter()
            .filter(|candidate| {
                if self.multiplier_keys.contains(&candidate.key)
                    || candidate.max_count.is_some_and(|maximum| {
                        self.multiplier_counts
                            .get(candidate.cap_group.as_ref().unwrap_or(&candidate.id))
                            .copied()
                            .unwrap_or(0)
                            >= maximum
                    })
                {
                    return false;
                }
                self.multiplier_keys.insert(candidate.key.clone());
                *self
                    .multiplier_counts
                    .entry(candidate.cap_group.clone().unwrap_or(candidate.id.clone()))
                    .or_default() += 1;
                true
            })
            .count() as i64
    }

    fn bonus_points(&mut self, contact: &Contact) -> i64 {
        self.module
            .bonus_keys_for(contact)
            .into_iter()
            .filter_map(|(key, points)| self.bonus_keys.insert(key).then_some(points))
            .sum()
    }
}

#[allow(dead_code)]
pub fn score_contacts(
    rules: &ContestRules,
    contest_params: Value,
    contacts: &mut [Contact],
) -> ScoreTotals {
    let module = Arc::new(ContestScoringModule::new(rules.clone(), contest_params));
    let mut scorer = module.scorer();
    scorer.reset();
    for index in module.scoring_order(contacts) {
        scorer.add_qso(&mut contacts[index]);
    }
    scorer.totals()
}

fn score_factor_for(rules: &ContestRules, contest_params: &Value) -> i64 {
    rules
        .scoring
        .param_multipliers
        .iter()
        .map(|multiplier| {
            let selected = contest_params
                .as_object()
                .and_then(|params| {
                    params
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(&multiplier.param))
                })
                .and_then(|(_, value)| value.as_str())
                .map(str::trim);
            let Some(selected) = selected else {
                return 1;
            };
            multiplier
                .values
                .iter()
                .find(|(value, _)| value.eq_ignore_ascii_case(selected))
                .map(|(_, factor)| *factor)
                .unwrap_or(1)
        })
        .product()
}

fn scoring_key(contact: &Contact, rules: &ContestRules, fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| field_value(contact, rules, field).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("|")
}

fn dupe_scoring_key(contact: &Contact, rules: &ContestRules, fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| {
            if field.eq_ignore_ascii_case("MODE") {
                dupe_mode_class(contact, rules).unwrap_or_default()
            } else {
                field_value(contact, rules, field).unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn dupe_mode_class(contact: &Contact, rules: &ContestRules) -> Option<String> {
    let mode = field_value(contact, rules, "MODE")?;
    Some(match mode.as_str() {
        "CW" | "CW-R" => "CW".to_string(),
        "SSB" => "SSB".to_string(),
        "FM" => "FM".to_string(),
        _ => "DATA".to_string(),
    })
}

fn score_qso_points(
    qso_points: &QsoPoints,
    contact: &Contact,
    rules: &ContestRules,
) -> Option<i64> {
    let base_points = if let Some(grid_distance) = &qso_points.grid_distance {
        let station_grid = field_value(contact, rules, &grid_distance.station_grid_field)?;
        let contact_grid = field_value(contact, rules, &grid_distance.contact_grid_field)?;
        let distance = grid_distance_kilometers(&station_grid, &contact_grid)?;
        let distance_points = (distance / grid_distance.kilometers_per_point as f64).ceil() as i64;
        Some(grid_distance.base_points + distance_points.max(grid_distance.minimum_distance_points))
    } else if let Some(geography) = &qso_points.geography {
        let band = field_value(contact, rules, "BAND");
        let Some(country) = field_value(contact, rules, &geography.country_field) else {
            return Some(
                geography.unresolved.for_band(band.as_deref())
                    + time_bonus_points(qso_points, contact),
            );
        };
        let Some(station_country) = field_value(contact, rules, &geography.station_country_field)
        else {
            return Some(
                geography.unresolved.for_band(band.as_deref())
                    + time_bonus_points(qso_points, contact),
            );
        };
        let Some(continent) = field_value(contact, rules, &geography.continent_field) else {
            return Some(
                geography.unresolved.for_band(band.as_deref())
                    + time_bonus_points(qso_points, contact),
            );
        };
        let Some(station_continent) =
            field_value(contact, rules, &geography.station_continent_field)
        else {
            return Some(
                geography.unresolved.for_band(band.as_deref())
                    + time_bonus_points(qso_points, contact),
            );
        };

        if country == station_country {
            Some(geography.same_country.for_band(band.as_deref()))
        } else if continent != station_continent {
            Some(geography.different_continent.for_band(band.as_deref()))
        } else if continent == "NA" {
            Some(
                geography
                    .different_country_north_america
                    .for_band(band.as_deref()),
            )
        } else {
            Some(
                geography
                    .different_country_same_continent
                    .for_band(band.as_deref()),
            )
        }
    } else if let Some(points) = qso_points.points {
        Some(points)
    } else {
        qso_points.rules.iter().find_map(|rule| {
            let matches = rule
                .when
                .as_ref()
                .map(|condition| condition_matches(condition, contact, rules))
                .unwrap_or(true)
                && rule
                    .when_all
                    .iter()
                    .all(|condition| condition_matches(condition, contact, rules));
            matches.then_some(rule.points)
        })
    }?;

    Some(base_points + time_bonus_points(qso_points, contact))
}

fn time_bonus_points(qso_points: &QsoPoints, contact: &Contact) -> i64 {
    let Some(timestamp) = contact_adif_value(contact, "QSO_DATE_TIME_ON").and_then(Value::as_i64)
    else {
        return 0;
    };
    let minute = (timestamp.rem_euclid(24 * 60 * 60) / 60) as u16;

    qso_points
        .time_bonus_points
        .iter()
        .filter_map(|rule| {
            let start = parse_utc_minute(&rule.start_utc)?;
            let end = parse_utc_minute(&rule.end_utc)?;
            let matches = if start == end {
                true
            } else if start < end {
                minute >= start && minute < end
            } else {
                minute >= start || minute < end
            };
            matches.then_some(rule.points)
        })
        .sum()
}

fn condition_matches(
    condition: &ScoringCondition,
    contact: &Contact,
    rules: &ContestRules,
) -> bool {
    let Some(value) = field_value(contact, rules, &condition.field) else {
        return false;
    };
    if let Some(other_field) = &condition.matches_field {
        let Some(other_value) = field_value(contact, rules, other_field) else {
            return false;
        };
        if !value.eq_ignore_ascii_case(&other_value) {
            return false;
        }
    }
    if let Some(other_field) = &condition.not_matches_field {
        let Some(other_value) = field_value(contact, rules, other_field) else {
            return false;
        };
        if value.eq_ignore_ascii_case(&other_value) {
            return false;
        }
    }
    let suffix_value = json_string(contact_adif_value(contact, &condition.field))
        .or_else(|| json_string(contact_meta_value(contact, &condition.field)))
        .map(|value| value.trim().to_uppercase())
        .unwrap_or_else(|| value.clone());

    let valid_values = condition
        .values
        .iter()
        .map(|value| value.to_uppercase())
        .collect::<HashSet<_>>();

    let excluded_values = condition
        .exclude_values
        .iter()
        .map(|value| value.to_uppercase())
        .collect::<HashSet<_>>();
    let suffixes_match = condition.suffixes.is_empty()
        || condition
            .suffixes
            .iter()
            .any(|suffix| suffix_value.ends_with(&suffix.trim().to_uppercase()));
    let excluded_suffix_matches = condition
        .exclude_suffixes
        .iter()
        .any(|suffix| suffix_value.ends_with(&suffix.trim().to_uppercase()));

    (valid_values.is_empty() || valid_values.contains(&value))
        && !excluded_values.contains(&value)
        && suffixes_match
        && !excluded_suffix_matches
}

fn multiplier_matches(
    multiplier: &MultiplierRule,
    contact: &Contact,
    rules: &ContestRules,
) -> bool {
    let call = json_string(contact_adif_value(contact, "CALL"))
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    if multiplier
        .exclude_call_suffixes
        .iter()
        .any(|suffix| call.ends_with(&suffix.trim().to_uppercase()))
    {
        return false;
    }
    if multiplier
        .when
        .as_ref()
        .is_some_and(|condition| !condition_matches(condition, contact, rules))
    {
        return false;
    }
    if !multiplier
        .when_all
        .iter()
        .all(|condition| condition_matches(condition, contact, rules))
    {
        return false;
    }
    let Some(value) = field_value(contact, rules, &multiplier.field) else {
        return false;
    };
    if multiplier
        .exclude_values
        .iter()
        .any(|excluded| excluded.eq_ignore_ascii_case(&value))
    {
        return false;
    }

    multiplier.values.is_empty()
        || multiplier
            .values
            .iter()
            .any(|valid_value| valid_value.eq_ignore_ascii_case(&value))
}
