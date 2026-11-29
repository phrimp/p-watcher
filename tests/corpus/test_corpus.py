"""Seam: the corpus manifests + files on disk, as seen through observe.corpus."""

import shutil
import subprocess

import pytest
import yaml

from observe import corpus


def write_manifest(root, entries):
    root.mkdir(parents=True, exist_ok=True)
    (root / "manifest.yaml").write_text(
        yaml.safe_dump({"version": 1, "fixtures": entries}, allow_unicode=True), encoding="utf-8"
    )


def real_entry(fixture_id):
    """A copy of a real committed manifest entry, as plain YAML data."""
    doc = yaml.safe_load((corpus.COMMITTED_ROOT / "manifest.yaml").read_text(encoding="utf-8"))
    return dict(next(e for e in doc["fixtures"] if e["id"] == fixture_id))


def test_every_committed_file_has_a_manifest_entry_and_vice_versa():
    c = corpus.committed()
    assert c.unlisted_files() == []
    assert c.missing_files() == []


def test_committed_corpus_holds_only_public_fixtures():
    assert {f.privacy for f in corpus.committed().fixtures.values()} == {"public"}


def test_private_fixture_in_the_committed_corpus_is_rejected(tmp_path):
    entry = real_entry("rss-tuoitre-20261106") | {"privacy": "private"}
    write_manifest(tmp_path, [entry])
    with pytest.raises(corpus.CorpusError, match=r"rss-tuoitre-20261106.*privacy"):
        corpus.load(tmp_path, privacy="public")


@pytest.mark.parametrize(
    "field, value",
    [
        ("captured_at", None),  # missing
        ("captured_at", "6/11/2026"),  # not ISO 8601 with a zone
        ("kind", "snapshot"),
        ("source", {"url": "https://tuoitre.vn/rss/thoi-su.rss"}),  # no name
        ("quirks", "a string, not a list"),
    ],
)
def test_bad_manifest_entry_is_reported_with_id_and_field(tmp_path, field, value):
    entry = real_entry("rss-tuoitre-20261106")
    if value is None:
        del entry[field]
    else:
        entry[field] = value
    write_manifest(tmp_path, [entry])
    with pytest.raises(corpus.CorpusError, match=rf"rss-tuoitre-20261106.*{field}"):
        corpus.load(tmp_path, privacy="public")


def test_duplicate_fixture_id_is_rejected(tmp_path):
    entry = real_entry("rss-tuoitre-20261106")
    write_manifest(tmp_path, [entry, entry])
    with pytest.raises(corpus.CorpusError, match="rss-tuoitre-20261106.*duplicate"):
        corpus.load(tmp_path, privacy="public")


def test_unlisted_and_missing_files_are_found(tmp_path):
    listed = real_entry("rss-tuoitre-20261106")
    write_manifest(tmp_path, [listed])
    stray = tmp_path / "rss" / "sggp-thoi-su-20261106.xml"
    stray.parent.mkdir()
    shutil.copy(corpus.COMMITTED_ROOT / "rss" / "sggp-thoi-su-20261106.xml", stray)
    c = corpus.load(tmp_path, privacy="public")
    assert c.unlisted_files() == [stray]
    assert c.missing_files() == ["rss-tuoitre-20261106"]


def test_fixture_path_resolves_to_the_recorded_file():
    f = corpus.committed().fixture("rss-tuoitre-20261106")
    assert f.path.read_bytes().startswith(b'<?xml version="1.0" encoding="UTF-8"?><rss')


def test_unknown_fixture_id_is_an_error():
    with pytest.raises(corpus.CorpusError, match="no-such-fixture"):
        corpus.committed().fixture("no-such-fixture")


def test_every_local_file_has_a_manifest_entry_and_vice_versa():
    c = corpus.require_local()
    assert c.unlisted_files() == []
    assert c.missing_files() == []


def test_local_corpus_holds_only_private_fixtures():
    assert {f.privacy for f in corpus.require_local().fixtures.values()} == {"private"}


def test_require_local_skips_with_a_clear_message_when_absent(tmp_path):
    with pytest.raises(pytest.skip.Exception, match="corpus-local"):
        corpus.require_local(tmp_path / "corpus-local")


def golden_ids(c):
    return [f.id for f in c.fixtures.values() if f.kind == "golden"]


def test_every_committed_golden_item_has_the_label_shape_and_points_at_a_real_item():
    c = corpus.committed()
    assert golden_ids(c)
    for gid in golden_ids(c):
        assert c.golden(gid), gid


