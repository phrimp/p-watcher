//! Slice 2.10, signals (pipeline spec, "Signals"): heat, hot areas and `hot_until` on
//! real soak items (their real sources and times), given the resolved places under test.
//! Every expected heat below is worked out by hand from the weights the spec gives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{DateTime, Duration, TimeZone, Utc};
use common::TestDb;
use observe_pipeline::signals::{SignalSettings, tick};

/// Two places in two cells of 0.02°: the Hàng Xanh junction (cell 540, 5335) and Bến Thành
/// market (cell 538, 5334).
const HANG_XANH: &str = "places:hang-xanh";
const BEN_THANH: &str = "places:ben-thanh";
const X: (i32, i32) = (540, 5335);
const Y: (i32, i32) = (538, 5334);

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 9, hour, minute, 0).unwrap()
}

fn settings() -> SignalSettings {
    SignalSettings::from_file(&common::config_dir().join("signals.yaml")).unwrap()
}

/// The soak inbox taken in, the two places, and the ingest state rows of the given sources.
async fn soak(db: &TestDb, sources: &[&str]) {
    db.load_inbox("soak-20261109").await;
    let clock = common::FakeClock::at(common::soak_now());
    observe_pipeline::intake::intake(&db.pipeline, &clock)
        .await
        .unwrap();
    for (id, lon, lat) in [(HANG_XANH, 106.7110, 10.8017), (BEN_THANH, 106.6980, 10.7725)] {
        sqlx::query(
            "INSERT INTO pipeline.places (id, kind, geom, name, created_at, updated_at)
             VALUES ($1, 'point', ST_SetSRID(ST_MakePoint($2, $3), 4326)::geography, $1, now(), now())",
        )
        .bind(id)
        .bind(lon)
        .bind(lat)
        .execute(&db.admin)
        .await
        .unwrap();
    }
    for source in sources {
        sqlx::query("INSERT INTO ingest.source_state (source_id) VALUES ($1)")
            .bind(source)
            .execute(&db.admin)
            .await
            .unwrap();
    }
}

/// Gives the soak item with this URL ending these mentions (place id or none, role,
/// outcome), as the resolver would, and moves it on to `published`. Its id.
async fn mentions(db: &TestDb, url: &str, given: &[(Option<&str>, &str, &str)]) -> i64 {
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM ingest.raw_items WHERE url LIKE '%' || $1 ORDER BY id LIMIT 1")
            .bind(url)
            .fetch_one(&db.admin)
            .await
            .unwrap();
    for (ordinal, (place, role, outcome)) in given.iter().enumerate() {
        sqlx::query(
            "INSERT INTO pipeline.mentions (raw_item_id, ordinal, place_text, role, outcome, place_id, decided_by,
                 stage_version, resolved_at)
             VALUES ($1, $2, 'nơi', $3, $4, $5, 'test', 'test', now())",
        )
        .bind(id)
        .bind(i32::try_from(ordinal).unwrap())
        .bind(role)
        .bind(outcome)
        .bind(place)
        .execute(&db.admin)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE pipeline.item_states SET state = 'published' WHERE raw_item_id = $1")
        .bind(id)
        .execute(&db.admin)
        .await
        .unwrap();
    id
}

async fn hot_until(db: &TestDb, source: &str) -> Option<DateTime<Utc>> {
    sqlx::query_scalar("SELECT hot_until FROM ingest.source_state WHERE source_id = $1")
        .bind(source)
        .fetch_one(&db.admin)
        .await
        .unwrap()
}

const TUOITRE: &str = "rss.tuoitre.thoi-su";
const THANHNIEN: &str = "rss.thanhnien.thoi-su";
const CAUDUONG: &str = "fb.cauduongvietnam";

