use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Band {
    pub iaru_region: i64,
    pub name: String,
    pub lower_hz: i64,
    pub upper_hz: i64,
    pub default_ssb_mode: String,
    pub sort_order: i64,
    pub cabrillo: String,
}

#[derive(Debug, Clone)]
pub struct BandCatalog {
    inner: Arc<RwLock<Arc<Vec<Band>>>>,
}

impl BandCatalog {
    pub fn new(bands: Vec<Band>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Arc::new(bands))),
        }
    }

    pub fn snapshot(&self) -> Arc<Vec<Band>> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn replace(&self, bands: Vec<Band>) {
        *self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(bands);
    }
}

impl Default for BandCatalog {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl From<Arc<Vec<Band>>> for BandCatalog {
    fn from(bands: Arc<Vec<Band>>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(bands)),
        }
    }
}

pub fn band_for_frequency(bands: &[Band], frequency_hz: u64) -> Option<&Band> {
    let frequency_hz = i64::try_from(frequency_hz).ok()?;
    bands
        .iter()
        .find(|band| frequency_hz >= band.lower_hz && frequency_hz <= band.upper_hz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const MAX_SHARED_HZ: u64 = 9_007_199_254_740_991;

    #[derive(Deserialize)]
    struct Fixture {
        version: u32,
        catalogs: BTreeMap<String, Vec<FixtureBand>>,
        frequency_cases: Vec<FrequencyCase>,
    }

    #[derive(Deserialize)]
    struct FixtureBand {
        name: String,
        lower_hz: u64,
        upper_hz: u64,
        sort_order: i64,
    }

    impl FixtureBand {
        fn into_band(self) -> Band {
            assert!(self.lower_hz <= self.upper_hz);
            assert!(self.upper_hz <= MAX_SHARED_HZ);
            Band {
                iaru_region: 2,
                name: self.name,
                lower_hz: i64::try_from(self.lower_hz).expect("exact lower Hz"),
                upper_hz: i64::try_from(self.upper_hz).expect("exact upper Hz"),
                default_ssb_mode: "USB".to_string(),
                sort_order: self.sort_order,
                cabrillo: "khz".to_string(),
            }
        }
    }

    #[derive(Deserialize)]
    struct FrequencyCase {
        name: String,
        catalog: String,
        frequency_hz: u64,
        band_index: Option<usize>,
    }

    #[test]
    fn shared_band_frequency_contract() {
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../tests/fixtures/domain/bands.json"))
                .expect("valid band fixture");
        assert_eq!(fixture.version, 1);
        assert!(!fixture.catalogs.is_empty());
        assert!(!fixture.frequency_cases.is_empty());
        let catalogs: BTreeMap<_, Vec<_>> = fixture
            .catalogs
            .into_iter()
            .map(|(name, bands)| {
                (
                    name,
                    bands.into_iter().map(FixtureBand::into_band).collect(),
                )
            })
            .collect();
        for case in fixture.frequency_cases {
            assert!(case.frequency_hz <= MAX_SHARED_HZ, "{}", case.name);
            let bands = catalogs.get(&case.catalog).expect("known fixture catalog");
            let actual = band_for_frequency(bands, case.frequency_hz);
            match case.band_index {
                Some(index) => {
                    let expected = bands.get(index).expect("valid expected band index");
                    assert!(
                        actual.is_some_and(|band| std::ptr::eq(band, expected)),
                        "{}: {actual:?}",
                        case.name
                    );
                }
                None => assert!(actual.is_none(), "{}: {actual:?}", case.name),
            }
        }
    }

    #[test]
    fn native_integer_range_uses_checked_signed_conversion() {
        // This full signed range also catches accidental wrapping casts of
        // unsigned values above i64::MAX into negative catalog frequencies.
        let bands = [Band {
            iaru_region: 2,
            name: "NativeRange".to_string(),
            lower_hz: i64::MIN,
            upper_hz: i64::MAX,
            default_ssb_mode: "USB".to_string(),
            sort_order: 1,
            cabrillo: "khz".to_string(),
        }];
        for frequency in [MAX_SHARED_HZ + 1, i64::MAX as u64] {
            assert!(
                band_for_frequency(&bands, frequency).is_some(),
                "{frequency}"
            );
        }
        for frequency in [i64::MAX as u64 + 1, u64::MAX] {
            assert!(
                band_for_frequency(&bands, frequency).is_none(),
                "{frequency}"
            );
        }
    }
}
