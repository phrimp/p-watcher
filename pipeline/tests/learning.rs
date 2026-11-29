//! Slice 2.12, the learning loop (pipeline spec, "Decision engine": Learner, Validator), on
//! the government page's real alerts of the soak (corpus/inbox/alerts-20261110.jsonl): four
//! "bà con (ai) đang ở X chú ý" alerts the LLM answered alike. The LLM is a local stand-in:
//! it writes the rule (write_rule) and gives the understand answers the rule is tried and
//! audited against.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Duration;
use common::{Canned, FakeClaude, FakeClock, TestDb, config_with_llm, message, soak_now};
use observe_pipeline::engine::{EngineSettings, Learning};
use observe_pipeline::learner::{Outcome, learn};
use observe_pipeline::llm::LlmConfig;
use observe_pipeline::stages::PassThrough;
use observe_pipeline::{Pipeline, State};
use serde_json::{Value, json};

/// The four alerts: (external id, the place they name).
const ALERTS: [(&str, &str); 4] = [
    ("1626979609466813", "Thanh Hóa"),
    ("1627910592707048", "Huế"),
    ("1627738442724263", "Đắk Lắk"),
    ("1627635729401201", "Gia Lai"),
];

/// The rule the stand-in writes: the alert format, its province as the area.
fn rule_json() -> Value {
    json!({
        "match": {"regex": "^(ba con )?ai dang o\\b.*\\bchu y"},
        "extract": {"place": {"regex": "đang ở (?P<v>[^\\n!]+?) chú ý", "case": "title"}},
        "output": {"category": "weather", "status": "ongoing", "needs_location": false,
                   "summary": "Cảnh báo người dân đang ở {place}",
                   "mentions": [{"place": "{place}", "role": "area"}]}
    })
}

fn answer(place: &str) -> Value {
    json!({"category": "weather", "status": "ongoing", "needs_location": false,
           "summary": format!("Cảnh báo người dân ở {place} chú ý mưa lũ"),
           "mentions": [{"place": place, "role": "area", "district": ""}]})
}

fn registry() -> observe_pipeline::sources::Registry {
    let path = common::config_dir().join("sources.yaml");
    observe_pipeline::sources::Registry::from_bytes(&path, std::fs::read(&path).unwrap()).unwrap()
}

fn learning(min_examples: usize) -> Learning {
    Learning {
        min_examples,
        ..EngineSettings::from_file(&common::config_dir().join("engine.yaml"))
            .unwrap()
            .learning
    }
}

/// The alerts taken in and normalized (the stages after normalizing let through).
async fn alerts(db: &TestDb, clock: &FakeClock) -> Vec<i64> {
    db.load_inbox("alerts-20261110").await;
    observe_pipeline::intake::intake(&db.pipeline, clock)
        .await
        .unwrap();
    let mut pipeline = Pipeline::with_config(&common::config_dir()).unwrap();
    for (name, from, to) in [
        ("gate", State::Normalized, State::Accepted),
        ("dedupe", State::Accepted, State::Canonical),
        ("understand", State::Canonical, State::Understood),
        ("resolve", State::Understood, State::Resolved),
        ("assemble", State::Resolved, State::Assembled),
        ("publish", State::Assembled, State::Published),
    ] {
        pipeline = pipeline
            .replace(Arc::new(PassThrough::new(name, from, to)))
            .unwrap();
    }
    pipeline.run_until_idle(&db.pipeline, clock).await.unwrap();
    let mut ids = Vec::new();
    for (external_id, _) in ALERTS {
        let id: i64 = sqlx::query_scalar("SELECT id FROM ingest.raw_items WHERE external_id = $1")
            .bind(external_id)
            .fetch_one(&db.admin)
            .await
            .unwrap();
        ids.push(id);
    }
    ids
}

/// The LLM's answers for the alerts, as the understand stage keeps them (one signature).
async fn examples(db: &TestDb, ids: &[i64], answers: &[Value]) {
    for (id, output) in ids.iter().zip(answers) {
        sqlx::query(
            "INSERT INTO pipeline.examples (task, raw_item_id, signature, output, decided_by, confidence, created_at)
             VALUES ('understand', $1, 'fb.thongtinchinhphu|ba con ai dang o <place> chu y', $2,
                     'llm:claude-opus-5-5@understand/4', 0.9, now())",
        )
        .bind(id)
        .bind(output)
        .execute(&db.admin)
        .await
        .unwrap();
    }
}