/// The scene, with the 2-hour window ending at 10:40:
/// - Tuổi Trẻ 09:37: Hàng Xanh → X +1
/// - Thanh Niên 09:33: Hàng Xanh and Bến Thành, plus a reference → X +0.5, Y +0.5
/// - Thanh Niên 09:41: Hàng Xanh as a segment end → X +1
/// - VnExpress 09:52: a place outside the city → nothing
/// - cầu đường Việt Nam 09:50: Bến Thành → Y +1
/// - Tuổi Trẻ 08:35: Hàng Xanh, before the window → nothing (but links Tuổi Trẻ to X)
async fn scene(db: &TestDb) {
    soak(db, &[TUOITRE, THANHNIEN, CAUDUONG]).await;
    mentions(
        db,
        "thong-100261109155730637.htm",
        &[(Some(HANG_XANH), "site", "place")],
    )
    .await;
    mentions(
        db,
        "tuyen-185261109160648578.htm",
        &[
            (Some(HANG_XANH), "site", "place"),
            (Some(BEN_THANH), "area", "place"),
            (None, "reference", "unresolved"),
        ],
    )
    .await;
    mentions(
        db,
        "-nghe-185261109163254539.htm",
        &[(Some(HANG_XANH), "segment_end", "place")],
    )
    .await;
    mentions(
        db,
        "inh-tu-nam-2010-5142500.html",
        &[(None, "site", "not_in_city")],
    )
    .await;
    mentions(
        db,
        "SYYfJZFyZEpB4HbSNJAaS86AkH8l",
        &[(Some(BEN_THANH), "site", "place")],
    )
    .await;
    mentions(
        db,
        "nhuan-100261109115503285.htm",
        &[(Some(HANG_XANH), "site", "place")],
    )
    .await;
    // Tuổi Trẻ 09:03 at Hàng Xanh, but a replay sent it back to be understood again: its old
    // mentions count nothing until it is resolved again.
    let replayed = mentions(
        db,
        "e-2cm-100261109154242684.htm",
        &[(Some(HANG_XANH), "site", "place")],
    )
    .await;
    sqlx::query("UPDATE pipeline.item_states SET state = 'canonical' WHERE raw_item_id = $1")
        .bind(replayed)
        .execute(&db.admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn heat_splits_each_items_weight_and_a_hot_cell_sets_hot_until_for_its_sources() {
    let db = TestDb::new().await;
    scene(&db).await;
    let now = at(10, 40);

    let t = tick(&db.pipeline, &settings(), now).await.unwrap();

    let x = t.heat[&X];
    assert!((x.heat - 2.5).abs() < 1e-9, "{x:?}");
    assert_eq!(x.sources, 2);
    let y = t.heat[&Y];
    assert!((y.heat - 1.5).abs() < 1e-9, "{y:?}");
    assert_eq!(t.heat.len(), 2);
    // X: 2.5 from 2 sources is hot (≥ 2 from ≥ 2); Y: 1.5 is not.
    assert_eq!(t.hot.len(), 1);
    assert_eq!(
        (t.hot[0].cell, t.hot[0].hot_until),
        (X, now + Duration::minutes(30))
    );
    // The sources that placed items in X within 7 days poll faster until then.
    assert_eq!(hot_until(&db, TUOITRE).await, Some(now + Duration::minutes(30)));
    assert_eq!(hot_until(&db, THANHNIEN).await, Some(now + Duration::minutes(30)));
    assert_eq!(hot_until(&db, CAUDUONG).await, None, "only placed items in Y");
}

#[tokio::test]
async fn a_hot_cell_cools_off_a_cooling_period_after_it_last_met_the_threshold() {
    let db = TestDb::new().await;
    scene(&db).await;
    let s = settings();

    tick(&db.pipeline, &s, at(10, 40)).await.unwrap();
    // 11:05: still qualifying, hot until 11:35 (one spell since 10:40).
    let t = tick(&db.pipeline, &s, at(11, 5)).await.unwrap();
    assert_eq!(t.hot[0].hot_until, at(11, 35));
    // 11:34: the 09:33 item has left the window: X = 1 + 1 from 2 sources, still hot.
    let t = tick(&db.pipeline, &s, at(11, 34)).await.unwrap();
    assert!((t.heat[&X].heat - 2.0).abs() < 1e-9);
    assert_eq!(t.hot[0].hot_until, at(12, 4));
    // 11:38: the 09:37 item has left too: X = 1, below the threshold, but cooling until 12:04.
    let t = tick(&db.pipeline, &s, at(11, 38)).await.unwrap();
    assert!((t.heat[&X].heat - 1.0).abs() < 1e-9);
    assert_eq!(t.hot.len(), 1);
    assert_eq!(t.hot[0].hot_until, at(12, 4));
    let (since, last): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT hot_since, last_hot_at FROM pipeline.hot_areas WHERE cell_lat = $1 AND cell_lon = $2",
    )
    .bind(X.0)
    .bind(X.1)
    .fetch_one(&db.admin)
    .await
    .unwrap();
    assert_eq!((since, last), (at(10, 40), at(11, 34)));
    // 12:10: cooled off.
    let t = tick(&db.pipeline, &s, at(12, 10)).await.unwrap();
    assert!(t.hot.is_empty());
    assert_eq!(hot_until(&db, TUOITRE).await, Some(at(12, 4)));
}

#[tokio::test]
async fn at_most_three_areas_are_hot_the_hottest() {
    let db = TestDb::new().await;
    soak(&db, &[]).await;
    // Four more places, one per cell, along the latitude of Hàng Xanh.
    let mut cells = Vec::new();
    for i in 0..4 {
        let id = format!("places:p{i}");
        let lon = 106.601 + 0.02 * f64::from(i);
        sqlx::query(
            "INSERT INTO pipeline.places (id, kind, geom, name, created_at, updated_at)
             VALUES ($1, 'point', ST_SetSRID(ST_MakePoint($2, 10.8017), 4326)::geography, $1, now(), now())",
        )
        .bind(&id)
        .bind(lon)
        .execute(&db.admin)
        .await
        .unwrap();
        cells.push(id);
    }
    // Thirteen items of the window, one mention each: 4 in the first cell, 3 in each other.
    let items = [
        "nhuan-100261109115503285.htm",
        "ng-be-100261109151734147.htm",
        "khong-100261109151212498.htm",
        "-2027-100261109154549852.htm",
        "ruong-185261109145901129.htm",
        "e-2cm-100261109154242684.htm",
        "n-639-185261109151349147.htm",
        "-lanh-185261109154319026.htm",
        "-2010-185261109152034155.htm",
        "tuyen-185261109160648578.htm",
        "t-xang-18526110916064677.htm",
        "thong-100261109155730637.htm",
        "-duong-10026110915114669.htm",
    ];
    for (i, url) in items.iter().enumerate() {
        let cell = if i < 4 { 0 } else { 1 + (i - 4) / 3 };
        mentions(&db, url, &[(Some(cells[cell].as_str()), "site", "place")]).await;
    }

    let t = tick(&db.pipeline, &settings(), at(10, 30)).await.unwrap();

    let heats: Vec<f64> = t.heat.values().map(|h| h.heat).collect();
    assert_eq!(heats, [4.0, 3.0, 3.0, 3.0]);
    assert_eq!(t.hot.len(), 3, "four qualify, three are hot");
    assert!((t.hot[0].heat - 4.0).abs() < 1e-9, "the hottest first");
    assert_eq!(db.count("SELECT count(*) FROM pipeline.hot_areas").await, 3);
}

#[tokio::test]
async fn a_cell_pushed_out_by_a_hotter_one_ends_its_sources_hot_until() {
    let db = TestDb::new().await;
    soak(&db, &[TUOITRE, THANHNIEN]).await;
    // Hàng Xanh: three Tuổi Trẻ items (08:35-08:54); Bến Thành: four Thanh Niên ones
    // (09:03-09:31). With room for one hot area only:
    for url in [
        "nhuan-100261109115503285.htm",
        "ng-be-100261109151734147.htm",
        "khong-100261109151212498.htm",
    ] {
        mentions(&db, url, &[(Some(HANG_XANH), "site", "place")]).await;
    }
    for url in [
        "ruong-185261109145901129.htm",
        "n-639-185261109151349147.htm",
        "-lanh-185261109154319026.htm",
        "-2010-185261109152034155.htm",
    ] {
        mentions(&db, url, &[(Some(BEN_THANH), "site", "place")]).await;
    }
    let mut s = settings();
    s.max_hot = 1;

    // 09:00: only Hàng Xanh's items so far (heat 3): hot, Tuổi Trẻ until 09:30.
    let t = tick(&db.pipeline, &s, at(9, 0)).await.unwrap();
    assert_eq!(t.hot.iter().map(|a| a.cell).collect::<Vec<_>>(), [X]);
    assert_eq!(hot_until(&db, TUOITRE).await, Some(at(9, 30)));
    // 09:10: still the hottest (Bến Thành has 1): hot until 09:40.
    tick(&db.pipeline, &s, at(9, 10)).await.unwrap();
    assert_eq!(hot_until(&db, TUOITRE).await, Some(at(9, 40)));
    // 09:35: Bến Thành (heat 4) outranks it: Hàng Xanh ends now, and so does Tuổi Trẻ's
    // faster polling; Thanh Niên polls faster until 10:05.
    let t = tick(&db.pipeline, &s, at(9, 35)).await.unwrap();
    assert_eq!(t.hot.iter().map(|a| a.cell).collect::<Vec<_>>(), [Y]);
    assert_eq!(hot_until(&db, TUOITRE).await, Some(at(9, 35)));
    assert_eq!(hot_until(&db, THANHNIEN).await, Some(at(10, 5)));
}

/// Files the item under `category`, as understanding would have (slice K.4: heat counts
/// news only).
async fn understood(db: &TestDb, id: i64, category: &str) {
    sqlx::query(
        "INSERT INTO pipeline.understandings (raw_item_id, category, summary, mentions, status, needs_location,
             decided_by, confidence, signature, stage_version, understood_at)
         VALUES ($1, $2, 'Tóm tắt.', '[]', 'info', false, 'human:test', 1, 'sig', 'test', now())",
    )
    .bind(id)
    .bind(category)
    .execute(&db.admin)
    .await
    .unwrap();
}

#[tokio::test]
async fn listings_and_events_never_make_an_area_hot() {
    let db = TestDb::new().await;
    soak(&db, &[TUOITRE]).await;
    // The three Tuổi Trẻ items at Hàng Xanh (08:35-08:54), heat 3 as news: one news, one
    // listing, one event.
    let mut ids = Vec::new();
    for url in [
        "nhuan-100261109115503285.htm",
        "ng-be-100261109151734147.htm",
        "khong-100261109151212498.htm",
    ] {
        ids.push(mentions(&db, url, &[(Some(HANG_XANH), "site", "place")]).await);
    }
    understood(&db, ids[0], "news/traffic").await;
    understood(&db, ids[1], "classified/rental").await;
    understood(&db, ids[2], "whats_on/event").await;

    let t = tick(&db.pipeline, &settings(), at(9, 0)).await.unwrap();

    assert!((t.heat[&X].heat - 1.0).abs() < 1e-9, "{:?}", t.heat);
    assert!(t.hot.is_empty());
    assert_eq!(hot_until(&db, TUOITRE).await, None);
}
