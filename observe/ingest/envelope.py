"""The envelope (ingestion spec, "Envelope (version 1)"): its published JSON schema,
validation against it, and the content hash that decides item versions.

The schema file ``observe/ingest/schemas/envelope.v1.json`` is the contract: an
out-of-process adapter in another language validates against the same file.

No JSON Schema library is installed, so ``validate`` interprets the subset of
draft 2020-12 the schema uses. Any other keyword in the schema raises
``SchemaError`` when the schema is loaded, so the file and the validator cannot
drift apart silently.
"""

from __future__ import annotations

import functools
import hashlib
import json
import re
from pathlib import Path
from typing import Any

SCHEMA_VERSION = 1
SCHEMA_PATH = Path(__file__).resolve().parent / "schemas" / f"envelope.v{SCHEMA_VERSION}.json"

_ANNOTATIONS = {"$schema", "$id", "title", "description"}
_KEYWORDS = {
    "type", "const", "enum", "minLength", "minimum", "pattern", "properties", "required",
    "additionalProperties", "items", "allOf", "anyOf", "if", "then", "else",
} | _ANNOTATIONS
_TYPES = {
    "object": lambda v: isinstance(v, dict),
    "array": lambda v: isinstance(v, list),
    "string": lambda v: isinstance(v, str),
    "integer": lambda v: isinstance(v, int) and not isinstance(v, bool),
    "boolean": lambda v: isinstance(v, bool),
    "null": lambda v: v is None,
}


class SchemaError(RuntimeError):
    """The schema file uses something the validator does not implement."""


@functools.cache
def schema() -> dict:
    try:
        doc = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise SchemaError(f"cannot load envelope schema {SCHEMA_PATH}: {exc}") from exc
    _check_supported(doc, "#")
    return doc


def validate(envelope: Any) -> list[str]:
    """Errors of ``envelope`` against the v1 schema, as 'path: problem'; empty when valid."""
    errors: list[str] = []
    _validate(envelope, schema(), "$", errors)
    return errors


def content_hash(title: str | None, text: str | None) -> str:
    """Hash of title + text: a change makes a new item version."""
    return hashlib.sha256(json.dumps([title, text], ensure_ascii=False).encode()).hexdigest()


def _check_supported(node: dict, where: str) -> None:
    if not isinstance(node, dict):
        raise SchemaError(f"{where}: a schema must be an object")
    unknown = set(node) - _KEYWORDS
    if unknown:
        raise SchemaError(f"{where}: unsupported schema keyword(s) {sorted(unknown)}")
    for name, sub in node.get("properties", {}).items():
        _check_supported(sub, f"{where}/properties/{name}")
    for key in ("items", "if", "then", "else"):
        if key in node:
            _check_supported(node[key], f"{where}/{key}")
    if isinstance(node.get("additionalProperties"), dict):
        _check_supported(node["additionalProperties"], f"{where}/additionalProperties")
    for key in ("allOf", "anyOf"):
        for n, sub in enumerate(node.get(key, [])):
            _check_supported(sub, f"{where}/{key}/{n}")


def _validate(value: Any, node: dict, path: str, errors: list[str]) -> None:
    if "type" in node:
        types = node["type"] if isinstance(node["type"], list) else [node["type"]]
        if not any(_TYPES[t](value) for t in types):
            errors.append(f"{path}: expected {' or '.join(types)}, got {_kind(value)}")
            return
    if "const" in node and value != node["const"]:
        errors.append(f"{path}: must be {node['const']!r}, got {value!r}")
    if "enum" in node and value not in node["enum"]:
        errors.append(f"{path}: must be one of {node['enum']}, got {value!r}")
    if isinstance(value, str):
        if len(value) < node.get("minLength", 0):
            errors.append(f"{path}: shorter than {node['minLength']} character(s)")
        if "pattern" in node and not re.search(node["pattern"], value):
            errors.append(f"{path}: {value!r} does not match {node['pattern']}")
    if _TYPES["integer"](value) and "minimum" in node and value < node["minimum"]:
        errors.append(f"{path}: {value} is below {node['minimum']}")
    if isinstance(value, dict):
        props = node.get("properties", {})
        for name in node.get("required", []):
            if name not in value:
                errors.append(f"{path}: missing required field {name!r}")
        for name, sub in value.items():
            if name in props:
                _validate(sub, props[name], f"{path}.{name}", errors)
            elif node.get("additionalProperties") is False:
                errors.append(f"{path}: unknown field {name!r}")
            elif isinstance(node.get("additionalProperties"), dict):
                _validate(sub, node["additionalProperties"], f"{path}.{name}", errors)
    if isinstance(value, list) and "items" in node:
        for n, sub in enumerate(value):
            _validate(sub, node["items"], f"{path}[{n}]", errors)
    for sub in node.get("allOf", []):
        _validate(value, sub, path, errors)
    if "anyOf" in node:
        if not any(not _errors_of(value, sub, path) for sub in node["anyOf"]):
            what = node.get("description", "none of the alternatives match")
            errors.append(f"{path}: {what}")
    if "if" in node:
        branch = node.get("then") if not _errors_of(value, node["if"], path) else node.get("else")
        if branch is not None:
            sub_errors = _errors_of(value, branch, path)
            if sub_errors and "description" in node:
                errors.append(f"{path}: {node['description']} ({'; '.join(sub_errors)})")
            else:
                errors.extend(sub_errors)


def _errors_of(value: Any, node: dict, path: str) -> list[str]:
    errors: list[str] = []
    _validate(value, node, path, errors)
    return errors


def _kind(value: Any) -> str:
    for name, check in _TYPES.items():
        if check(value):
            return name
    return type(value).__name__
