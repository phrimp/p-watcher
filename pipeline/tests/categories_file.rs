//! Approving a proposed category writes `config/categories.yaml` (docs/specs/categories.md,
//! "Proposals and approval"; implementation plan slice K.6). No database: the file as
//! written, read back as the stages read it (the list, its hash, the reload).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::{Duration, Utc};
use observe_pipeline::categories::{Categories, Group, NewCategory, add_category, write_atomically};
use observe_pipeline::reload::Reloading;

fn repo_file() -> (std::path::PathBuf, String) {
    let path = common::config_dir().join("categories.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    (path, text)
}

fn pet_care<'a>() -> NewCategory<'a> {
    NewCategory {
        id: "classified/pet_care",
        label_vi: "Chăm sóc thú cưng",
        label_en: "Pet care",
        colour: None,
        definition: None,
    }
}

#[test]
fn an_approved_category_is_one_more_line_before_its_groups_other_and_nothing_else_changes() {
    let (path, before) = repo_file();

    let after = add_category(&path, &before, &pet_care()).unwrap();

    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let at = old
        .iter()
        .position(|l| l.starts_with("  - {id: classified/other,"))
        .unwrap();
    assert_eq!(new.len(), old.len() + 1);
    assert_eq!(new[..at], old[..at]);
    assert_eq!(new[at + 1..], old[at..]);
    // The group's other's colour when none is given.
    assert_eq!(
        new[at],
        "  - {id: classified/pet_care, label_vi: 'Chăm sóc thú cưng', label_en: 'Pet care', colour: '#64748b'}"
    );
    assert!(after.ends_with('\n'));

    let list = Categories::from_bytes(&path, after.into_bytes()).unwrap();
    let ids: Vec<&str> = list
        .all()
        .iter()
        .filter(|c| c.group == Group::Classified)
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "classified/rental",
            "classified/job",
            "classified/for_sale",
            "classified/service",
            "classified/pet_care",
            "classified/other"
        ]
    );
    let added = list.get("classified/pet_care").unwrap();
    assert_eq!(
        (added.label_vi.as_str(), added.label_en.as_str()),
        ("Chăm sóc thú cưng", "Pet care")
    );
    // A classified's lifetime, from its group.
    assert_eq!(added.lifetime, Some(Duration::hours(72)));
    // The hash the understand and assemble stage versions carry changes with the list.
    let old_hash = Categories::from_bytes(&path, before.into_bytes()).unwrap().hash;
    assert_ne!(list.hash, old_hash);
}

#[test]
fn labels_are_quoted_so_any_wording_reads_back_as_written() {
    let (path, before) = repo_file();
    let new = NewCategory {
        id: "whats_on/class",
        label_vi: "Lớp học 'miễn phí': #1",
        label_en: "Classes: free, #1",
        colour: Some("#A21CAF"),
        definition: Some("a class or course starting: 'free' or paid, with a time and a place"),
    };

    let after = add_category(&path, &before, &new).unwrap();

    let list = Categories::from_bytes(&path, after.into_bytes()).unwrap();
    let added = list.get("whats_on/class").unwrap();
    assert_eq!(added.label_vi, "Lớp học 'miễn phí': #1");
    assert_eq!(added.label_en, "Classes: free, #1");
    assert_eq!(added.colour, "#a21caf");
    assert_eq!(
        added.definition,
        "a class or course starting: 'free' or paid, with a time and a place"
    );
}

