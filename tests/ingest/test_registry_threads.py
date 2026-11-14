"""The source registry's Threads discovery fields (docs/specs/threads.md, "Platforms and
configuration"): a ``threads_search`` source's list of queries, a ``threads_trending`` source's
country and options, and the errors for each, naming the source and the field.
"""

from __future__ import annotations

import pytest
import yaml

from observe.ingest.registry import RegistryError, parse_sources


def load(**entry) -> list:
    base = {"id": "threads.x", "interval_minutes": 30, "enabled": True, "trust": "unknown"}
    return parse_sources(yaml.safe_dump({"sources": [{**base, **entry}]}, allow_unicode=True))


def refused(**entry) -> str:
    with pytest.raises(RegistryError) as raised:
        load(**entry)
    return str(raised.value)


# ---- threads_search: a list of queries -------------------------------------------------------

def test_a_search_source_holds_a_list_of_queries():
    [source] = load(platform="threads_search", ref=["recent:kẹt xe", "top:TP.HCM", "tag:saigon"])
    assert source.refs == ("recent:kẹt xe", "top:TP.HCM", "tag:saigon")


def test_a_single_query_may_be_written_as_a_string():
    [source] = load(platform="threads_search", ref="recent:ngập")
    assert source.refs == ("recent:ngập",)


def test_every_other_platform_keeps_one_reference():
    [source] = load(platform="threads_user", ref="zuck")
    assert source.ref == "zuck" and source.refs == ("zuck",)
    message = refused(platform="rss", ref=["https://a.vn/rss", "https://b.vn/rss"])
    assert "source 'threads.x'" in message and "field 'ref'" in message and "one" in message


@pytest.mark.parametrize("ref, problem", [
    (["latest:kẹt xe"], "recent:, top: or tag:"),
    (["kẹt xe"], "recent:, top: or tag:"),
    (["recent:   "], "no words"),
    (["tag:#"], "no words"),
    ([f"tag:{'x' * 101}"], "at most 100"),
    (["recent:ngập", "RECENT:Ngập"], "twice"),
    ([f"recent:q{n}" for n in range(21)], "at most 20"),
    ([], "at least one"),
    ([5], "recent:, top: or tag:"),
])
def test_bad_queries_are_refused_naming_the_source_and_field(ref, problem):
    message = refused(platform="threads_search", ref=ref)
    assert "source 'threads.x'" in message and "field 'ref'" in message and problem in message


# ---- threads_trending: a country and options -----------------------------------------------

def test_a_trending_source_reads_a_country_with_default_options():
    [source] = load(platform="threads_trending", ref="VN")
    assert source.ref == "VN" and source.option("always_tags") == () and source.option("trending_tags") == 3


def test_a_trending_source_takes_its_always_search_tags_and_how_many_trending_tags():
    [source] = load(platform="threads_trending", ref="VN",
                    options={"always_tags": ["saigon", "#tphcm", "Hồ Chí Minh"], "trending_tags": 5})
    assert source.option("always_tags") == ("saigon", "tphcm", "Hồ Chí Minh")
    assert source.option("trending_tags") == 5


@pytest.mark.parametrize("ref", ["Vietnam", "vn1", ["VN"]])
def test_a_trending_source_needs_a_two_letter_country(ref):
    assert "field 'ref'" in refused(platform="threads_trending", ref=ref)


@pytest.mark.parametrize("options, problem", [
    ({"trending": 3}, "unknown option"),
    ({"trending_tags": 11}, "0 to 10"),
    ({"trending_tags": -1}, "0 to 10"),
    ({"trending_tags": True}, "0 to 10"),
    ({"always_tags": "saigon"}, "a list"),
    ({"always_tags": [f"t{n}" for n in range(11)]}, "at most 10"),
    ({"always_tags": ["saigon", "Saigon"]}, "twice"),
    ({"always_tags": ["#"]}, "no words"),
    ("trending_tags=3", "a mapping"),
])
def test_bad_trending_options_are_refused(options, problem):
    message = refused(platform="threads_trending", ref="VN", options=options)
    assert "source 'threads.x'" in message and "field 'options'" in message and problem in message


def test_options_belong_only_to_platforms_that_take_them():
    message = refused(platform="threads_user", ref="zuck", options={"trending_tags": 3})
    assert "field 'options'" in message and "threads_user" in message