fn with_write_rule(name: &str, url: &str) -> std::path::PathBuf {
    let dir = config_with_llm(name, url, 5.0, 0);
    let mut llm = std::fs::read_to_string(dir.join("llm.yaml")).unwrap();
    llm.push_str("  write_rule: {model: claude-opus-5-5, effort: low, max_tokens: 4000, prompt: '1', confidence_threshold: 0.7}\n");
    std::fs::write(dir.join("llm.yaml"), llm).unwrap();
    dir
}

async fn writes(rule: Value) -> FakeClaude {
    FakeClaude::serve(Arc::new(move |_| {
        let text = json!({"rule": rule.to_string(), "confidence": 0.9}).to_string();
        Canned::ok(message("claude-opus-5-5", &text, "end_turn"))
    }))
    .await
}

#[tokio::test]
async fn agreeing_answers_become_a_shadow_rule_the_llm_writes() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let ids = alerts(&db, &clock).await;
    examples(&db, &ids, &ALERTS.map(|(_, place)| answer(place))).await;
    let claude = writes(rule_json()).await;
    let config = with_write_rule("learn", &claude.url);
    let llm = LlmConfig::new(&config.join("llm.yaml"));

    // Fewer agreeing answers than needed: nothing proposed.
    let report = learn(
        &db.pipeline,
        &learning(5),
        &llm,
        &registry(),
        &[],
        clock.now_minus(Duration::zero()),
    )
    .await
    .unwrap();
    assert!(report.is_empty());
    assert!(claude.sent().is_empty());

    let report = learn(
        &db.pipeline,
        &learning(4),
        &llm,
        &registry(),
        &[],
        clock.now_minus(Duration::zero()),
    )
    .await
    .unwrap();
    let [(signature, Outcome::Shadow(id))] = report.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(signature, "fb.thongtinchinhphu|ba con ai dang o <place> chu y");
    assert!(id.starts_with("learned.fb.thongtinchinhphu."));
    let (state, scope, provenance): (String, String, Value) =
        sqlx::query_as("SELECT state, scope_value, provenance FROM pipeline.rules WHERE id = $1")
            .bind(id)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    assert_eq!(
        (state.as_str(), scope.as_str()),
        ("shadow", "fb.thongtinchinhphu")
    );
    assert_eq!(provenance["author"], "llm:claude-opus-5-5@write_rule/1");
    assert_eq!(provenance["examples"].as_array().unwrap().len(), 4);
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM pipeline.rule_events WHERE rule_id = $1 ORDER BY id")
            .bind(id)
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(events, ["proposed", "validated"]);
    // The examples were shown to the LLM, the item text in the question.
    let sent = claude.sent()[0].1["messages"].to_string();
    assert!(sent.contains("ba con ai dang o dak lak chu y"), "{sent}");

    // A rule is learned once per signature.
    let again = learn(
        &db.pipeline,
        &learning(4),
        &llm,
        &registry(),
        &[],
        clock.now_minus(Duration::zero()),
    )
    .await
    .unwrap();
    assert!(again.is_empty());
}

