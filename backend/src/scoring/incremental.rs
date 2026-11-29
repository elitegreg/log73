use super::engine::{ContestScoringModule, ScoreTotals};
use super::rules::{contact_id_for, scored_i64};
use crate::db::{Contact, contact_meta_value, set_contact_meta};
use crate::log_cache::LogCacheProcessor;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct IncrementalScoreTracker {
    logs: Arc<Mutex<HashMap<i64, IncrementalLogState>>>,
}

#[derive(Clone)]
struct IncrementalLogState {
    module: Arc<ContestScoringModule>,
    totals: ScoreTotals,
    raw_multiplier_count: i64,
    direct_bonus_points: i64,
    dupe_counts: HashMap<String, usize>,
    dupe_owners: HashMap<String, i64>,
    multiplier_owners: HashMap<String, i64>,
    multiplier_counts: HashMap<String, usize>,
    bonus_owners: HashMap<String, i64>,
    qso_count_bonus_counts: HashMap<String, usize>,
}

impl IncrementalScoreTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn totals(&self, log_id: i64) -> Option<ScoreTotals> {
        let logs = self
            .logs
            .lock()
            .expect("incremental score tracker mutex poisoned");
        logs.get(&log_id).map(|state| state.totals.clone())
    }
}

impl LogCacheProcessor for IncrementalScoreTracker {
    fn on_log_loaded(
        &self,
        log_id: i64,
        module: Arc<ContestScoringModule>,
        contacts: &mut [Contact],
    ) {
        let mut logs = self
            .logs
            .lock()
            .expect("incremental score tracker mutex poisoned");
        let state = logs
            .entry(log_id)
            .or_insert_with(|| IncrementalLogState::new(Arc::clone(&module)));
        state.reset(module, contacts);
    }

    fn on_contacts_upserted(
        &self,
        log_id: i64,
        module: Arc<ContestScoringModule>,
        contacts: &mut [Contact],
        committed_contacts: &[Contact],
        previous_contacts: &[Option<Contact>],
    ) -> Vec<Contact> {
        let mut logs = self
            .logs
            .lock()
            .expect("incremental score tracker mutex poisoned");
        let state = logs
            .entry(log_id)
            .or_insert_with(|| IncrementalLogState::new(Arc::clone(&module)));
        if !Arc::ptr_eq(&state.module, &module) {
            state.reset(Arc::clone(&module), contacts);
        }

        if state.module.requires_full_rescore() {
            state.reset(Arc::clone(&module), contacts);
            let committed_ids = committed_contacts
                .iter()
                .filter_map(contact_id_for)
                .collect::<HashSet<_>>();
            return collect_changed_contacts(contacts, &all_contact_ids(contacts), &committed_ids);
        }

        let mut changed_contact_ids = HashSet::new();
        for previous_contact in previous_contacts.iter().flatten() {
            state.remove_contact(
                previous_contact,
                contacts,
                &mut changed_contact_ids,
                contact_id_for(previous_contact),
            );
        }

        for committed_contact in committed_contacts {
            let Some(committed_id) = contact_id_for(committed_contact) else {
                continue;
            };
            if let Some(index) = contacts
                .iter()
                .position(|contact| contact_id_for(contact) == Some(committed_id))
            {
                state.add_contact(&mut contacts[index]);
            }
        }

        let committed_ids = committed_contacts
            .iter()
            .filter_map(contact_id_for)
            .collect::<HashSet<_>>();

        collect_changed_contacts(contacts, &changed_contact_ids, &committed_ids)
    }

    fn on_contact_deleted(
        &self,
        log_id: i64,
        module: Arc<ContestScoringModule>,
        contacts: &mut [Contact],
        deleted_contact: &Contact,
    ) -> Vec<Contact> {
        let mut logs = self
            .logs
            .lock()
            .expect("incremental score tracker mutex poisoned");
        let Some(state) = logs.get_mut(&log_id) else {
            return Vec::new();
        };
        if !Arc::ptr_eq(&state.module, &module) {
            state.reset(Arc::clone(&module), contacts);
            return Vec::new();
        }

        if state.module.requires_full_rescore() {
            state.reset(Arc::clone(&module), contacts);
            return contacts.to_vec();
        }

        let mut changed_contact_ids = HashSet::new();
        state.remove_contact(deleted_contact, contacts, &mut changed_contact_ids, None);

        collect_changed_contacts(contacts, &changed_contact_ids, &HashSet::new())
    }

