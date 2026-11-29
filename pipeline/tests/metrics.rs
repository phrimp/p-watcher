//! `observe-pipeline metrics` as the operator reads it (pipeline spec story 25;
//! docs/specs/categories.md, "Metrics and backfill"): per source, the gate's shares, and
//! (slice K.4) what share of the items given a group went to each group.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use observe_pipeline::metrics::{SourceFigures, render};

fn figures(source: &str, items: i64, groups: [i64; 4]) -> SourceFigures {
    let [news, whats_on, classified, flagged] = groups;
    SourceFigures {
        source_id: source.into(),
        items,
        accepted: items - flagged,
        ad: 0,
        spam: flagged,
        out_of_scope: 0,
        stale: 0,
        future_time: 0,
        too_short: 0,
        empty: 0,
        news,
        whats_on,
        classified,
        flagged,
    }
}

#[test]
fn each_source_shows_the_share_of_its_grouped_items_in_each_group() {
    // A Threads search: 40 items, 20 given a group (the rest copies, or waiting): 2 news,
    // 3 to go to, 10 listings, 5 flagged. A news site: all 10 news.
    let out = render(
        &[
            figures("threads.search.city", 40, [2, 3, 10, 5]),
            figures("rss.tuoitre.thoi-su", 10, [10, 0, 0, 0]),
        ],
        7,
    );
    let groups: Vec<&str> = out.lines().skip_while(|l| !l.starts_with("groups")).collect();
    assert_eq!(
        groups,
        [
            "groups, last 7 days (share of the items given a group)",
            "source                    grouped   news whats_on classified flagged",
            "threads.search.city            20    10%      15%        50%     25%",
            "rss.tuoitre.thoi-su            10   100%       0%         0%      0%",
        ],
        "{out}"
    );
}
