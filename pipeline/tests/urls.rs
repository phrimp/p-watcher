//! Target URL normalization on the cases shared with ingestion (tests/cases/urls.yaml).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use observe_pipeline::urls::{links_in, normalize};

#[derive(serde::Deserialize)]
struct Case {
    #[serde(rename = "in")]
    input: String,
    out: Option<String>,
}

#[test]
fn shared_url_cases() {
    let dir = std::env::var("OBSERVE_SHARED_CASES_DIR").unwrap_or_else(|_| "../tests/cases".to_string());
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("urls.yaml")).unwrap();
    let cases: Vec<Case> = serde_saphyr::from_str(&text).unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        assert_eq!(normalize(&case.input), case.out, "{}", case.input);
    }
}

#[test]
fn links_in_a_post_are_found_without_trailing_punctuation_or_repeats() {
    let text = "Xem chi tiết: https://vnexpress.net/a-5140178.html. Hoặc (https://vnexpress.net/a-5140178.html?utm_source=fb), \
                và https://www.facebook.com/tintucvtv24/posts/123!";
    assert_eq!(
        links_in(text),
        [
            "https://vnexpress.net/a-5140178.html",
            "https://www.facebook.com/tintucvtv24/posts/123",
        ]
    );
}
