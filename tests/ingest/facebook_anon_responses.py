"""Facebook's refusals of a logged-out read, as the anonymous facebook_page scraper and the
``facebook`` resolver see them through the request counter (docs/specs/facebook-anonymous.md,
"Scraper").

None of these was recorded from Facebook: the live anonymous sample (implementation plan,
slice F.2) hasn't been taken yet. They are reconstructed from the sources that describe them,
and each says which:

- GraphQL error bodies: the shape facebook-gql-scraper's ``_classify_error`` reads at
  ``aee8650`` (``{"errors": [{"message": ...}]}``, a ``code`` beside it), with the messages it
  matches ("Rate limit exceeded", "Unauthorized logged out query") and the code 1675004
  tamnd/facebook-cli quotes for the logged-out "Rate limit exceeded"
  (docs/research/facebook-logged-out-scrapers.md). The other fields follow Facebook's usual
  GraphQL error object.
- "Your request couldn't be processed": the ``for (;;);`` error body the library's
  ``_is_csrf_token_invalid`` reads at ``aee8650`` (only ``errorSummary`` is matched; the other
  fields are Facebook's usual ones, without an error code we haven't seen).
- HTTP 429 and a redirect to the login page: plain HTTP answers.
- A login wall or the security interstitial served as HTTP 200 (tamnd/facebook-cli ``page.go``:
  the final URL holds ``/login``, the page carries only the login form's operation, or the body
  says "blocked by our security systems").

Replace them with the recorded responses once the live sample exists.
"""

from __future__ import annotations

import json
from types import SimpleNamespace

GRAPHQL_URL = "https://web.facebook.com/api/graphql/"
PAGE_URL = "https://web.facebook.com/tintucvtv24"


def response(status=200, url=GRAPHQL_URL, text="", headers=None):
    return SimpleNamespace(status_code=status, url=url, headers=headers or {}, text=text)


def _graphql_error(message: str, code: int | None) -> str:
    error = {
        "message": message, "severity": "CRITICAL", "summary": message, "description": message,
        "is_silent": False, "is_transient": True, "requires_reauth": False, "allow_user_retry": False,
        "debug_info": None, "query_path": None, "fbtrace_id": "Ax1Bx2Cx3Dx", "www_request_id": "Ax1Bx2Cx3Dx",
    }
    if code is not None:
        error["code"] = code
    return json.dumps({"errors": [error], "data": None})


# name → (the response; the refusal kind the warning names; what the warning must quote)
REFUSALS = {
    "rate_limit_1675004": (
        response(text=_graphql_error("Rate limit exceeded", 1675004)),
        "rate_limit", "Rate limit exceeded (code 1675004)",
    ),
    "rate_limit_no_code": (
        response(text=_graphql_error("Rate limit exceeded", None)),
        "rate_limit", "Rate limit exceeded",
    ),
    "login_required": (
        response(text=_graphql_error("Unauthorized logged out query", None)),
        "login_required", "Unauthorized logged out query",
    ),
    "request_refused": (
        response(text='for (;;);{"__ar":1,"errorSummary":"Your request couldn\'t be processed",'
                      '"errorDescription":"There was a problem with this request. We\'re working on getting'
                      ' it fixed as soon as we can.","payload":null,"lid":"7441000000000000000"}'),
        "request_refused", "Your request couldn't be processed",
    ),
    "http_429": (
        response(status=429, text=""),
        "http_429", "HTTP 429",
    ),
    "login_redirect": (
        response(status=302, url=GRAPHQL_URL,
                 headers={"location": "https://web.facebook.com/login/?next=https%3A%2F%2Fweb.facebook.com%2F"}),
        "login_wall", "/login/",
    ),
    "login_page_as_json": (
        response(text="<!DOCTYPE html><html><head><title>Log in to Facebook</title></head>"
                      '<body><form id="login_form" action="/login/device-based/regular/login/">'
                      "</form></body></html>",
                 headers={"content-type": "text/html; charset=utf-8"}),
        "login_wall", "HTML where JSON was expected",
    ),
    "security_interstitial": (
        response(url=PAGE_URL, text="<html><body>You're Temporarily Blocked. It looks like you were misusing"
                                    " this feature by going too fast. This content was blocked by our"
                                    " security systems.</body></html>",
                 headers={"content-type": "text/html; charset=utf-8"}),
        "blocked", "blocked by our security systems",
    ),
    "login_wall_page": (
        response(url=PAGE_URL,
                 text='<html><script type="application/json" data-sjs>{"require":[["RelayPrefetchedStreamCache",'
                      '"next",[],["adp_useCometLogInFormQuery",{"__bbox":{}}]]]}</script></html>',
                 headers={"content-type": "text/html; charset=utf-8"}),
        "login_wall", "login page",
    ),
}


# Answers that look like refusals to a careless check but aren't one.
NOT_REFUSALS = {
    # A page whose username starts with "login".
    "loginvn_page": response(url="https://web.facebook.com/loginvn",
                             text='<html>"userID":"100064"ProfileCometHeaderQuery</html>',
                             headers={"content-type": "text/html; charset=utf-8"}),
    # A post's GraphQL JSON that quotes the interstitial's words.
    "graphql_quoting_the_interstitial": response(
        text=json.dumps({"data": {"node": {"message": {"text": "bị chặn: blocked by our security systems"}}}}),
    ),
}