#[tokio::test]
async fn a_rule_that_doesnt_reproduce_its_examples_or_the_golden_set_is_retired() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let ids = alerts(&db, &clock).await;
    examples(&db, &ids, &ALERTS.map(|(_, place)| answer(place))).await;
    // A rule that reproduces its examples but disagrees with a golden item of its source.
    let golden_input = observe_pipeline::learner::RuleInputOwned {
        source_id: "fb.thongtinchinhphu".into(),
        platform: "facebook_page".into(),
        folded: "ba con ai dang o lam dong chu y".into(),
        expanded: "bà con ai đang ở lâm đồng chú ý".into(),
        has_admin_names: true,
        tokens: Default::default(),
    };
    let mut label = observe_pipeline::understanding::Understanding::from_answer(&answer("Lâm Đồng")).unwrap();
    label.category = "notice".into();
    let rule: observe_pipeline::rules::Rule = serde_json::from_value(json!({
        "id": "learned.test", "task": "understand", "scope": {"source": "fb.thongtinchinhphu"}, "confidence": 0.9,
        "match": rule_json()["match"], "extract": rule_json()["extract"], "output": rule_json()["output"],
    }))
    .unwrap();
    let examples = observe_pipeline::learner::candidates(&db.pipeline, &learning(1))
        .await
        .unwrap();
    let group = examples.values().next().unwrap();
    let why = observe_pipeline::learner::validate(&rule, group, &[(golden_input, label)]).unwrap();
    assert!(why.unwrap().contains("disagrees with the golden set on 1"));

    // The stand-in gets the category wrong.
    let mut wrong = rule_json();
    wrong["output"]["category"] = json!("notice");
    let claude = writes(wrong).await;
    let config = with_write_rule("reject", &claude.url);
    let llm = LlmConfig::new(&config.join("llm.yaml"));

    let report = learn(
        &db.pipeline,
        &learning(4),
        &llm,
        &registry(),
        &[],
        clock.now_minus(Duration::zero()),
    )
    .await
    .unwrap();
    let [(_, Outcome::Rejected(id, why))] = report.as_slice() else {
        panic!("{report:?}");
    };
    assert!(why.contains("does not reproduce 4 of its 4 examples"), "{why}");
    let state: String = sqlx::query_scalar("SELECT state FROM pipeline.rules WHERE id = $1")
        .bind(id)
        .fetch_one(&db.admin)
        .await
        .unwrap();
    assert_eq!(state, "retired");
}

#[tokio::test]
async fn a_shadow_rule_is_tried_approved_audited_and_demoted_when_it_goes_wrong() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let ids = alerts(&db, &clock).await;
    // The rule in shadow, as the learner leaves it.
    let rule: observe_pipeline::rules::Rule = serde_json::from_value(json!({
        "id": "learned.fb.thongtinchinhphu.test", "task": "understand",
        "scope": {"source": "fb.thongtinchinhphu"}, "confidence": 0.9,
        "match": rule_json()["match"], "extract": rule_json()["extract"], "output": rule_json()["output"],
    }))
    .unwrap();
    let mut conn = db.pipeline.acquire().await.unwrap();
    observe_pipeline::rule_store::add_learned(
        &mut conn,
        &rule,
        "shadow",
        json!({"author": "test"}),
        soak_now(),
    )
    .await
    .unwrap();
    drop(conn);

    // The stand-in LLM answers the alerts like the rule (agreeing), later otherwise.
    let agree = Arc::new(AtomicBool::new(true));
    let agreeing = agree.clone();
    let claude = FakeClaude::serve(Arc::new(move |(_, body): &common::Recorded| {
        let text = body["messages"].to_string();
        let place = ALERTS
            .iter()
            .map(|(_, p)| *p)
            .find(|p| text.to_uppercase().contains(&p.to_uppercase()))
            .unwrap_or("Huế");
        let mut a = answer(place);
        if !agreeing.load(Ordering::SeqCst) {
            a["category"] = json!("notice");
        }
        a["confidence"] = json!(0.9);
        Canned::ok(message("claude-opus-5-5", &a.to_string(), "end_turn"))
    }))
    .await;
    let config = config_with_llm("shadow", &claude.url, 5.0, 0);
    // Every active rule's item audited, and two audits enough to judge.
    let engine = std::fs::read_to_string(config.join("engine.yaml"))
        .unwrap()
        .replace("audit_rate: 0.05", "audit_rate: 1.0")
        .replace("audit_rate_first_week: 0.10", "audit_rate_first_week: 1.0")
        .replace("demote_after_audits: 10", "demote_after_audits: 2");
    std::fs::write(config.join("engine.yaml"), engine).unwrap();
    let pipeline = understanding_only(&config);
    reset(&db, &ids).await;
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    // Shadow: the LLM decided, the rule was tried on each alert and agreed.
    let shadow: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT raw_item_id, agreed FROM pipeline.rule_audits WHERE kind = 'shadow' ORDER BY raw_item_id",
    )
    .fetch_all(&db.admin)
    .await
    .unwrap();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(shadow, sorted.iter().map(|id| (*id, true)).collect::<Vec<_>>());
    let ready = observe_pipeline::rule_store::ready(&db.pipeline, 4, 0.95)
        .await
        .unwrap();
    assert_eq!(ready, std::slice::from_ref(&rule.id));

    // A person approves it: it decides the alerts now, and audits them.
    // Not yet at the bar of 20 trial items: refused without --force.
    let refused = observe_pipeline::rule_store::approve(
        &db.pipeline,
        &rule.id,
        "human:tester",
        (20, 0.95),
        false,
        soak_now(),
    )
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains("4 of 4 trial items agreed"),
        "{refused}"
    );
    observe_pipeline::rule_store::approve(
        &db.pipeline,
        &rule.id,
        "human:tester",
        (4, 0.95),
        false,
        soak_now(),
    )
    .await
    .unwrap();
    // The LLM, under another prompt (a new answer, not the earlier one), now disagrees.
    agree.store(false, Ordering::SeqCst);
    let llm = std::fs::read_to_string(config.join("llm.yaml"))
        .unwrap()
        .replace("prompt: '1'", "prompt: '2'");
    std::fs::write(config.join("llm.yaml"), llm).unwrap();
    clock.advance(Duration::minutes(2));
    reset(&db, &ids[..2]).await;
    pipeline.run_until_idle(&db.pipeline, &clock).await.unwrap();

    let decided: Vec<String> = sqlx::query_scalar(
        "SELECT decided_by FROM pipeline.understandings WHERE raw_item_id = ANY($1) ORDER BY raw_item_id",
    )
    .bind(&ids[..2])
    .fetch_all(&db.admin)
    .await
    .unwrap();
    assert!(
        decided
            .iter()
            .all(|d| d.starts_with("rule:learned.fb.thongtinchinhphu.test@")),
        "{decided:?}"
    );
    let audits: Vec<bool> =
        sqlx::query_scalar("SELECT agreed FROM pipeline.rule_audits WHERE kind = 'audit'")
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(audits, [false, false]);
    // Two audits, none agreeing: back to shadow.
    let state: String = sqlx::query_scalar("SELECT state FROM pipeline.rules WHERE id = $1")
        .bind(&rule.id)
        .fetch_one(&db.admin)
        .await
        .unwrap();
    assert_eq!(state, "shadow");
    // Back in shadow as a new version: its trial starts afresh, so it isn't ready.
    assert!(
        observe_pipeline::rule_store::ready(&db.pipeline, 1, 0.0)
            .await
            .unwrap()
            .is_empty()
    );
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM pipeline.rule_events WHERE rule_id = $1 ORDER BY id")
            .bind(&rule.id)
            .fetch_all(&db.admin)
            .await
            .unwrap();
    assert_eq!(events, ["approved", "demoted"]);
}

