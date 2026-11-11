//! Seam 2 (docs/specs/pipeline.md, Testing Decisions): the decision engine, slice 2.5.
//! Real items through the normalizer and the engine with the hand-written rules; routing by
//! scope and confidence; signatures. Labels: tests/cases/understand-alerts.yaml.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::Utc;
use observe_pipeline::engine::{EngineSettings, RuleSet, UnderstandInput, signature};
use observe_pipeline::normalize::{Input, Normalized, Normalizer};
use observe_pipeline::rules::{Rule, RuleFile};
use observe_pipeline::understanding::Understanding;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    text: String,
    rule: String,
    output: Option<Understanding>,
}

fn alerts() -> Vec<serde_json::Value> {
    let path = common::corpus_dir().join("inbox/alerts-20261110.jsonl");
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn normalized(text: &str) -> Normalized {
    let normalizer = Normalizer::from_file(&common::config_dir().join("normalizer.yaml")).unwrap();
    normalizer.normalize(&Input {
        title: None,
        text: Some(text),
        published_at: None,
        fetched_at: Utc::now(),
    })
}

fn settings() -> EngineSettings {
    EngineSettings::from_file(&common::config_dir().join("engine.yaml")).unwrap()
}

fn seed_rules() -> Vec<Rule> {
    RuleFile::from_file(&common::config_dir().join("rules/understand-official-alerts.yaml"))
        .unwrap()
        .rules
}

fn input<'a>(n: &'a Normalized, source_id: &'a str, platform: &'a str) -> UnderstandInput<'a> {
    UnderstandInput {
        source_id,
        platform,
        folded_text: &n.folded_text,
        expanded_text: &n.expanded_text,
        has_admin_names: !n.admin_names.is_empty(),
    }
}

