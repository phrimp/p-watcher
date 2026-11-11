//! Administrative names of the new Ho Chi Minh City, before and after the 2025
//! reorganisation (pipeline spec, "Normalizer": old ↔ new names).
//!
//! The table is `config/admin-units/hcmc-2025.tsv`, one row per old → new pair, generated
//! from the National Statistics Office's conversion table (scripts/admin_units_from_nso.py,
//! docs/research/hcmc-admin-units-2025.md). It is checked on load against the counts the
//! normalizer config states.
//!
//! [`AdminUnits::find`] looks for "<kind> <name>" phrases (phường Tân Định, xã Bà Điểm,
//! quận 1, huyện Hóc Môn) in lower-cased text that keeps its accents, and reports, for each, the new unit of that name
//! and every old unit of that name with the new units it went into. Names alone are
//! ambiguous (old Tân Định of Quận 1 and of Bến Cát; ten old "phường 15"): every candidate
//! is kept, except that an old district named in the same text narrows the old candidates
//! to that district when any are in it. The place resolver makes the final choice.
//!
//! Accents are kept on purpose: folded, "quận 1" is also "cơ quan 1 bên" and "Quân khu 1"
//! (seen live). Text written without accents finds nothing here; the place resolver still
//! sees it. Names also repeat across provinces (a phường Phú Lợi in Cần Thơ): finding one
//! here doesn't place the text in the city.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewUnit {
    pub code: String,
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldUnit {
    pub code: String,
    pub kind: String,
    pub name: String,
    pub district: String,
    pub province: String,
    /// The new units it went into (more than one when it was split).
    pub into: Vec<NewUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldDistrict {
    pub name: String,
    pub province: String,
    /// The new units formed from its communes.
    pub into: Vec<NewUnit>,
}

/// One administrative phrase found in a text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminName {
    /// The phrase as found, lower case ("phường tân định").
    pub phrase: String,
    /// New units with this kind and name.
    pub new: Vec<NewUnit>,
    /// Old communes, wards and towns with this kind and name.
    pub old: Vec<OldUnit>,
    /// Old districts with this kind and name.
    pub old_districts: Vec<OldDistrict>,
}

/// The counts a table must have (from the legal text), checked on load.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    pub new_units: usize,
    pub old_units: usize,
    pub pairs: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{path}: line {line}: {problem}")]
    Row {
        path: PathBuf,
        line: usize,
        problem: String,
    },
    #[error("{path}: {what}: {found}, expected {expected}")]
    Count {
        path: PathBuf,
        what: &'static str,
        found: usize,
        expected: usize,
    },
}

const COLUMNS: [&str; 9] = [
    "new_code",
    "new_kind",
    "new_name",
    "old_code",
    "old_kind",
    "old_name",
    "old_district",
    "old_province",
    "transfer",
];

#[derive(Debug)]
pub struct AdminUnits {
    phrases: Option<Regex>,
    new_by_phrase: HashMap<String, Vec<NewUnit>>,
    old_by_phrase: HashMap<String, Vec<OldUnit>>,
    districts_by_phrase: HashMap<String, Vec<OldDistrict>>,
    /// The file's bytes, for the stage version.
    pub(crate) bytes: Vec<u8>,
}

