//! Seam 4 (docs/specs/pipeline.md, Testing Decisions), slice 2.7: the golden-set comparison
//! (`llm eval`) at its boundary with the Claude API, a local stand-in (common::FakeClaude).
//! The items and labels are real golden items (corpus/golden, corpus/inbox/golden-items.jsonl).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};

use common::{Canned, FakeClaude, TestDb, config_with_llm, message, soak_now};
use observe_pipeline::eval::{Corpora, EvalError, EvalOptions, Outcome, command, load_golden, same_place};
use observe_pipeline::llm::ClaudeClient;

const QL22: &str = "https://tuoitre.vn/go-tung-nut-that-mat-bang-du-an-quoc-lo-22-tphcm-dan-lien-mach-100261105213801344.htm";
const CONSTITUTION: &str = "https://tuoitre.vn/tong-bi-thu-chu-tich-nuoc-chuan-bi-co-so-ly-luan-va-thuc-tien-de-nghien-cuu-de-xuat-sua-doi-tong-the-hien-phap-100261106091112098.htm";
const LAND_TAX: &str = "https://tuoitre.vn/dat-bo-hoang-se-bi-danh-thue-02-dai-bieu-lo-danh-dong-dat-dau-co-voi-dat-bo-hoang-vi-thien-tai-10026110609105948.htm";

/// A corpus root holding only the golden items of the Tuổi Trẻ recording with these links
/// (labels as committed; JSON is YAML), and every golden row.
fn corpus_with(name: &str, links: &[&str]) -> PathBuf {
    let from = common::corpus_dir();
    let root = std::env::temp_dir().join(format!("eval-corpus-{name}-{}", std::process::id()));
    std::fs::create_dir_all(root.join("golden")).unwrap();
    std::fs::create_dir_all(root.join("inbox")).unwrap();
    std::fs::copy(
        from.join("inbox/golden-items.jsonl"),
        root.join("inbox/golden-items.jsonl"),
    )
    .unwrap();
    let golden: serde_json::Value = serde_saphyr::from_str(
        &std::fs::read_to_string(from.join("golden/rss-tuoitre-20261106.yaml")).unwrap(),
    )
    .unwrap();
    let items: Vec<serde_json::Value> = links
        .iter()
        .map(|link| {
            golden["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["item"]["link"] == *link)
                .unwrap()
                .clone()
        })
        .collect();
    let subset = serde_json::json!({"fixture": golden["fixture"], "items": items});
    std::fs::write(root.join("golden/tuoitre.yaml"), subset.to_string()).unwrap();
    root
}

fn answer(category: &str, places: &[&str], confidence: f64) -> String {
    serde_json::json!({
        "category": category,
        "summary": "tóm tắt",
        "mentions": places.iter().map(|p| serde_json::json!({"place": p, "role": "site", "district": ""})).collect::<Vec<_>>(),
        "status": "ongoing",
        "needs_location": false,
        "confidence": confidence
    })
    .to_string()
}

fn options() -> EvalOptions {
    EvalOptions {
        concurrency: 1,
        ..EvalOptions::default()
    }
}

async fn eval(
    db: &TestDb,
    config: &Path,
    corpora: &Corpora,
    options: &EvalOptions,
    confirmed: bool,
) -> Result<Outcome, EvalError> {
    command(
        &db.pipeline,
        &ClaudeClient::new().unwrap(),
        config,
        corpora,
        options,
        confirmed,
        soak_now(),
    )
    .await
}

fn public(root: PathBuf) -> Corpora {
    Corpora {
        public: root,
        private: None,
    }
}

#[tokio::test]
async fn the_golden_set_is_scored_against_its_labels_with_cost_and_outcomes() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![
        // Quốc lộ 22 (labelled infrastructure; places quốc lộ 22, xã Bà Điểm, xã Hóc Môn,
        // xã Xuân Thới Sơn): right, one place of four.
        Canned::ok(message(
            "claude-opus-5-5",
            &answer("infrastructure", &["quốc lộ 22"], 0.9),
            "end_turn",
        )),
        // The constitution (labelled other): wrong, though sure.
        Canned::ok(message(
            "claude-opus-5-5",
            &answer("notice", &[], 0.8),
            "end_turn",
        )),
        // The land tax (labelled other): invalid twice.
        Canned::ok(message("claude-opus-5-5", "not json", "end_turn")),
        Canned::ok(message("claude-opus-5-5", "still not json", "end_turn")),
    ])
    .await;
    let config = config_with_llm("eval", &claude.url, 5.0, 0);
    let corpora = public(corpus_with("scored", &[QL22, CONSTITUTION, LAND_TAX]));

    let Outcome::Ran(_, report) = eval(&db, &config, &corpora, &options(), true).await.unwrap() else {
        panic!("not run");
    };
    assert_eq!(report.items, 3);
    assert_eq!((report.category.right, report.category.total), (1, 3));
    // Only Quốc lộ 22 is labelled in the city.
    assert_eq!(
        (report.category_in_city.right, report.category_in_city.total),
        (1, 1)
    );
    // The threshold is 0.7 (config_with_llm): both answers were above it.
    assert_eq!(
        (report.category_accepted.right, report.category_accepted.total),
        (1, 2)
    );
    assert_eq!(
        (report.place_precision.right, report.place_precision.total),
        (1, 1)
    );
    assert_eq!((report.place_recall.right, report.place_recall.total), (1, 4));
    assert_eq!(report.outcomes.get("ok"), Some(&2));
    assert_eq!(report.outcomes.get("invalid"), Some(&1));
    // 4 calls at (120 × 4 + 80 × 20 + 2000 × 0.2) / 1e6 = 0.00248 US$ each.
    assert!((report.cost_usd - 0.00992).abs() < 1e-9, "{}", report.cost_usd);
    assert_eq!(
        db.count(
            "SELECT count(*) FROM pipeline.llm_calls WHERE task = 'understand-eval' AND raw_item_id IS NULL"
        )
        .await,
        4
    );
    let markdown = report.markdown();
    assert!(markdown.contains("33.3% (1/3)"), "{markdown}");
    assert!(markdown.contains("Chuẩn bị cơ sở lý luận"), "{markdown}");
}

