//! Seam 3 (docs/specs/pipeline.md, Testing Decisions): labelled sentences in, normalizer
//! fields out, with the repo's config/normalizer.yaml. The cases are data:
//! tests/cases/normalizer.yaml (public and format cases) and, when the private corpus is
//! mounted, corpus-local/normalizer/cases.yaml (teencode and plates from community pages).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use chrono::{DateTime, Utc};
use observe_pipeline::normalize::{Input, Normalizer};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    source: String,
    title: Option<String>,
    text: Option<String>,
    published_at: Option<DateTime<Utc>>,
    fetched_at: DateTime<Utc>,
    expect: Expect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    display_text: Option<String>,
    expanded_text: Option<String>,
    folded_text: Option<String>,
    #[serde(default)]
    expanded_contains: Vec<String>,
    hashtags: Option<Vec<String>>,
    emojis: Option<Vec<String>>,
    admin_names: Option<Vec<ExpectedAdmin>>,
    flags: Vec<String>,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct ExpectedAdmin {
    phrase: String,
    new: Vec<String>,
    old: Vec<String>,
    old_districts: Vec<String>,
}

fn normalizer() -> Normalizer {
    Normalizer::from_file(&common::config_dir().join("normalizer.yaml")).unwrap()
}

/// Every mismatch of every case, so one run shows them all.
fn check_cases(path: &Path) -> usize {
    let cases: Vec<Case> = serde_saphyr::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let normalizer = normalizer();
    let mut failures = Vec::new();
    for case in &cases {
        let out = normalizer.normalize(&Input {
            title: case.title.as_deref(),
            text: case.text.as_deref(),
            published_at: case.published_at,
            fetched_at: case.fetched_at,
        });
        let mut fail = |field: &str, got: String, want: String| {
            if got != want {
                failures.push(format!(
                    "{} ({}): {field}\n   got: {got}\n  want: {want}",
                    case.name, case.source
                ));
            }
        };
        let e = &case.expect;
        if let Some(want) = &e.display_text {
            fail("display_text", out.display_text.clone(), want.clone());
        }
        if let Some(want) = &e.expanded_text {
            fail("expanded_text", out.expanded_text.clone(), want.clone());
        }
        if let Some(want) = &e.folded_text {
            fail("folded_text", out.folded_text.clone(), want.clone());
        }
        for part in &e.expanded_contains {
            if !out.expanded_text.contains(part.as_str()) {
                fail(
                    "expanded_text contains",
                    out.expanded_text.clone(),
                    format!("…{part}…"),
                );
            }
        }
        if let Some(want) = &e.hashtags {
            fail("hashtags", format!("{:?}", out.hashtags), format!("{want:?}"));
        }
        if let Some(want) = &e.emojis {
            fail("emojis", format!("{:?}", out.emojis), format!("{want:?}"));
        }
        if let Some(want) = &e.admin_names {
            let got: Vec<ExpectedAdmin> = out
                .admin_names
                .iter()
                .map(|a| ExpectedAdmin {
                    phrase: a.phrase.clone(),
                    new: a.new.iter().map(|u| u.code.clone()).collect(),
                    old: a.old.iter().map(|u| u.code.clone()).collect(),
                    old_districts: a.old_districts.iter().map(|d| d.name.clone()).collect(),
                })
                .collect();
            fail("admin_names", format!("{got:?}"), format!("{want:?}"));
        }
        let mut want_flags = e.flags.clone();
        want_flags.sort();
        fail(
            "flags",
            format!("{:?}", out.flag_names()),
            format!("{want_flags:?}"),
        );
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    cases.len()
}

#[test]
fn public_and_format_cases() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/normalizer.yaml");
    assert!(check_cases(&path) > 0);
}