impl AdminUnits {
    pub fn load(path: &Path, expect: &Expect) -> Result<AdminUnits, AdminError> {
        let bytes = std::fs::read(path).map_err(|source| AdminError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let text = String::from_utf8(bytes.clone()).map_err(|err| AdminError::Row {
            path: path.to_path_buf(),
            line: 0,
            problem: format!("not UTF-8: {err}"),
        })?;
        let row_error = |line: usize, problem: String| AdminError::Row {
            path: path.to_path_buf(),
            line,
            problem,
        };

        let mut header_seen = false;
        let mut new_units: BTreeMap<String, NewUnit> = BTreeMap::new();
        // old code (or district name, for a whole district) → (unit without `into`, new codes)
        let mut old_units: BTreeMap<String, (OldUnit, BTreeSet<String>)> = BTreeMap::new();
        let mut districts: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        let mut pairs = 0;
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if !header_seen {
                if fields != COLUMNS {
                    return Err(row_error(number, format!("header must be {}", COLUMNS.join(" "))));
                }
                header_seen = true;
                continue;
            }
            let [
                new_code,
                new_kind,
                new_name,
                old_code,
                old_kind,
                old_name,
                old_district,
                old_province,
                _transfer,
            ] = fields[..]
            else {
                return Err(row_error(
                    number,
                    format!("{} fields, expected {}", fields.len(), COLUMNS.len()),
                ));
            };
            if new_code.is_empty() || new_kind.is_empty() || new_name.is_empty() || old_name.is_empty() {
                return Err(row_error(
                    number,
                    "a new unit and an old name are required".to_string(),
                ));
            }
            pairs += 1;
            let new = NewUnit {
                code: new_code.into(),
                kind: new_kind.into(),
                name: new_name.into(),
            };
            new_units.insert(new_code.to_string(), new);
            let district = strip_code(old_district);
            let province = strip_code(old_province);
            if old_kind == "huyện" && old_code.is_empty() {
                // A whole district became one unit (Côn Đảo): it is a district phrase only.
                districts
                    .entry((district, province))
                    .or_default()
                    .insert(new_code.to_string());
                continue;
            }
            if old_code.is_empty() {
                return Err(row_error(number, "an old commune needs its code".to_string()));
            }
            let entry = old_units.entry(old_code.to_string()).or_insert_with(|| {
                (
                    OldUnit {
                        code: old_code.into(),
                        kind: old_kind.into(),
                        name: old_name.into(),
                        district: district.clone(),
                        province: province.clone(),
                        into: Vec::new(),
                    },
                    BTreeSet::new(),
                )
            });
            entry.1.insert(new_code.to_string());
            districts
                .entry((district, province))
                .or_default()
                .insert(new_code.to_string());
        }
        for (what, found, expected) in [
            ("new units", new_units.len(), expect.new_units),
            ("old units", old_units.len(), expect.old_units),
            ("old → new pairs", pairs, expect.pairs),
        ] {
            if found != expected {
                return Err(AdminError::Count {
                    path: path.to_path_buf(),
                    what,
                    found,
                    expected,
                });
            }
        }

        let resolve = |codes: &BTreeSet<String>| -> Vec<NewUnit> {
            codes
                .iter()
                .filter_map(|code| new_units.get(code).cloned())
                .collect()
        };
        let mut new_by_phrase: HashMap<String, Vec<NewUnit>> = HashMap::new();
        for unit in new_units.values() {
            new_by_phrase
                .entry(key(&format!("{} {}", unit.kind, unit.name)))
                .or_default()
                .push(unit.clone());
        }
        let mut old_by_phrase: HashMap<String, Vec<OldUnit>> = HashMap::new();
        for (unit, codes) in old_units.values() {
            let mut unit = unit.clone();
            unit.into = resolve(codes);
            old_by_phrase
                .entry(key(&format!("{} {}", unit.kind, unit.name)))
                .or_default()
                .push(unit);
        }
        let mut districts_by_phrase: HashMap<String, Vec<OldDistrict>> = HashMap::new();
        for ((name, province), codes) in &districts {
            districts_by_phrase
                .entry(key(name))
                .or_default()
                .push(OldDistrict {
                    name: name.clone(),
                    province: province.clone(),
                    into: resolve(codes),
                });
        }

        let mut phrases: BTreeSet<&String> = new_by_phrase.keys().collect();
        phrases.extend(old_by_phrase.keys());
        phrases.extend(districts_by_phrase.keys());
        let mut phrases: Vec<&String> = phrases.into_iter().collect();
        // Longest first, so "phuong 15" never shadows "phuong 15 ..." and "quan 1" never
        // shadows "quan 12" (word boundaries already stop the second, this the first).
        phrases.sort_by_key(|phrase| std::cmp::Reverse(phrase.len()));
        let phrases = if phrases.is_empty() {
            None
        } else {
            let alternation: Vec<String> = phrases.iter().map(|p| regex::escape(p)).collect();
            let pattern = format!(r"\b(?:{})\b", alternation.join("|"));
            Some(Regex::new(&pattern).map_err(|err| row_error(0, format!("cannot index the names: {err}")))?)
        };
        Ok(AdminUnits {
            phrases,
            new_by_phrase,
            old_by_phrase,
            districts_by_phrase,
            bytes,
        })
    }

    /// The administrative phrases in `text`, in order of first appearance, each once.
    pub fn find(&self, text: &str) -> Vec<AdminName> {
        let lowered = key(text);
        let Some(phrases) = &self.phrases else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut found: Vec<AdminName> = Vec::new();
        for m in phrases.find_iter(&lowered) {
            let phrase = m.as_str().to_string();
            if !seen.insert(phrase.clone()) {
                continue;
            }
            found.push(AdminName {
                new: self.new_by_phrase.get(&phrase).cloned().unwrap_or_default(),
                old: self.old_by_phrase.get(&phrase).cloned().unwrap_or_default(),
                old_districts: self.districts_by_phrase.get(&phrase).cloned().unwrap_or_default(),
                phrase,
            });
        }
        // An old district in the text narrows old communes with the same name elsewhere.
        let named_districts: BTreeSet<String> = found
            .iter()
            .flat_map(|a| a.old_districts.iter().map(|d| d.name.clone()))
            .collect();
        if !named_districts.is_empty() {
            for name in &mut found {
                let inside: Vec<OldUnit> = name
                    .old
                    .iter()
                    .filter(|u| named_districts.contains(&u.district))
                    .cloned()
                    .collect();
                if !inside.is_empty() {
                    name.old = inside;
                }
            }
        }
        found
    }
}

/// "Quận 1 (760)" → "Quận 1".
fn strip_code(value: &str) -> String {
    match value.rfind(" (") {
        Some(at) if value.ends_with(')') => value[..at].trim().to_string(),
        _ => value.trim().to_string(),
    }
}

/// Lower case, composed (NFC) with single spaces: how phrases and texts are compared.
fn key(text: &str) -> String {
    text.nfc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