#[tokio::test]
async fn nothing_is_called_until_the_operator_confirms_the_estimate() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![]).await;
    let config = config_with_llm("estimate", &claude.url, 5.0, 0);
    let corpora = public(corpus_with("estimate", &[QL22, CONSTITUTION]));

    let Outcome::Estimated(estimate) = eval(&db, &config, &corpora, &options(), false).await.unwrap() else {
        panic!("ran without confirmation");
    };
    assert_eq!(estimate.items, 2);
    assert!(estimate.cost_usd > 0.0);
    assert!(claude.sent().is_empty());
}

#[tokio::test]
async fn a_prompt_version_and_effort_given_on_the_command_line_are_used() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![Canned::ok(message(
        "claude-opus-5-5",
        &answer("other", &[], 0.9),
        "end_turn",
    ))])
    .await;
    let config = config_with_llm("override", &claude.url, 5.0, 0);
    std::fs::write(config.join("prompts/understand/2.md"), "Prompt version two.").unwrap();
    let corpora = public(corpus_with("override", &[CONSTITUTION]));
    let options = EvalOptions {
        prompt: Some("2".into()),
        effort: Some("high".into()),
        ..options()
    };

    let Outcome::Ran(_, report) = eval(&db, &config, &corpora, &options, true).await.unwrap() else {
        panic!("not run");
    };
    assert_eq!(report.prompt, "understand/2");
    let body = &claude.sent()[0].1;
    assert_eq!(body["system"][0]["text"], "Prompt version two.");
    assert_eq!(body["output_config"]["effort"], "high");

    // A model without prices in llm.yaml can't be costed: refused before any call.
    let unpriced = EvalOptions {
        model: Some("claude-haiku-5-5".into()),
        ..options
    };
    let err = eval(&db, &config, &corpora, &unpriced, true).await.unwrap_err();
    assert!(err.to_string().contains("no prices"), "{err}");
    assert_eq!(claude.sent().len(), 1);
}