#[test]
fn private_cases_when_the_local_corpus_is_mounted() {
    let Some(dir) = common::corpus_local_dir() else {
        eprintln!("no corpus-local mounted: private normalizer cases skipped");
        return;
    };
    let path = dir.join("normalizer").join("cases.yaml");
    if path.exists() {
        assert!(check_cases(&path) > 0);
    } else {
        eprintln!("{} not found: private normalizer cases skipped", path.display());
    }
}

/// A scratch config folder holding a copy of the admin-unit table, for changed configs.
fn scratch_config(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("normalizer-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("admin-units")).unwrap();
    std::fs::copy(
        common::config_dir().join("admin-units/hcmc-2025.tsv"),
        dir.join("admin-units/hcmc-2025.tsv"),
    )
    .unwrap();
    dir
}

#[test]
fn a_config_with_an_unknown_field_or_a_bad_pattern_is_refused() {
    let dir = scratch_config("config");
    let good = std::fs::read_to_string(common::config_dir().join("normalizer.yaml")).unwrap();

    let typo = dir.join("typo.yaml");
    std::fs::write(&typo, good.replace("min_words:", "min_word:")).unwrap();
    let err = Normalizer::from_file(&typo).unwrap_err().to_string();
    assert!(err.contains("min_word"), "{err}");

    let bad = dir.join("bad.yaml");
    std::fs::write(&bad, good.replace(r"'\bTPHCM\b'", r"'\bTPHCM(\b'")).unwrap();
    let err = Normalizer::from_file(&bad).unwrap_err().to_string();
    assert!(err.contains("TPHCM("), "{err}");
}

#[test]
fn the_version_changes_with_the_config() {
    let a = normalizer();
    let dir = scratch_config("version");
    let changed = dir.join("normalizer.yaml");
    let text = std::fs::read_to_string(common::config_dir().join("normalizer.yaml")).unwrap();
    std::fs::write(&changed, text.replace("min_words: 5", "min_words: 6")).unwrap();

    assert_ne!(a.version(), Normalizer::from_file(&changed).unwrap().version());
    assert_eq!(a.version(), normalizer().version());

    // A comment or layout edit changes no setting, so no version.
    let commented = dir.join("commented.yaml");
    std::fs::write(
        &commented,
        format!(
            "# reviewed 2026-11-11\n{}",
            text.replace("min_words: 5", "min_words:   5")
        ),
    )
    .unwrap();
    assert_eq!(a.version(), Normalizer::from_file(&commented).unwrap().version());
}

#[test]
fn decomposed_text_normalizes_like_composed_text() {
    use unicode_normalization::UnicodeNormalization;
    // fb.cauduongvietnam raw_items 774, as an Apple device would send it (NFD).
    let composed = "Đại công trường xây dựng trung tâm hành chính mới TP.HCM #ThuThiemTPHCM ở phường Sài Gòn";
    let decomposed: String = composed.nfd().collect();
    assert_ne!(composed, decomposed);
    let n = normalizer();
    let at = chrono::Utc::now();
    let input = |text| Input {
        title: None,
        text: Some(text),
        published_at: None,
        fetched_at: at,
    };

    assert_eq!(n.normalize(&input(&decomposed)), n.normalize(&input(composed)));
}

#[test]
fn flags_come_out_in_name_order() {
    use observe_pipeline::normalize::Flag;
    let mut by_name = Flag::ALL.to_vec();
    by_name.sort_by_key(|f| f.as_str());
    let mut by_order = Flag::ALL.to_vec();
    by_order.sort();
    assert_eq!(by_name, by_order);
}

#[test]
fn an_admin_unit_table_with_the_wrong_counts_is_refused() {
    let dir = scratch_config("counts");
    let text = std::fs::read_to_string(common::config_dir().join("normalizer.yaml")).unwrap();
    let wrong = dir.join("normalizer.yaml");
    std::fs::write(&wrong, text.replace("new_units: 168", "new_units: 163")).unwrap();

    let err = Normalizer::from_file(&wrong).unwrap_err().to_string();

    assert!(err.contains("new units: 168, expected 163"), "{err}");
}
