//! Seam 2 (docs/specs/pipeline.md, Testing Decisions): the decision engine, slice 2.5.
//! Real items through the normalizer and the engine with the hand-written rules; routing by
//! scope and confidence; signatures. Labels: tests/cases/understand-alerts.yaml.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::Utc;
use observe_pipeline::engine::{EngineSettings, RuleSet, UnderstandInput, signature};
use observe_pipeline::normalize::{Input, Masker, Normalized, Normalizer, TokenMap};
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
        tokens: TokenMap::empty(),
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

#[test]
fn a_category_is_a_group_and_a_name_and_the_old_bare_ids_are_news() {
    let answer = |category: &str| {
        serde_json::json!({"category": category, "summary": "Kẹt xe", "status": "ongoing",
            "needs_location": false, "mentions": []})
    };
    // understand/4 and the answers recorded before the groups give the 8 bare ids.
    for (given, stored) in [
        ("traffic", "news/traffic"),
        ("other", "news/other"),
        ("news/traffic", "news/traffic"),
    ] {
        assert_eq!(
            Understanding::from_answer(&answer(given)).unwrap().category,
            stored
        );
    }
    // Another group's answer lists its people (understand/5), possibly none; its group
    // is its category's.
    let mut listing = answer("classified/rental");
    listing["people"] = serde_json::json!([]);
    let listing = Understanding::from_answer(&listing).unwrap();
    assert_eq!(
        (listing.group.id(), listing.category.as_str()),
        ("classified", "classified/rental")
    );
    for bad in [
        "rental",
        "gossip/rental",
        "news/",
        "news/Traffic",
        "news/traffic jam",
    ] {
        let err = Understanding::from_answer(&answer(bad)).unwrap_err().to_string();
        assert!(err.contains("category"), "{bad}: {err}");
    }
}

/// A room listing in the Threads trial's shape (format item: reserved number, invented
/// name and address).
const ROOM: &str = "Phòng trọ trống ở phường Bình Thạnh, có máy lạnh. Gọi chị Lan 0900 000 021 \
                    hoặc 0900 000 022, thư về phongtro.lan@example.vn";

const ROOMS: &str = "
id: test.rooms
task: understand
scope: global
confidence: 0.9
match: {contains: [phong tro trong]}
extract: {owner: {regex: 'gọi (?P<v>chị [^ ]+)', case: title}}
output: {category: classified/rental, status: info, needs_location: false,
         summary: 'Phòng trọ cho thuê ở phường Bình Thạnh', mentions: []}
";

const ROOMS_PEOPLE: &str = "
         people: [{name: '{owner}', role: landlord,
                   contacts: [{every: phone, kind: phone}, {every: phone, kind: zalo}, {every: email, kind: email}]}]}
";

fn with_people(rule_yaml: &str, people: &str) -> String {
    rule_yaml.replace("mentions: []}\n", &format!("mentions: [],{people}"))
}

/// The listing as the understand stage gives it to a rule: normalized, and its tokens as
/// the LLM's masking numbers them.
fn room() -> (Normalized, TokenMap) {
    let n = normalized(ROOM);
    let mut masker = Masker::default();
    masker.mask(&n.display_text);
    (n, masker.into_tokens())
}

#[test]
fn a_template_for_a_people_group_without_people_extraction_is_refused() {
    let err = RuleSet::new(vec![rule(ROOMS)], 0.8).unwrap_err().to_string();
    assert!(err.contains("test.rooms") && err.contains("people"), "{err}");
    for category in ["whats_on/event", "flagged/scam"] {
        let other = rule(&ROOMS.replace("classified/rental", category));
        let err = RuleSet::new(vec![other], 0.8).unwrap_err().to_string();
        assert!(err.contains("people"), "{category}: {err}");
    }
    // And news never extracts people.
    let news = rule(&with_people(ROOMS, ROOMS_PEOPLE).replace("classified/rental", "news/other"));
    let err = RuleSet::new(vec![news], 0.8).unwrap_err().to_string();
    assert!(err.contains("people"), "{err}");
}