#[tokio::test]
async fn private_items_count_but_are_named_by_number_only() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![
        Canned::ok(message(
            "claude-opus-5-5",
            &answer("notice", &[], 0.9),
            "end_turn",
        )),
        Canned::ok(message(
            "claude-opus-5-5",
            &answer("notice", &[], 0.9),
            "end_turn",
        )),
    ])
    .await;
    let config = config_with_llm("private", &claude.url, 5.0, 0);
    let corpora = Corpora {
        public: corpus_with("public-half", &[CONSTITUTION]),
        // The same kind of item, read as the local corpus's.
        private: Some(corpus_with("private-half", &[LAND_TAX])),
    };

    let Outcome::Ran(_, report) = eval(&db, &config, &corpora, &options(), true).await.unwrap() else {
        panic!("not run");
    };
    assert_eq!((report.items, report.private_items), (2, 1));
    // The per-item answers hold the public item only.
    assert_eq!(report.answers.len(), 1);
    assert_eq!(report.answers[0]["label"]["category"], "news/other");
    assert_eq!(report.answers[0]["answer"]["category"], "news/notice");
    let markdown = report.markdown();
    assert!(markdown.contains("private item 1"), "{markdown}");
    assert!(!markdown.contains("Đất bỏ hoang"), "{markdown}");
    assert!(markdown.contains("Chuẩn bị cơ sở lý luận"), "{markdown}");
}

#[test]
fn every_committed_golden_item_loads_with_its_inbox_row() {
    let items = load_golden(&common::corpus_dir(), false).unwrap();
    assert_eq!(items.len(), 305);
    assert!(
        items
            .iter()
            .all(|i| i.row.title.is_some() || i.row.text.is_some())
    );
    if let Some(local) = common::corpus_local_dir() {
        assert_eq!(load_golden(&local, true).unwrap().len(), 30);
    }
}

#[test]
fn a_place_matches_when_one_names_it_within_the_other() {
    assert!(same_place("Thủ Thiêm", "cầu Thủ Thiêm"));
    assert!(same_place("quốc lộ 22", "Quốc lộ 22"));
    assert!(!same_place("Bến Thành", "Đức Nhuận"));
    assert!(!same_place("", "Đức Nhuận"));
}

#[tokio::test]
async fn a_run_that_would_pass_the_daily_cap_is_refused_before_any_call() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![]).await;
    // A cap of a hundredth of a cent: below any estimate.
    let config = config_with_llm("eval-cap", &claude.url, 0.0001, 0);
    let corpora = public(corpus_with("cap", &[QL22, CONSTITUTION]));

    let err = eval(&db, &config, &corpora, &options(), true).await.unwrap_err();
    assert!(matches!(err, EvalError::OverBudget { .. }), "{err}");
    assert!(claude.sent().is_empty());
}

#[tokio::test]
async fn a_refused_key_stops_the_run_at_once() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![Canned::status(401, vec![])]).await;
    let config = config_with_llm("eval-key", &claude.url, 5.0, 0);
    let corpora = public(corpus_with("key", &[QL22, CONSTITUTION, LAND_TAX]));

    let err = eval(&db, &config, &corpora, &options(), true).await.unwrap_err();
    assert!(matches!(err, EvalError::Unavailable(_)), "{err}");
    assert_eq!(claude.sent().len(), 1);
}

#[tokio::test]
async fn an_eval_with_llm_yamls_own_settings_records_their_hash() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![Canned::ok(message(
        "claude-opus-5-5",
        &answer("other", &[], 0.9),
        "end_turn",
    ))])
    .await;
    let config = config_with_llm("eval-hash", &claude.url, 5.0, 0);
    let corpora = public(corpus_with("hash", &[CONSTITUTION]));
    eval(&db, &config, &corpora, &options(), true).await.unwrap();

    let llm_yaml = config.join("llm.yaml");
    let settings =
        observe_pipeline::llm::LlmSettings::from_bytes(&llm_yaml, std::fs::read(&llm_yaml).unwrap()).unwrap();
    let recorded: String = sqlx::query_scalar("SELECT settings_hash FROM pipeline.llm_calls")
        .fetch_one(&db.admin)
        .await
        .unwrap();
    assert_eq!(recorded, settings.hash);
}

#[tokio::test]
async fn only_checked_with_nothing_checked_says_how_to_mark_an_item_checked() {
    let db = TestDb::new().await;
    let claude = FakeClaude::start(vec![]).await;
    let config = config_with_llm("eval-checked", &claude.url, 5.0, 0);
    let corpora = public(corpus_with("checked", &[QL22]));
    let only_checked = EvalOptions {
        only_checked: true,
        ..options()
    };

    let err = eval(&db, &config, &corpora, &only_checked, false)
        .await
        .unwrap_err();
    assert!(matches!(err, EvalError::NoneChecked), "{err}");
    assert!(err.to_string().contains("human_checked: true"));
}