#[test]
fn the_hand_written_rules_decide_the_official_alerts_they_were_written_for() {
    let cases: Vec<Case> = serde_saphyr::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/understand-alerts.yaml"),
        )
        .unwrap(),
    )
    .unwrap();
    let rows = alerts();
    assert_eq!(cases.len(), rows.len(), "one case per fixture row");
    let rules = RuleSet::new(seed_rules(), settings().threshold("understand").unwrap()).unwrap();
    let mut failures = Vec::new();
    for case in &cases {
        let row = rows
            .iter()
            .find(|r| r["text"].as_str().unwrap().starts_with(&case.text))
            .unwrap();
        let n = normalized(row["text"].as_str().unwrap());
        let decision = rules.decide(&input(&n, "fb.thongtinchinhphu", "facebook_page"));
        let got = decision
            .as_ref()
            .map(|d| d.rule_id.as_str())
            .unwrap_or("fallback");
        if got != case.rule {
            failures.push(format!("{}: decided by {got}, want {}", case.text, case.rule));
            continue;
        }
        if let (Some(d), Some(want)) = (&decision, &case.output)
            && &d.output != want
        {
            failures.push(format!("{}:\n   got {:?}\n  want {want:?}", case.text, d.output));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_rules_apply_only_to_their_source() {
    let rules = RuleSet::new(seed_rules(), settings().threshold("understand").unwrap()).unwrap();
    let n = normalized("🌊 ⚠️ CẢNH BÁO LŨ TRÊN CÁC SÔNG Ở HUẾ");

    assert!(rules.decide(&input(&n, "rss.tuoitre.thoi-su", "rss")).is_none());
}

fn rule(yaml: &str) -> Rule {
    serde_saphyr::from_str(yaml).unwrap()
}

const GLOBAL: &str = "
id: test.global
task: understand
scope: global
confidence: 0.99
match: {regex: '^canh bao lu\\b'}
output: {category: other, status: info, needs_location: false, summary: global, mentions: []}
";

#[test]
fn the_most_specific_matching_rule_wins_then_the_most_confident() {
    let n = normalized("🌊 ⚠️ CẢNH BÁO LŨ TRÊN CÁC SÔNG Ở HUẾ");
    let platform = rule(
        &GLOBAL
            .replace("id: test.global", "id: test.platform")
            .replace("scope: global", "scope: {platform: facebook_page}"),
    );
    let mut rules = seed_rules();
    rules.push(rule(GLOBAL));
    rules.push(platform);
    let set = RuleSet::new(rules, 0.8).unwrap();

    // The source's own rule beats the platform's and the global one, though less confident.
    let d = set
        .decide(&input(&n, "fb.thongtinchinhphu", "facebook_page"))
        .unwrap();
    assert_eq!(d.rule_id, "understand.official.flood-warning");
    // On another page of the platform, the platform rule beats the global one.
    let d = set.decide(&input(&n, "fb.tintucvtv24", "facebook_page")).unwrap();
    assert_eq!(d.rule_id, "test.platform");
    // Elsewhere, the global one.
    let d = set.decide(&input(&n, "rss.vnexpress.thoi-su", "rss")).unwrap();
    assert_eq!(d.rule_id, "test.global");
}

#[test]
fn a_rule_below_the_tasks_threshold_never_acts_alone() {
    let n = normalized("🌊 ⚠️ CẢNH BÁO LŨ TRÊN CÁC SÔNG Ở HUẾ");
    let set = RuleSet::new(
        vec![rule(&GLOBAL.replace("confidence: 0.99", "confidence: 0.5"))],
        0.8,
    )
    .unwrap();

    assert!(set.decide(&input(&n, "rss.vnexpress.thoi-su", "rss")).is_none());
}

#[test]
fn a_rule_with_a_bad_pattern_or_output_is_refused() {
    let bad_regex = rule(&GLOBAL.replace("'^canh bao lu\\b'", "'^canh (bao'"));
    assert!(
        RuleSet::new(vec![bad_regex], 0.8)
            .unwrap_err()
            .to_string()
            .contains("test.global")
    );
    let bad_category = rule(&GLOBAL.replace("category: other", "category: gossip"));
    assert!(
        RuleSet::new(vec![bad_category], 0.8)
            .unwrap_err()
            .to_string()
            .contains("gossip")
    );
    let district_typo = rule(&GLOBAL.replace(
        "mentions: []",
        "mentions: [{place: 'x', role: site, district: '{distrct}'}]",
    ));
    assert!(
        RuleSet::new(vec![district_typo], 0.8)
            .unwrap_err()
            .to_string()
            .contains("distrct")
    );
    let unknown_value = rule(&GLOBAL.replace("summary: global", "summary: '{places}'"));
    assert!(
        RuleSet::new(vec![unknown_value], 0.8)
            .unwrap_err()
            .to_string()
            .contains("places")
    );
}

#[test]
fn alerts_of_one_form_share_a_signature_and_other_forms_do_not() {
    let s = settings();
    let sig = |text: &str| {
        let n = normalized(text);
        signature(&s, "fb.thongtinchinhphu", &n.folded_text, &n.admin_names)
    };

    assert_eq!(
        sig("📢 BÀ CON AI ĐANG Ở GIA LAI CHÚ Ý"),
        sig("📣 BÀ CON AI ĐANG Ở ĐẮK LẮK CHÚ Ý!")
    );
    assert_eq!(
        sig("🌊 LỆNH VẬN HÀNH ⏰ Tăng lưu lượng điều tiết hồ chứa nước Tả Trạch"),
        sig("🌊 LỆNH VẬN HÀNH ⏰ Tăng lưu lượng điều tiết hồ chứa nước Tả Trạch"),
    );
    assert_ne!(
        sig("📢 BÀ CON AI ĐANG Ở GIA LAI CHÚ Ý"),
        sig("🌊 ⚠️ CẢNH BÁO LŨ TRÊN CÁC SÔNG Ở HUẾ")
    );
    // A place name is masked as a whole word only: "quận 1" is not inside "quận 15" (no such
    // district), so these two read alike, whichever district comes first.
    assert_eq!(
        sig("Kẹt xe ở quận 1, gần quận 15 cũ"),
        sig("Kẹt xe ở quận 3, gần quận 15 cũ")
    );
    // Numbers and dates are masked too.
    assert_eq!(
        sig("Thời tiết ngày 09/11: mưa lớn"),
        sig("Thời tiết ngày 10/11: mưa lớn")
    );
    assert!(sig("Thời tiết ngày 09/11: mưa lớn").starts_with("fb.thongtinchinhphu|"));
}

#[test]
fn an_answer_must_fit_the_understand_output() {
    let good = serde_json::json!({"category": "traffic", "summary": "Kẹt xe", "status": "ongoing",
        "needs_location": false, "mentions": [{"place": "cầu Sài Gòn", "role": "site", "district": ""}]});
    Understanding::from_answer(&good).unwrap();
    for (bad, why) in [
        (serde_json::json!({"category": "traffic"}), "summary"),
        (
            serde_json::json!({"category": "rumour", "summary": "x", "status": "ongoing", "needs_location": false, "mentions": []}),
            "rumour",
        ),
        (
            serde_json::json!({"category": "traffic", "summary": " ", "status": "ongoing", "needs_location": false, "mentions": []}),
            "summary",
        ),
        (
            serde_json::json!({"category": "traffic", "summary": "x", "status": "ongoing", "needs_location": false,
            "mentions": [{"place": "cầu", "role": "nearby", "district": ""}]}),
            "nearby",
        ),
    ] {
        let err = Understanding::from_answer(&bad).unwrap_err().to_string();
        assert!(err.contains(why), "{err}");
    }
}
