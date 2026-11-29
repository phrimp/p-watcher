//! Seam 3 for the quality gate: labelled items in (through the normalizer), verdicts out,
//! with the repo's config/normalizer.yaml and config/quality.yaml. Cases:
//! tests/cases/quality.yaml and, when mounted, corpus-local/quality/cases.yaml.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use chrono::{DateTime, Utc};
use observe_pipeline::normalize::{Input, Normalizer};
use observe_pipeline::people::gate_contacts;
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
    category: Option<String>,
    contacts: Option<Vec<Contact>>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Contact {
    kind: String,
    value: String,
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
        let got = match (verdict.accepted, &verdict.category) {
            (true, None) => "accepted",
            (true, Some(_)) => "flagged",
            (false, _) => "quarantined",
        };
        let mut problems = Vec::new();
        if got != case.expect.verdict {
            problems.push(format!("verdict {got}, want {}", case.expect.verdict));
        }
        if case.expect.verdict != "quarantined" && !reasons.is_empty() {
            problems.push(format!("{got} with reasons {reasons:?}"));
        }
        if verdict.category != case.expect.category {
            problems.push(format!(
                "category {:?}, want {:?}",
                verdict.category, case.expect.category
            ));
        }
        if let Some(want) = &case.expect.contacts {
            // What the gate stores: the regex contacts with their tokens put back.
            let found = gate_contacts(&normalized.display_text);
            let rows = observe_pipeline::people::resolve(&[], &found.contacts, &found.tokens).unwrap();
            let mut got: Vec<Contact> = rows
                .contacts
                .into_iter()
                .map(|c| Contact {
                    kind: c.kind,
                    value: c.value,
                })
                .collect();
            got.sort();
            let mut want: Vec<&Contact> = want.iter().collect();
            want.sort();
            if got.iter().collect::<Vec<_>>() != want {
                problems.push(format!("contacts {got:?}, want {want:?}"));
            }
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

    // A spam pattern's category must be a flagged category of the list.
    for (category, why) in [
        ("news/other", "flagged"),
        ("flagged/phishing", "flagged/phishing"),
    ] {
        let wrong = dir.join("wrong-category.yaml");
        std::fs::write(
            &wrong,
            good.replacen("category: flagged/spam", &format!("category: {category}"), 1),
        )
        .unwrap();
        std::fs::copy(
            common::config_dir().join("categories.yaml"),
            dir.join("categories.yaml"),
        )
        .unwrap();
        let err = Gate::from_file(&wrong).unwrap_err().to_string();
        assert!(err.contains(why), "{category}: {err}");
    }
    let missing = dir.join("no-category.yaml");
    std::fs::write(&missing, good.replace("    category: flagged/spam\n", "")).unwrap();
    assert!(
        Gate::from_file(&missing)
            .unwrap_err()
            .to_string()
            .contains("category")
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

#[test]
fn with_the_ad_quarantine_switched_off_a_two_signal_sale_is_accepted_with_its_signals_kept() {
    let input = |gate: &Gate| {
        // "Cần bán xe máy Vision 2020 ở Quận Bình Thạnh, giá 18tr": sale and price, the case
        // "two signals make an ad" of tests/cases/quality.yaml.
        gate.assess(&GateInput {
            folded_text: "can ban xe may vision 2020 o quan binh thanh, gia 18tr, xe dep di ky",
            flags: &[],
            names_city_units: false,
            scope: Scope::City,
        })
    };
    // The repo's file: ad still quarantines until understand/5's eval passes.
    let on = gate();
    assert!(on.quarantines_ads());
    assert_eq!(input(&on).reason_names(), vec!["ad"]);

    let dir = std::env::temp_dir().join(format!("quality-ad-off-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        common::config_dir().join("categories.yaml"),
        dir.join("categories.yaml"),
    )
    .unwrap();
    let good = std::fs::read_to_string(common::config_dir().join("quality.yaml")).unwrap();
    assert!(good.contains("  quarantine: true\n"));
    let path = dir.join("quality.yaml");
    std::fs::write(
        &path,
        good.replace("  quarantine: true\n", "  quarantine: false\n"),
    )
    .unwrap();
    let off = Gate::from_file(&path).unwrap();
    assert!(!off.quarantines_ads());
    assert_ne!(off.version(), on.version());
    // Left out, it quarantines, and the gate's version is the one it had before the switch.
    let unset = dir.join("unset.yaml");
    std::fs::write(&unset, good.replace("  quarantine: true\n", "")).unwrap();
    let unset = Gate::from_file(&unset).unwrap();
    assert!(unset.quarantines_ads());
    assert_eq!(unset.version(), on.version());

    let verdict = input(&off);
    assert!(verdict.accepted, "{verdict:?}");
    assert_eq!(verdict.ad_signals, vec!["price", "sale"]);
    // A signal no longer lowers the score (categories spec, "Quality gate").
    assert_eq!(verdict.score, Some(1.0));
}

#[test]
fn letting_ads_through_to_a_prompt_that_cant_file_them_is_warned_about() {
    let dir = common::config_with_llm("ad-switch-warning", "http://127.0.0.1:9", 5.0, 0);
    let state = |prompt: &str| {
        let path = dir.join("llm.yaml");
        let text = std::fs::read_to_string(&path).unwrap();
        let text = text.replace("prompt: '1'", &format!("prompt: '{prompt}'"));
        observe_pipeline::llm::LlmSettings::state(&path, text.into_bytes())
    };
    let quality = dir.join("quality.yaml");
    let on = Gate::from_file(&quality).unwrap();
    let text = std::fs::read_to_string(&quality).unwrap();
    std::fs::write(
        &quality,
        text.replace("  quarantine: true\n", "  quarantine: false\n"),
    )
    .unwrap();
    let off = Gate::from_file(&quality).unwrap();
    let warning = |gate: &Gate, llm: Option<&observe_pipeline::llm::LlmState>| {
        observe_pipeline::quality::ad_switch_warning(gate, llm)
    };

    // Ads let through to understand/1 (understand/4 live): warned, naming the fix.
    let older = warning(&off, Some(&state("1"))).unwrap();
    assert!(
        older.contains("understand/1") && older.contains("prompt: '5'"),
        "{older}"
    );
    // The right order (prompt '5' first, then the switch), or the switch still on: nothing.
    assert_eq!(warning(&off, Some(&state("5"))), None);
    assert_eq!(warning(&on, Some(&state("1"))), None);
    // The LLM off: ads go to a person, nothing to warn about here.
    assert_eq!(warning(&off, None), None);
}