#[tokio::test]
async fn understand_5_is_scored_on_group_category_and_contacts_for_the_new_groups() {
    let db = TestDb::new().await;
    // The constitution item's row given a room listing's text (a format item: reserved
    // numbers, invented names), labelled classified/rental with its landlord's phone and
    // email; Quốc lộ 22 stays news (infrastructure).
    let corpora = public(corpus_with("groups", &[QL22, CONSTITUTION]));
    let rows_path = corpora.public.join("inbox/golden-items.jsonl");
    let rows: Vec<String> = std::fs::read_to_string(&rows_path)
        .unwrap()
        .lines()
        .map(|line| {
            let mut row: serde_json::Value = serde_json::from_str(line).unwrap();
            if row["golden_item"]["link"] == CONSTITUTION {
                row["title"] = serde_json::Value::Null;
                row["text"] = serde_json::json!(
                    "Phòng trọ trống ở phường Bình Thạnh, Sài Gòn: có máy lạnh, gác lửng. \
                     Gọi chị Lan 0900 000 021 hoặc gửi thư về phongtro.lan@example.vn"
                );
            }
            row.to_string()
        })
        .collect();
    std::fs::write(&rows_path, rows.join("\n")).unwrap();
    let golden_path = corpora.public.join("golden/tuoitre.yaml");
    let mut golden: serde_json::Value =
        serde_saphyr::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();
    golden["items"][1]["label"] = serde_json::json!({
        "group": "classified", "category": "classified/rental", "summary": "Phòng trọ cho thuê ở phường Bình Thạnh",
        "mentions": [{"place": "phường Bình Thạnh", "role": "area", "district": ""}],
        "status": "info", "needs_location": false,
        "people": [{"name": "chị Lan", "role": "landlord", "contacts": [
            {"kind": "phone", "value": "[số điện thoại 1]"}, {"kind": "email", "value": "[email 1]"}]}]
    });
    std::fs::write(&golden_path, golden.to_string()).unwrap();

    let news = serde_json::json!({
        "group": "news", "category": "news/infrastructure", "proposed_category": null, "summary": "tóm tắt",
        "mentions": [{"place": "quốc lộ 22", "role": "site", "district": ""}], "status": "ongoing",
        "needs_location": false, "people": [], "confidence": 0.9
    });
    // The listing's phone given to the landlord, its email left out.
    let listing = serde_json::json!({
        "group": "classified", "category": "classified/rental", "proposed_category": null,
        "summary": "Phòng trọ cho thuê ở phường Bình Thạnh", "mentions": [], "status": "info",
        "needs_location": false, "confidence": 0.9,
        "people": [{"name": "chị Lan", "role": "landlord", "contacts": [{"kind": "phone", "value": "[số điện thoại 1]"}]}]
    });
    let claude = FakeClaude::start(vec![
        Canned::ok(message("claude-opus-5-5", &news.to_string(), "end_turn")),
        Canned::ok(message("claude-opus-5-5", &listing.to_string(), "end_turn")),
    ])
    .await;
    let config = config_with_llm("eval-groups", &claude.url, 5.0, 0);
    let options = EvalOptions {
        prompt: Some("5".into()),
        ..options()
    };
    let Outcome::Ran(_, report) = eval(&db, &config, &corpora, &options, true).await.unwrap() else {
        panic!("not run");
    };

    let share = |s: observe_pipeline::eval::Share| (s.right, s.total);
    assert_eq!(share(report.category_news), (1, 1));
    assert_eq!(share(report.group), (2, 2));
    assert_eq!(share(report.group_new), (1, 1));
    assert_eq!(share(report.category_new), (1, 1));
    assert_eq!(share(report.contacts_recall), (1, 2));
    let markdown = report.markdown();
    assert!(
        markdown.contains("| Contacts recall (their tokens given to someone) | 50.0% (1/2) |"),
        "{markdown}"
    );
    // The listing was asked with its ad signals as a hint, its contacts masked.
    let sent = claude.sent();
    let user = sent[1].1["messages"][0]["content"].as_str().unwrap();
    assert!(
        user.contains("ad signals: phone\n") && !user.contains("0900"),
        "{user}"
    );
}
