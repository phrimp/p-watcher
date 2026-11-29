"""Which logged-out refusals cool the egress identity (docs/specs/facebook-anonymous.md, decided
2026-11-28): read from the scraper's or resolver's stderr, as the job does."""

from __future__ import annotations

import pytest

from observe.ingest import refusals


def stderr(kind: str) -> str:
    return "facebook_page scraper: x: rate limited\n" + refusals.warning("x", kind, "words", "0 posts kept")


@pytest.mark.parametrize("kind", refusals.PAGE_KINDS)
def test_a_page_specific_refusal_does_not_cool(kind):
    assert not refusals.cools_pool(stderr(kind))


@pytest.mark.parametrize("kind", refusals.ADDRESS_KINDS)
def test_an_address_level_refusal_cools(kind):
    assert refusals.cools_pool(stderr(kind))


def test_an_exit_3_without_a_refusal_line_or_with_an_unknown_kind_cools():
    assert refusals.cools_pool("facebook_page scraper: x: rate limited or blocked: HTTP 429")
    assert refusals.cools_pool(stderr("something_new"))