#[test]
fn a_listing_template_gives_the_poster_every_phone_and_email_token_of_the_item() {
    let (n, tokens) = room();
    let set = RuleSet::new(vec![rule(&with_people(ROOMS, ROOMS_PEOPLE))], 0.8).unwrap();
    let mut input = input(&n, "threads.recent-tphcm", "threads");
    input.tokens = &tokens;

    let decided = set.decide(&input).unwrap();

    let people = serde_json::to_value(decided.output.people.unwrap()).unwrap();
    assert_eq!(
        people,
        serde_json::json!([{"name": "Chị Lan", "role": "landlord", "contacts": [
            {"kind": "phone", "value": "[số điện thoại 1]"},
            {"kind": "phone", "value": "[số điện thoại 2]"},
            {"kind": "zalo", "value": "[số điện thoại 1]"},
            {"kind": "zalo", "value": "[số điện thoại 2]"},
            {"kind": "email", "value": "[email 1]"}
        ]}])
    );
    assert_eq!(decided.output.category, "classified/rental");
}

#[test]
fn a_template_value_that_would_carry_a_real_contact_makes_the_rule_not_apply() {
    let (n, tokens) = room();
    // A Facebook "handle" captured from the text: `fb` is a real phone number, `page` a
    // word of the post.
    let with_fb = |value: &str| {
        with_people(
            &ROOMS.replace(
                "extract: {owner: {regex: 'gọi (?P<v>chị [^ ]+)', case: title}}",
                "extract: {owner: {regex: 'gọi (?P<v>chị [^ ]+)', case: title}, \
                 fb: {regex: 'hoặc (?P<v>[0-9 ]+)'}, page: {regex: 'có (?P<v>máy lạnh)'}}",
            ),
            &format!(
                "
         people: [{{name: '{{owner}}', role: landlord, contacts: [{{kind: facebook, value: '{value}'}}]}}]}}
"
            ),
        )
    };
    let decide = |yaml: &str| {
        let set = RuleSet::new(vec![rule(yaml)], 0.8).unwrap();
        let mut input = input(&n, "threads.recent-tphcm", "threads");
        input.tokens = &tokens;
        set.decide(&input)
    };

    // The same rule with a value that is no contact applies: what stops the other is the
    // phone number in it.
    let control = decide(&with_fb("{page}")).unwrap();
    assert_eq!(
        serde_json::to_value(&control.output.people.unwrap()[0].contacts).unwrap(),
        serde_json::json!([{"kind": "facebook", "value": "máy lạnh"}])
    );
    assert!(decide(&with_fb("{fb}")).is_none());
}

#[test]
fn a_summary_or_mention_that_would_carry_a_real_contact_makes_the_rule_not_apply() {
    let (n, tokens) = room();
    let rooms = with_people(
        &ROOMS.replace(
            "extract: {owner: {regex: 'gọi (?P<v>chị [^ ]+)', case: title}}",
            "extract: {owner: {regex: 'gọi (?P<v>chị [^ ]+)', case: title}, \
             phone: {regex: 'lan (?P<v>[0-9 ]+)'}, ward: {regex: 'phường (?P<v>bình thạnh)', case: title}}",
        ),
        ROOMS_PEOPLE,
    );
    let decide = |yaml: &str| {
        let set = RuleSet::new(vec![rule(yaml)], 0.8).unwrap();
        let mut input = input(&n, "threads.recent-tphcm", "threads");
        input.tokens = &tokens;
        set.decide(&input)
    };
    let with_mention = |place: &str, district: &str| {
        rooms.replace(
            "mentions: [],",
            &format!("mentions: [{{place: '{place}', role: area, district: '{district}'}}],"),
        )
    };

    // Control: the ward as a mention applies.
    assert_eq!(
        decide(&with_mention("phường {ward}", ""))
            .unwrap()
            .output
            .mentions[0]
            .place,
        "phường Bình Thạnh"
    );
    for leaky in [
        rooms.replace(
            "summary: 'Phòng trọ cho thuê ở phường Bình Thạnh'",
            "summary: 'Phòng trọ, gọi {phone}'",
        ),
        with_mention("{phone}", ""),
        with_mention("phường {ward}", "{phone}"),
    ] {
        assert!(decide(&leaky).is_none(), "{leaky}");
    }
}

#[test]
fn a_contact_shape_no_answer_can_hold_is_refused() {
    for (contact, why) in [
        ("{every: phone, kind: email}", "every phone"),
        ("{every: email, kind: zalo}", "every email"),
        ("{kind: phone, value: '{owner}'}", "tokens"),
        ("{kind: email, value: '{owner}'}", "tokens"),
    ] {
        let yaml = with_people(
            ROOMS,
            &format!(
                "
         people: [{{name: '{{owner}}', role: landlord, contacts: [{contact}]}}]}}
"
            ),
        );
        let err = RuleSet::new(vec![rule(&yaml)], 0.8).unwrap_err().to_string();
        assert!(err.contains(why), "{contact}: {err}");
    }
}
