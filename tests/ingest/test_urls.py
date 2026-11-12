"""Target URL normalization on the cases shared with the pipeline
(tests/cases/urls.yaml)."""

from __future__ import annotations

from pathlib import Path

import pytest
import yaml

from observe.ingest.urls import normalize

CASES = yaml.safe_load(
    (Path(__file__).resolve().parents[1] / "cases" / "urls.yaml").read_text(encoding="utf-8")
)


@pytest.mark.parametrize("case", CASES, ids=[c["in"].strip()[:60] for c in CASES])
def test_shared_url_cases(case):
    assert normalize(case["in"]) == case["out"]