#[test]
fn a_category_already_listed_or_not_of_the_id_form_is_refused() {
    let (path, before) = repo_file();
    for (id, why) in [
        ("classified/rental", "already"),
        ("classified/other", "other"),
        ("rental", "group/name"),
        ("gossip/rumour", "group"),
        ("classified/Pet care", "lower-case"),
    ] {
        let new = NewCategory { id, ..pet_care() };
        let err = add_category(&path, &before, &new).unwrap_err().to_string();
        assert!(err.contains(why), "{id}: {err}");
    }
    for (vi, en, colour, why) in [
        (" ", "Pet care", None, "labels"),
        ("Thú cưng", "Pet\ncare", None, "one line"),
        ("Thú cưng", "Pet care", Some("teal"), "#rrggbb"),
    ] {
        let new = NewCategory {
            label_vi: vi,
            label_en: en,
            colour,
            ..pet_care()
        };
        let err = add_category(&path, &before, &new).unwrap_err().to_string();
        assert!(err.contains(why), "{vi}/{en}: {err}");
    }
    let new = NewCategory {
        definition: Some("pets\nand more"),
        ..pet_care()
    };
    let err = add_category(&path, &before, &new).unwrap_err().to_string();
    assert!(err.contains("one line"), "{err}");
}

#[test]
fn the_file_written_in_place_is_picked_up_by_the_running_pipelines_reload() {
    let dir = common::scratch_config("approve-reload");
    let path = dir.join("categories.yaml");
    let file = Reloading::load(&path, Categories::from_bytes).unwrap();
    let now = Utc::now();
    assert!(!file.get(now).contains("classified/pet_care"));

    let before = std::fs::read_to_string(&path).unwrap();
    write_atomically(
        &path,
        before.as_bytes(),
        add_category(&path, &before, &pet_care()).unwrap().as_bytes(),
    )
    .unwrap();

    // Re-read within a minute, as the stages do.
    assert!(
        file.get(now + Duration::minutes(1))
            .contains("classified/pet_care")
    );
    // Nothing else is left in the folder (no temporary file).
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("categories"))
        .collect();
    assert_eq!(names, ["categories.yaml"]);
}

#[test]
fn a_proposers_replay_is_logged_by_name_and_read_back_only_for_a_category_id() {
    use observe_pipeline::replay::{Selection, Subset};
    let proposers = Subset::Proposers("classified/pet_care");

    assert_eq!(proposers.name(), "proposers:classified/pet_care");
    assert_eq!(proposers.stage(), "understand");
    assert_eq!(Subset::parse("proposers:classified/pet_care"), Some(proposers));
    assert_eq!(Subset::parse("ad_only"), Some(Subset::Part(Selection::AdOnly)));
    // `batch collect` reads the name back from the database and writes the id into SQL.
    for bad in [
        "proposers:classified/other",
        "proposers:classified/x'; DROP TABLE pipeline.stories; --",
        "proposers:pets",
        "proposers:",
        "pet_care",
    ] {
        assert_eq!(Subset::parse(bad), None, "{bad}");
    }
}

#[test]
fn a_file_edited_by_hand_since_it_was_read_is_not_replaced() {
    let dir = common::scratch_config("approve-edited");
    let path = dir.join("categories.yaml");
    let before = std::fs::read_to_string(&path).unwrap();
    let added = add_category(&path, &before, &pet_care()).unwrap();
    // The operator's edit lands between the command's read and its write.
    let edited = before.replace("label_en: Jobs", "label_en: Work");
    std::fs::write(&path, &edited).unwrap();

    let err = write_atomically(&path, before.as_bytes(), added.as_bytes()).unwrap_err();

    assert!(err.to_string().contains("changed since it was read"), "{err}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("categories"))
        .collect();
    assert_eq!(left, ["categories.yaml"]);
}

#[test]
fn a_symbolic_link_is_kept_and_its_target_replaced() {
    let dir = common::scratch_config("approve-symlink");
    let path = dir.join("categories.yaml");
    let target = dir.join("categories.real.yaml");
    std::fs::rename(&path, &target).unwrap();
    std::os::unix::fs::symlink("categories.real.yaml", &path).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let added = add_category(&path, &before, &pet_care()).unwrap();

    write_atomically(&path, before.as_bytes(), added.as_bytes()).unwrap();

    assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), added);
}