def test_every_local_golden_item_has_the_label_shape_and_points_at_a_real_item():
    c = corpus.require_local()
    assert golden_ids(c)
    for gid in golden_ids(c):
        assert c.golden(gid), gid


def test_golden_item_reads_as_labelled():
    items = corpus.committed().golden("golden-rss-sggp-20261106")
    item = next(i for i in items if i.item["link"].endswith("post880242.html"))
    assert item.labelled_by == "claude" and item.human_checked is False
    assert item.in_hcmc is True
    assert item.label.category == "news/incident"
    assert item.label.status == "resolved"
    assert item.label.needs_location is True
    assert item.label.mentions == [corpus.Mention(place="xã Nhà Bè", role="area", district="Nhà Bè")]


def copy_golden_corpus(tmp_path, mutate):
    """A one-fixture corpus with the real tuoitre recording and its golden file, after mutate(doc)."""
    rec = real_entry("rss-tuoitre-20261106")
    gold = real_entry("golden-rss-tuoitre-20261106")
    write_manifest(tmp_path, [rec, gold])
    for e in (rec, gold):
        (tmp_path / e["path"]).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(corpus.COMMITTED_ROOT / rec["path"], tmp_path / rec["path"])
    doc = yaml.safe_load((corpus.COMMITTED_ROOT / gold["path"]).read_text(encoding="utf-8"))
    mutate(doc)
    (tmp_path / gold["path"]).write_text(yaml.safe_dump(doc, allow_unicode=True), encoding="utf-8")
    return corpus.load(tmp_path, privacy="public")


def set_label(field, value):
    def mutate(doc):
        doc["items"][0]["label"][field] = value

    return mutate


@pytest.mark.parametrize(
    "mutate, field",
    [
        (set_label("category", "flood"), "category"),
        (set_label("status", "maybe"), "status"),
        (set_label("needs_location", "yes"), "needs_location"),
        (set_label("summary", ""), "summary"),
        (set_label("mentions", [{"place": "quốc lộ 22", "role": "road", "district": ""}]), "role"),
        (set_label("mentions", [{"role": "site", "district": ""}]), "place"),
        (lambda doc: doc["items"][0].pop("labelled_by"), "labelled_by"),
        (lambda doc: doc["items"][0].update(in_hcmc="true"), "in_hcmc"),
        (lambda doc: doc["items"][0].update(item={"link": "https://tuoitre.vn/not-in-feed.htm"}), "item"),
        (lambda doc: doc.update(fixture="rss-sggp-20261106"), "fixture"),
    ],
)
def test_bad_golden_item_is_reported_with_fixture_and_field(tmp_path, mutate, field):
    c = copy_golden_corpus(tmp_path, mutate)
    with pytest.raises(corpus.CorpusError, match=rf"golden-rss-tuoitre-20261106.*{field}"):
        c.golden("golden-rss-tuoitre-20261106")


def test_golden_labels_must_point_at_a_recording_in_the_same_corpus(tmp_path):
    gold = real_entry("golden-rss-tuoitre-20261106")
    write_manifest(tmp_path, [gold])
    with pytest.raises(corpus.CorpusError, match="golden-rss-tuoitre-20261106.*rss-tuoitre-20261106"):
        corpus.load(tmp_path, privacy="public").golden("golden-rss-tuoitre-20261106")


def test_local_corpus_is_git_ignored(tmp_path):
    # A scratch repo with the project's ignore rules: in a container a worktree's own
    # repo isn't reachable, because its .git file points outside the mount.
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True, capture_output=True, text=True)
    shutil.copy(corpus.REPO_ROOT / ".gitignore", tmp_path / ".gitignore")
    result = subprocess.run(
        ["git", "check-ignore", "-q", "corpus-local/facebook_page/any.json"],
        cwd=tmp_path, capture_output=True, text=True,
    )
    assert result.returncode == 0, f"corpus-local/ is not git-ignored: {result.stderr}"


def test_require_local_reads_the_mounted_path_from_the_environment(tmp_path, monkeypatch):
    mounted = tmp_path / "mounted"
    write_manifest(mounted, [])
    monkeypatch.setenv("OBSERVE_CORPUS_LOCAL", str(mounted))
    assert corpus.require_local().fixtures == {}


def test_require_local_skips_when_the_mounted_path_is_absent(tmp_path, monkeypatch):
    monkeypatch.setenv("OBSERVE_CORPUS_LOCAL", str(tmp_path / "not-mounted"))
    with pytest.raises(pytest.skip.Exception, match="not-mounted"):
        corpus.require_local()