    fn on_log_removed(&self, log_id: i64) {
        let mut logs = self
            .logs
            .lock()
            .expect("incremental score tracker mutex poisoned");
        logs.remove(&log_id);
    }
}

impl IncrementalLogState {
    fn new(module: Arc<ContestScoringModule>) -> Self {
        Self {
            module,
            totals: ScoreTotals::default(),
            raw_multiplier_count: 0,
            direct_bonus_points: 0,
            dupe_counts: HashMap::new(),
            dupe_owners: HashMap::new(),
            multiplier_owners: HashMap::new(),
            multiplier_counts: HashMap::new(),
            bonus_owners: HashMap::new(),
            qso_count_bonus_counts: HashMap::new(),
        }
    }

    fn reset(&mut self, module: Arc<ContestScoringModule>, contacts: &mut [Contact]) {
        self.module = module;
        self.totals = ScoreTotals::default();
        self.raw_multiplier_count = 0;
        self.direct_bonus_points = 0;
        self.dupe_counts.clear();
        self.dupe_owners.clear();
        self.multiplier_owners.clear();
        self.multiplier_counts.clear();
        self.bonus_owners.clear();
        self.qso_count_bonus_counts.clear();

        for index in self.module.scoring_order(contacts) {
            self.add_contact(&mut contacts[index]);
        }
    }

    fn add_contact(&mut self, contact: &mut Contact) {
        self.totals.qso_count += 1;

        let contact_id = contact_id_for(contact);
        let mut is_dupe = false;
        if let Some(dupe_key) = self.module.dupe_key_for(contact) {
            let count = self.dupe_counts.entry(dupe_key.clone()).or_insert(0);
            is_dupe = *count > 0;
            *count += 1;

            if !is_dupe && let Some(contact_id) = contact_id {
                self.dupe_owners.entry(dupe_key).or_insert(contact_id);
            }
        }

        if is_dupe {
            set_contact_score_fields(contact, 0, 0, 0, true);
            self.recalculate_score();
            return;
        }

        let (points, mults, bonus) = self.score_non_dupe_contact(contact, contact_id);
        self.totals.qso_points += points;
        self.raw_multiplier_count += mults;
        self.direct_bonus_points += bonus;
        if points > 0 {
            for key in self.module.qso_count_bonus_keys_for(contact) {
                *self.qso_count_bonus_counts.entry(key).or_default() += 1;
            }
        }
        set_contact_score_fields(contact, points, mults, bonus, false);

        self.recalculate_score();
    }

