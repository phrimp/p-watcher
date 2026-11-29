//! Seam 2 (slice 2.9): a story's lifecycle from its members (pipeline spec, "Story
//! assembler": lifecycle and corroboration), on worked examples; and (slice K.4) by its
//! group: a listing's reposts keep it live, an event lives from its start
//! (docs/specs/categories.md, "Story assembly, lifetimes and publishing").
#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{DateTime, Duration, TimeZone, Utc};
use observe_pipeline::categories::Group;
use observe_pipeline::stories::{Member, lifecycle, story_lifecycle};

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 3, hour, minute, 0).unwrap()
}

fn member(id: i64, time: DateTime<Utc>, source: &str, trust: &str, status: &str) -> Member {
    Member {
        raw_item_id: id,
        time,
        source_id: source.into(),
        trust: trust.into(),
        status: status.into(),
    }
}

const LIFETIME: Duration = Duration::minutes(90);

#[test]
fn one_sources_reports_stay_emerging_and_live_a_lifetime_after_the_last() {
    let members = [
        member(2, at(8, 30), "fb.cauduongvietnam", "outlet", "ongoing"),
        member(1, at(7, 0), "fb.cauduongvietnam", "outlet", "ongoing"),
    ];
    let life = lifecycle(&members, LIFETIME).unwrap();
    assert_eq!(life.state, "emerging");
    assert_eq!((life.first_seen, life.last_seen), (at(7, 0), at(8, 30)));
    assert_eq!(life.expires_at, at(10, 0));
    assert_eq!((life.sources, life.official, life.confirmed_at), (1, false, None));
}

#[test]
fn a_second_independent_source_confirms_and_a_later_report_updates() {
    let outlet = member(1, at(7, 24), "rss.vnexpress.thoi-su", "outlet", "info");
    let page = member(2, at(7, 47), "fb.sgct1", "community", "info");
    let life = lifecycle(&[outlet.clone(), page.clone()], LIFETIME).unwrap();
    assert_eq!(
        (life.state, life.confirmed_at, life.sources),
        ("confirmed", Some(at(7, 47)), 2)
    );

    let later = member(3, at(9, 11), "fb.sgct1", "community", "info");
    let life = lifecycle(&[outlet, page, later], LIFETIME).unwrap();
    assert_eq!(
        (life.state, life.confirmed_at, life.sources),
        ("updating", Some(at(7, 47)), 2)
    );
}

#[test]
fn an_official_source_confirms_alone() {
    let life = lifecycle(
        &[member(1, at(4, 42), "fb.thongtinchinhphu", "official", "info")],
        LIFETIME,
    )
    .unwrap();
    assert_eq!(
        (life.state, life.official, life.confirmed_at),
        ("confirmed", true, Some(at(4, 42)))
    );
}

#[test]
fn reports_that_it_is_over_make_it_resolving_until_a_lifetime_after_the_first_of_them() {
    let jam = member(1, at(7, 0), "web.vovgiaothong", "outlet", "ongoing");
    let cleared = member(2, at(8, 0), "fb.atgt-vhgt", "community", "resolved");
    let again = member(3, at(8, 20), "web.vovgiaothong", "outlet", "resolved");
    let life = lifecycle(&[jam.clone(), cleared.clone(), again.clone()], LIFETIME).unwrap();
    assert_eq!(life.state, "resolving");
    assert_eq!(life.resolving_since, Some(at(8, 0)));
    assert_eq!(life.expires_at, at(9, 30));

    // A later report that it is going on again: live again, not resolving.
    let reopened = member(4, at(9, 0), "fb.atgt-vhgt", "community", "ongoing");
    let life = lifecycle(&[jam, cleared, again, reopened], LIFETIME).unwrap();
    assert_eq!((life.state, life.resolving_since), ("updating", None));
    assert_eq!(life.expires_at, at(10, 30));
}

#[test]
fn no_members_no_lifecycle() {
    assert!(lifecycle(&[], LIFETIME).is_none());
}

fn on(day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, day, hour, 0, 0).unwrap()
}

const THREE_DAYS: Duration = Duration::hours(72);
const A_DAY: Duration = Duration::hours(24);

#[test]
fn a_listing_reposted_lives_three_days_after_the_repost() {
    // A room posted on the 8th at 06:00, reposted (a duplicate of it) on the 9th at 12:00.
    let room = member(1, on(8, 6), "threads.recent-tphcm", "community", "info");
    let life = story_lifecycle(Group::Classified, &[room], &[on(9, 12)], THREE_DAYS).unwrap();
    assert_eq!((life.first_seen, life.last_seen), (on(8, 6), on(9, 12)));
    assert_eq!(life.expires_at, on(12, 12));
    assert_eq!((life.state, life.sources), ("emerging", 1));
}

#[test]
fn an_event_lives_a_day_after_its_start_whatever_its_reposts() {
    // An exhibition posted on the 8th at 06:00 (the answer gives no start: the post is its
    // start), reposted at 20:00: the repost is its last report, the start doesn't move.
    let exhibition = member(1, on(8, 6), "threads.recent-tphcm", "community", "planned");
    let life = story_lifecycle(Group::WhatsOn, &[exhibition], &[on(8, 20)], A_DAY).unwrap();
    assert_eq!(life.last_seen, on(8, 20));
    assert_eq!(life.expires_at, on(9, 6));
}

#[test]
fn a_news_storys_copies_count_as_spread_not_as_reports() {
    let report = member(1, on(8, 6), "rss.tuoitre.thoi-su", "outlet", "info");
    let life = story_lifecycle(Group::News, &[report], &[on(8, 20)], A_DAY).unwrap();
    assert_eq!((life.last_seen, life.expires_at), (on(8, 6), on(9, 6)));
}
