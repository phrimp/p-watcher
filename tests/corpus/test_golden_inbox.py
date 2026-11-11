"""Seam: the golden items' inbox rows (observe.corpus.golden_inbox), read by the pipeline's
`llm eval`. The rows are made with ingestion's own adapters from the recordings."""

import json

from observe import corpus
from observe.corpus import golden_inbox
from observe.ingest import registry

SOURCES = registry.load_sources(golden_inbox.SOURCES_YAML)


def committed_rows(root):
    path = root / golden_inbox.OUTPUT
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def golden_refs(c):
    return sorted(
        (c.fixtures[g.labels].id, json.dumps(item.item, sort_keys=True))
        for g in c.fixtures.values()
        if g.kind == "golden"
        for item in c.golden(g.id)
    )


def test_the_committed_golden_rows_are_current():
    c = corpus.committed()
    assert committed_rows(c.root) == json.loads(json.dumps(golden_inbox.rows(c, SOURCES)))


def test_every_golden_item_has_exactly_one_row():
    c = corpus.committed()
    rows = committed_rows(c.root)
    assert sorted((r["golden_fixture"], json.dumps(r["golden_item"], sort_keys=True)) for r in rows) == golden_refs(c)


def test_a_row_is_what_ingestion_stores_for_the_item():
    rows = committed_rows(corpus.COMMITTED_ROOT)
    # From the Tuổi Trẻ recording: the feed's <link>, CDATA title and description, and the
    # US-style pubDate in Vietnam time (10:44 AM +07 = 03:44 UTC).
    row = next(
        r
        for r in rows
        if r["golden_item"]
        == {
            "link": "https://tuoitre.vn/go-tung-nut-that-mat-bang-du-an-quoc-lo-22-tphcm-dan-lien-mach-100261105213801344.htm"
        }
    )
    assert row["source_id"] == "rss.tuoitre.thoi-su"
    assert row["title"] == "Gỡ từng nút thắt, mặt bằng dự án quốc lộ 22 TP.HCM dần liền mạch"
    assert row["text"]
    assert row["golden_fixture"] == "rss-tuoitre-20261106"


def test_the_local_golden_rows_are_current():
    c = corpus.require_local()
    assert committed_rows(c.root) == json.loads(json.dumps(golden_inbox.rows(c, SOURCES)))