    fn remove_contact(
        &mut self,
        deleted_contact: &Contact,
        contacts: &mut [Contact],
        changed_contact_ids: &mut HashSet<i64>,
        skip_candidate_id: Option<i64>,
    ) {
        self.totals.qso_count = self.totals.qso_count.saturating_sub(1);
        self.totals.qso_points -= scored_i64(deleted_contact, "pts");
        self.raw_multiplier_count -= scored_i64(deleted_contact, "mult");
        self.direct_bonus_points -= scored_i64(deleted_contact, "bonus");
        if !is_dupe_contact(deleted_contact) && scored_i64(deleted_contact, "pts") > 0 {
            for key in self.module.qso_count_bonus_keys_for(deleted_contact) {
                decrement_count(&mut self.qso_count_bonus_counts, &key);
            }
        }

        let deleted_contact_id = contact_id_for(deleted_contact);
        let deleted_dupe_key = self.module.dupe_key_for(deleted_contact);

        let mut dupe_replacement_index = None;
        if let Some(dupe_key) = deleted_dupe_key.as_deref() {
            if let Some(count) = self.dupe_counts.get_mut(dupe_key) {
                if *count <= 1 {
                    self.dupe_counts.remove(dupe_key);
                } else {
                    *count -= 1;
                }
            }

            if let Some(deleted_contact_id) = deleted_contact_id
                && self.dupe_owners.get(dupe_key) == Some(&deleted_contact_id)
            {
                self.dupe_owners.remove(dupe_key);
                dupe_replacement_index =
                    self.find_dupe_replacement_index(contacts, dupe_key, skip_candidate_id);
                if let Some(index) = dupe_replacement_index
                    && let Some(replacement_contact_id) = contact_id_for(&contacts[index])
                {
                    self.dupe_owners
                        .insert(dupe_key.to_string(), replacement_contact_id);
                }
            }
        }

        let freed_multiplier_keys = deleted_contact_id
            .map(|contact_id| {
                IncrementalLogState::remove_owned_keys(&mut self.multiplier_owners, contact_id)
            })
            .unwrap_or_default();
        let freed_bonus_keys = deleted_contact_id
            .map(|contact_id| {
                IncrementalLogState::remove_owned_keys(&mut self.bonus_owners, contact_id)
            })
            .unwrap_or_default();

        if let Some(index) = dupe_replacement_index {
            self.promote_contact(index, contacts, changed_contact_ids);
        }

        for multiplier_key in freed_multiplier_keys {
            if self.multiplier_owners.contains_key(&multiplier_key) {
                continue;
            }
            let Some(index) = self.find_multiplier_replacement_index(
                contacts,
                &multiplier_key,
                skip_candidate_id,
            ) else {
                continue;
            };
            let Some(contact_id) = contact_id_for(&contacts[index]) else {
                continue;
            };

            self.multiplier_owners.insert(multiplier_key, contact_id);
            increment_contact_score_field(&mut contacts[index], "mult", 1);
            self.raw_multiplier_count += 1;
            changed_contact_ids.insert(contact_id);
        }

        for bonus_key in freed_bonus_keys {
            if self.bonus_owners.contains_key(&bonus_key) {
                continue;
            }
            let Some((index, points)) =
                self.find_bonus_replacement(contacts, &bonus_key, skip_candidate_id)
            else {
                continue;
            };
            let Some(contact_id) = contact_id_for(&contacts[index]) else {
                continue;
            };

            self.bonus_owners.insert(bonus_key, contact_id);
            increment_contact_score_field(&mut contacts[index], "bonus", points);
            self.direct_bonus_points += points;
            changed_contact_ids.insert(contact_id);
        }

        self.recalculate_score();
    }

    fn promote_contact(
        &mut self,
        index: usize,
        contacts: &mut [Contact],
        changed_contact_ids: &mut HashSet<i64>,
    ) {
        let Some(contact) = contacts.get_mut(index) else {
            return;
        };
        if !is_dupe_contact(contact) {
            return;
        }

        let contact_id = contact_id_for(contact);
        let (points, mults, bonus) = self.score_non_dupe_contact(contact, contact_id);
        self.totals.qso_points += points;
        self.raw_multiplier_count += mults;
        self.direct_bonus_points += bonus;
        if points > 0 {
            for key in self.module.qso_count_bonus_keys_for(contact) {
                *self.qso_count_bonus_counts.entry(key).or_default() += 1;
            }
        }
        set_contact_score_fields(contact, points, mults, bonus, false);

        if let Some(contact_id) = contact_id {
            changed_contact_ids.insert(contact_id);
        }
    }

    fn score_non_dupe_contact(
        &mut self,
        contact: &Contact,
        contact_id: Option<i64>,
    ) -> (i64, i64, i64) {
        let points = self.module.qso_points_for(contact);
        let mut mults = 0;
        let mut bonus = 0;

        for candidate in self.module.multiplier_candidates_for(contact) {
            if let Some(contact_id) = contact_id
                && !self.multiplier_owners.contains_key(&candidate.key)
                && !candidate.max_count.is_some_and(|maximum| {
                    self.multiplier_counts
                        .get(candidate.cap_group.as_ref().unwrap_or(&candidate.id))
                        .copied()
                        .unwrap_or(0)
                        >= maximum
                })
            {
                self.multiplier_owners.insert(candidate.key, contact_id);
                *self
                    .multiplier_counts
                    .entry(candidate.cap_group.unwrap_or(candidate.id))
                    .or_default() += 1;
                mults += 1;
            }
        }

        for (bonus_key, points) in self.module.bonus_keys_for(contact) {
            if let Some(contact_id) = contact_id
                && !self.bonus_owners.contains_key(&bonus_key)
            {
                self.bonus_owners.insert(bonus_key, contact_id);
                bonus += points;
            }
        }

        (
            self.module.points_after_multipliers(contact, points, mults),
            mults,
            bonus,
        )
    }

