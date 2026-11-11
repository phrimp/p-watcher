//! Seam 3 for the quality gate: labelled items in (through the normalizer), verdicts out,
//! with the repo's config/normalizer.yaml and config/quality.yaml. Cases:
//! tests/cases/quality.yaml and, when mounted, corpus-local/quality/cases.yaml.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use chrono::{DateTime, Utc};
use observe_pipeline::normalize::{Input, Normalizer};
use observe_pipeline::quality::{Gate, GateInput, Scope};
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
    scope: String,
    expect: Expect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    verdict: String,
    reasons: Vec<String>,
    ad_signals: Option<Vec<String>>,
}

fn gate() -> Gate {
    Gate::from_file(&common::config_dir().join("quality.yaml")).unwrap()
}

fn check_cases(path: &Path) -> usize {
    let cases: Vec<Case> = serde_saphyr::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let normalizer = Normalizer::from_file(&common::config_dir().join("normalizer.yaml")).unwrap();
    let gate = gate();
    let mut failures = Vec::new();
    for case in &cases {
        let normalized = normalizer.normalize(&Input {
            title: case.title.as_deref(),
            text: case.text.as_deref(),
            published_at: case.published_at,
            fetched_at: case.fetched_at,
        });
        let scope = match case.scope.as_str() {
            "city" => Scope::City,
            "national" => Scope::National,
            other => panic!("{}: unknown scope {other}", case.name),
        };
        let flags = normalized.flag_names();
        let verdict = gate.assess(&GateInput {
            folded_text: &normalized.folded_text,
            flags: &flags,
            names_city_units: !normalized.admin_names.is_empty(),
            scope,
        });
        let reasons = verdict.reason_names();
        let got = if verdict.accepted {
            "accepted"
        } else {
            "quarantined"
        };
        let mut problems = Vec::new();
        if got != case.expect.verdict {
            problems.push(format!("verdict {got}, want {}", case.expect.verdict));
        }
        if case.expect.verdict == "accepted" && !reasons.is_empty() {
            problems.push(format!("accepted with reasons {reasons:?}"));
        }
        for want in &case.expect.reasons {
            if !reasons.contains(want) {
                problems.push(format!("reason {want} missing from {reasons:?}"));
            }
        }
        if let Some(want) = &case.expect.ad_signals
            && &verdict.ad_signals != want
        {
            problems.push(format!("ad signals {:?}, want {want:?}", verdict.ad_signals));
        }
        if !problems.is_empty() {
            failures.push(format!(
                "{} ({}): {} [reasons {reasons:?}, signals {:?}]",
                case.name,
                case.source,
                problems.join("; "),
                verdict.ad_signals
            ));
        }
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
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/quality.yaml");
    assert!(check_cases(&path) > 0);
}

#[test]
fn the_search_results_of_2026_11_03_when_the_local_corpus_is_mounted() {
    let Some(dir) = common::corpus_local_dir() else {
        eprintln!("no corpus-local mounted: private quality cases skipped");
        return;
    };
    let path = dir.join("quality").join("cases.yaml");
    assert!(
        path.exists(),
        "{} missing from the mounted corpus-local",
        path.display()
    );
    assert_eq!(check_cases(&path), 14);
}

#[test]
fn an_accepted_item_with_one_ad_signal_scores_lower_than_a_clean_one() {
    let gate = gate();
    let input = |folded, flags: &[String]| -> f64 {
        let flags = flags.to_vec();
        gate.assess(&GateInput {
            folded_text: folded,
            flags: &flags,
            names_city_units: false,
            scope: Scope::City,
        })
        .score
        .unwrap()
    };
    let clean = input("ngap nuoc tren duong nguyen huu canh sang nay", &[]);
    let one_signal = input(
        "ngap nuoc tren duong nguyen huu canh sang nay",
        &["phone_number".to_string()],
    );

    assert_eq!(clean, 1.0);
    assert!(one_signal < clean && one_signal > 0.0, "{one_signal}");
}

#[test]
fn a_config_with_a_bad_pattern_or_an_unknown_field_is_refused() {
    let dir = std::env::temp_dir().join(format!("quality-config-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = std::fs::read_to_string(common::config_dir().join("quality.yaml")).unwrap();

    let typo = dir.join("typo.yaml");
    std::fs::write(&typo, good.replace("min_signals:", "min_signal:")).unwrap();
    assert!(
        Gate::from_file(&typo)
            .unwrap_err()
            .to_string()
            .contains("min_signal")
    );

    let bad = dir.join("bad.yaml");
    std::fs::write(&bad, good.replace(r"'\bsai gon\b'", r"'\bsai gon(\b'")).unwrap();
    assert!(
        Gate::from_file(&bad)
            .unwrap_err()
            .to_string()
            .contains("sai gon(")
    );
}