/// The configured pipeline from understand on, the rest let through.
fn understanding_only(config: &std::path::Path) -> Pipeline {
    let mut pipeline = Pipeline::with_config(config).unwrap();
    for (name, from, to) in [
        ("gate", State::Normalized, State::Accepted),
        ("dedupe", State::Accepted, State::Canonical),
        ("resolve", State::Understood, State::Resolved),
        ("assemble", State::Resolved, State::Assembled),
        ("publish", State::Assembled, State::Published),
    ] {
        pipeline = pipeline
            .replace(Arc::new(PassThrough::new(name, from, to)))
            .unwrap();
    }
    pipeline
}

/// Sends the items back to be understood again.
async fn reset(db: &TestDb, ids: &[i64]) {
    sqlx::query("UPDATE pipeline.item_states SET state = 'canonical' WHERE raw_item_id = ANY($1)")
        .bind(ids)
        .execute(&db.admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_answer_given_with_context_is_not_an_example_for_a_rule() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let ids = alerts(&db, &clock).await;
    // The first alert was understood with a comment attached: its place may come from the
    // comment, which a rule (reading the item's text) can't see.
    sqlx::query(
        "INSERT INTO pipeline.item_contexts (raw_item_id, context_raw_item_id, kind, request_id, round, attached_at)
         VALUES ($1, $1, 'comment', 0, 0, now() - interval '1 hour')",
    )
    .bind(ids[0])
    .execute(&db.admin)
    .await
    .unwrap();
    examples(&db, &ids, &ALERTS.map(|(_, place)| answer(place))).await;

    let groups = observe_pipeline::learner::candidates(&db.pipeline, &learning(1))
        .await
        .unwrap();
    let items: Vec<i64> = groups.values().flatten().map(|e| e.raw_item_id).collect();
    assert_eq!(items.len(), ids.len() - 1);
    assert!(!items.contains(&ids[0]));
}

#[test]
fn a_plate_or_phone_in_an_examples_folded_text_is_masked_like_in_its_expanded_text() {
    // The plate post's wording in the shape of the read model's scene (format: a plate and
    // a reserved number); folded, the plate is in lower case.
    let expanded = "Xe ô tô biển số 51F-123.45 va chạm trên đường Nguyễn Hữu Cảnh, gọi 0900 000 016";
    let example = observe_pipeline::learner::Example {
        id: 1,
        raw_item_id: 1,
        output: serde_json::from_value(json!({"category": "news/traffic", "summary": "Va chạm",
            "mentions": [], "status": "info", "needs_location": false}))
        .unwrap(),
        source_id: "fb.sgct1".into(),
        platform: "facebook_page".into(),
        folded: observe_pipeline::normalize::fold(expanded),
        expanded: expanded.into(),
        display: expanded.into(),
        has_admin_names: false,
    };

    let block = observe_pipeline::learner::examples_block(&[example]);

    assert!(!block.contains("123") && !block.contains("0900"), "{block}");
    assert!(block.contains("folded: xe o to bien so [bien so 1]"), "{block}");
    assert!(block.contains("expanded: Xe ô tô biển số [biển số 1]"), "{block}");
}

/// A room listing in the Threads trial's shape (format item: reserved numbers, invented
/// name and address), and its answer as `understand/5` gives it.
const ROOM: &str = "Phòng trọ trống ở phường Bình Thạnh, có máy lạnh. Gọi chị Lan 0900 000 021, \
                    thư về phongtro.lan@example.vn";

fn room_answer() -> Value {
    json!({"group": "classified", "category": "classified/rental", "summary": "Phòng trọ cho thuê",
           "mentions": [], "status": "info", "needs_location": false,
           "people": [{"name": "Chị Lan", "role": "landlord", "contacts": [
               {"kind": "phone", "value": "[số điện thoại 1]"},
               {"kind": "email", "value": "[email 1]"}]}]})
}

/// A listing rule, its people's contacts as given.
fn room_rule(contacts: Value) -> observe_pipeline::rules::Rule {
    serde_json::from_value(json!({
        "id": "learned.threads.rooms", "task": "understand", "scope": {"source": "threads.recent-tphcm"},
        "confidence": 0.9,
        "match": {"contains": ["phong tro trong"]},
        "extract": {"owner": {"regex": "gọi (?P<v>chị [^ ]+)", "case": "title"}},
        "output": {"category": "classified/rental", "status": "info", "needs_location": false,
                   "summary": "Phòng trọ cho thuê", "mentions": [],
                   "people": [{"name": "{owner}", "role": "landlord", "contacts": contacts}]}
    }))
    .unwrap()
}

fn room_example() -> observe_pipeline::learner::Example {
    let normalizer =
        observe_pipeline::normalize::Normalizer::from_file(&common::config_dir().join("normalizer.yaml"))
            .unwrap();
    let n = normalizer.normalize(&observe_pipeline::normalize::Input {
        title: None,
        text: Some(ROOM),
        published_at: None,
        fetched_at: soak_now(),
    });
    observe_pipeline::learner::Example {
        id: 1,
        raw_item_id: 1,
        output: observe_pipeline::understanding::Understanding::from_answer(&room_answer()).unwrap(),
        source_id: "threads.recent-tphcm".into(),
        platform: "threads".into(),
        folded: n.folded_text,
        expanded: n.expanded_text,
        display: n.display_text,
        has_admin_names: false,
    }
}

#[test]
fn a_listing_rule_must_give_its_examples_people_and_contacts() {
    let both = json!([{"every": "phone", "kind": "phone"}, {"every": "email", "kind": "email"}]);
    let phone_only = json!([{"every": "phone", "kind": "phone"}]);

    let kept = observe_pipeline::learner::validate(&room_rule(both), &[room_example()], &[]).unwrap();
    let dropped =
        observe_pipeline::learner::validate(&room_rule(phone_only), &[room_example()], &[]).unwrap();

    assert_eq!(kept, None);
    assert!(
        dropped
            .unwrap()
            .contains("does not reproduce 1 of its 1 examples")
    );
}

#[test]
fn the_golden_check_compares_people() {
    let phone_only = room_rule(json!([{"every": "phone", "kind": "phone"}]));
    let example = room_example();
    // The rule's own example, answered without the email, passes; the golden label of the
    // same listing, with the email, doesn't.
    let mut example_without_email = example.clone();
    let mut answer = room_answer();
    answer["people"][0]["contacts"] = json!([{"kind": "phone", "value": "[số điện thoại 1]"}]);
    example_without_email.output =
        observe_pipeline::understanding::Understanding::from_answer(&answer).unwrap();
    // The golden item as the validator reads it: its inbox row normalized and masked.
    let golden_item = observe_pipeline::eval::GoldenItem {
        fixture: "threads-format".into(),
        reference: json!(1),
        title: "a room listing (format item)".into(),
        human_checked: true,
        in_hcmc: true,
        label: example.output.clone(),
        private: false,
        row: observe_pipeline::eval::InboxRow {
            source_id: example.source_id.clone(),
            title: None,
            text: Some(ROOM.into()),
            published_at: None,
            fetched_at: soak_now(),
            golden_fixture: "threads-format".into(),
            golden_item: json!(1),
        },
    };
    let normalizer =
        observe_pipeline::normalize::Normalizer::from_file(&common::config_dir().join("normalizer.yaml"))
            .unwrap();
    let golden = observe_pipeline::learner::golden_inputs(&[golden_item], &normalizer, &registry());

    let failure =
        observe_pipeline::learner::validate(&phone_only, &[example_without_email], &golden).unwrap();

    let failure = failure.unwrap();
    assert!(
        failure.contains("disagrees with the golden set on 1"),
        "{failure}"
    );
    assert!(failure.contains("people"), "{failure}");
}

#[test]
fn a_learned_template_for_classified_without_people_extraction_fails_validation() {
    let mut rule = room_rule(json!([]));
    rule.output.as_object_mut().unwrap().remove("people");

    let err = observe_pipeline::learner::validate(&rule, &[room_example()], &[]).unwrap_err();

    assert!(err.to_string().contains("must extract people"), "{err}");
}

#[test]
fn a_rule_never_reproduces_an_answer_that_proposes_a_category() {
    // A rule for the group's other learned from answers that propose a category would
    // file such items there for good, the proposal lost.
    let mut answer = room_answer();
    answer["category"] = json!("classified/other");
    answer["proposed_category"] = json!({"slug": "pet_care", "label_vi": "Thú cưng", "label_en": "Pet care"});
    let mut example = room_example();
    example.output = observe_pipeline::understanding::Understanding::from_answer(&answer).unwrap();
    let mut rule =
        room_rule(json!([{"every": "phone", "kind": "phone"}, {"every": "email", "kind": "email"}]));
    rule.output["category"] = json!("classified/other");

    let failure = observe_pipeline::learner::validate(&rule, &[example.clone()], &[]).unwrap();

    assert!(
        failure
            .unwrap()
            .contains("does not reproduce 1 of its 1 examples")
    );
    // Without the proposal, the same rule reproduces it.
    example.output.proposed_category = None;
    assert_eq!(
        observe_pipeline::learner::validate(&rule, &[example], &[]).unwrap(),
        None
    );
}

#[tokio::test]
async fn an_answer_that_proposes_a_category_is_not_an_example_for_a_rule() {
    let db = TestDb::new().await;
    let clock = FakeClock::at(soak_now());
    let ids = alerts(&db, &clock).await;
    // The four answered as one listing format filed under classified/other; three of them
    // propose a category (waiting on the operator), one doesn't.
    let listing = |proposes: bool| {
        json!({"group": "classified", "category": "classified/other",
               "proposed_category": if proposes {
                   json!({"slug": "pet_care", "label_vi": "Thú cưng", "label_en": "Pet care"})
               } else { Value::Null },
               "summary": "Tin rao vặt", "mentions": [], "status": "info", "needs_location": false,
               "people": []})
    };
    examples(
        &db,
        &ids,
        &[listing(true), listing(true), listing(true), listing(false)],
    )
    .await;

    let groups = observe_pipeline::learner::candidates(&db.pipeline, &learning(1))
        .await
        .unwrap();

    let items: Vec<i64> = groups.values().flatten().map(|e| e.raw_item_id).collect();
    assert_eq!(items, [ids[3]]);
}