    fn remove_owned_keys(owners: &mut HashMap<String, i64>, contact_id: i64) -> Vec<String> {
        let keys = owners
            .iter()
            .filter_map(|(key, owner_id)| (*owner_id == contact_id).then_some(key.clone()))
            .collect::<Vec<_>>();
        for key in &keys {
            owners.remove(key);
        }
        keys
    }

    fn find_dupe_replacement_index(
        &self,
        contacts: &[Contact],
        dupe_key: &str,
        skip_candidate_id: Option<i64>,
    ) -> Option<usize> {
        contacts.iter().position(|contact| {
            let Some(contact_id) = contact_id_for(contact) else {
                return false;
            };
            if skip_candidate_id == Some(contact_id) {
                return false;
            }
            self.module.dupe_key_for(contact).as_deref() == Some(dupe_key)
        })
    }

    fn find_multiplier_replacement_index(
        &self,
        contacts: &[Contact],
        multiplier_key: &str,
        skip_candidate_id: Option<i64>,
    ) -> Option<usize> {
        contacts.iter().position(|contact| {
            let Some(contact_id) = contact_id_for(contact) else {
                return false;
            };
            if skip_candidate_id == Some(contact_id) || is_dupe_contact(contact) {
                return false;
            }
            self.module
                .multiplier_keys_for(contact)
                .iter()
                .any(|key| key == multiplier_key)
        })
    }

    fn find_bonus_replacement(
        &self,
        contacts: &[Contact],
        bonus_key: &str,
        skip_candidate_id: Option<i64>,
    ) -> Option<(usize, i64)> {
        contacts.iter().enumerate().find_map(|(index, contact)| {
            let contact_id = contact_id_for(contact)?;
            if skip_candidate_id == Some(contact_id) || is_dupe_contact(contact) {
                return None;
            }

            self.module
                .bonus_keys_for(contact)
                .into_iter()
                .find_map(|(key, points)| (key == bonus_key).then_some((index, points)))
        })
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
                .multiplier_count_bonus_points(self.multiplier_owners.keys())
            + self
                .module
                .qso_count_bonus_points(&self.qso_count_bonus_counts);
        self.totals.score = self.totals.qso_points * multiplier_factor * self.module.score_factor()
            + self.totals.bonus_points;
    }
}

fn set_contact_score_fields(
    contact: &mut Contact,
    points: i64,
    mults: i64,
    bonus: i64,
    is_dupe: bool,
) {
    set_contact_meta(contact, "pts", Value::Number(points.into()));
    set_contact_meta(contact, "mult", Value::Number(mults.into()));
    set_contact_meta(contact, "bonus", Value::Number(bonus.into()));
    set_contact_meta(contact, "dupe", Value::Bool(is_dupe));
}

fn increment_contact_score_field(contact: &mut Contact, field: &str, delta: i64) {
    let value = scored_i64(contact, field) + delta;
    set_contact_meta(contact, field, Value::Number(value.into()));
}

fn is_dupe_contact(contact: &Contact) -> bool {
    contact_meta_value(contact, "dupe")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn decrement_count(counts: &mut HashMap<String, usize>, key: &str) {
    let Some(count) = counts.get_mut(key) else {
        return;
    };
    if *count <= 1 {
        counts.remove(key);
    } else {
        *count -= 1;
    }
}

fn all_contact_ids(contacts: &[Contact]) -> HashSet<i64> {
    contacts.iter().filter_map(contact_id_for).collect()
}

fn collect_changed_contacts(
    contacts: &[Contact],
    changed_contact_ids: &HashSet<i64>,
    excluded_contact_ids: &HashSet<i64>,
) -> Vec<Contact> {
    contacts
        .iter()
        .filter_map(|contact| {
            let contact_id = contact_id_for(contact)?;
            if !changed_contact_ids.contains(&contact_id)
                || excluded_contact_ids.contains(&contact_id)
            {
                return None;
            }
            Some(contact.clone())
        })
        .collect()
}
