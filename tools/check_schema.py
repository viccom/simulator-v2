#!/usr/bin/env python3
"""Validate the plant schema, examples, and a small set of negative cases."""

from __future__ import annotations

import copy
import sys
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = ROOT / "schema" / "plant.schema.yaml"
EXAMPLES = sorted((ROOT / "examples").glob("*.yaml"))
# M5 face examples live one level down: they need optional protocol features,
# so they are validated here (schema only) but never used as the negative-case
# base, which must stay the Lua-driven tank example.
FACE_EXAMPLES = sorted((ROOT / "examples" / "faces").glob("*.yaml"))
# Self-contained examples live one level down with their own scripts/ (e.g.
# examples/modbus-lua-io/plant.yaml). They are schema-validated here but are
# not started by examples_faces, which only walks examples/faces.
SUB_EXAMPLES = sorted((ROOT / "examples").glob("*/plant.yaml"))
TYPES = sorted((ROOT / "types").glob("*/type.yaml"))


class UniqueKeyLoader(yaml.SafeLoader):
    def construct_mapping(self, node, deep=False):
        seen = set()
        for key_node, _ in node.value:
            key = self.construct_object(key_node, deep=deep)
            if key in seen:
                raise ValueError(
                    f"duplicate key {key!r} at line {key_node.start_mark.line + 1}"
                )
            seen.add(key)
        return super().construct_mapping(node, deep=deep)


def load(path: Path):
    with path.open(encoding="utf-8") as handle:
        return yaml.load(handle, Loader=UniqueKeyLoader)


def negative_cases(schema):
    validator = Draft202012Validator(schema)
    # Pinned by name, not by sort order: adding a face example must not silently
    # change what the negative cases mutate.
    base = load(ROOT / "examples" / "plant.example.yaml")
    failures = []

    def expect_reject(name, mutate):
        config = copy.deepcopy(base)
        mutate(config)
        errors = list(validator.iter_errors(config))
        if not errors:
            failures.append(f"{name}: schema accepted a case that should be rejected")

    def variable(config, index=0):
        return config["device_types"]["tank"]["variables"][index]

    expect_reject(
        "client owner with R access",
        lambda c: variable(c, 3).__setitem__("access", "R"),
    )
    expect_reject("source owner with RW access", lambda c: variable(c).__setitem__("access", "RW"))
    expect_reject("legacy W access", lambda c: variable(c).__setitem__("access", "W"))
    expect_reject(
        "enum object instead of array",
        lambda c: variable(c).__setitem__("enum", {"0": "off", "1": "on"}),
    )
    expect_reject("rest bind off", lambda c: c["rest"].__setitem__("bind", "off"))
    expect_reject(
        "driver bind off",
        lambda c: c["drivers"]["modbus_gw1"].__setitem__("bind", "off"),
    )

    # These fields are part of the v1 schema收口 and should be accepted.
    accepted = copy.deepcopy(base)
    variable(accepted, 0)["enum"] = [{"value": 0, "label": "zero"}]
    accepted["devices"][0]["enabled"] = True
    errors = list(validator.iter_errors(accepted))
    if errors:
        failures.append(f"accepted fields rejected: {errors[0].message}")

    # unit_id is a cross-field rule, not expressible in this schema by context.
    semantic = copy.deepcopy(base)
    semantic["device_types"]["tank"].setdefault("bindings", {}).setdefault("modbus", {})[
        "unit_id"
    ] = 1
    if not type_level_unit_ids(semantic):
        failures.append("type-level unit_id was not detected by semantic check")
    return failures


def type_level_unit_ids(config):
    hits = []
    for type_name, device_type in config.get("device_types", {}).items():
        modbus = device_type.get("bindings", {}).get("modbus")
        if isinstance(modbus, dict) and "unit_id" in modbus:
            hits.append(type_name)
    return hits


def main() -> int:
    schema = load(SCHEMA)
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)

    if not EXAMPLES:
        print("schema-check: no example configs found", file=sys.stderr)
        return 1
    # One example per protocol face. 8 landed in M5; s7ppi (T3.1c) is the ninth,
    # dlt645 (T3.2f) the tenth.
    # The count is a guard, not a target: adding a face must add its example here
    # and in examples_faces.rs's list, or this check fails on purpose.
    expected_faces = 10
    if len(FACE_EXAMPLES) != expected_faces:
        print(
            f"schema-check: expected {expected_faces} face examples, "
            f"found {len(FACE_EXAMPLES)}",
            file=sys.stderr,
        )
        return 1
    for example in [*EXAMPLES, *FACE_EXAMPLES, *SUB_EXAMPLES]:
        config = load(example)
        errors = sorted(validator.iter_errors(config), key=lambda e: list(e.path))
        if errors:
            for error in errors:
                print(f"{example.relative_to(ROOT)}: {error.message}", file=sys.stderr)
            return 1

    for type_path in TYPES:
        type_def = load(type_path)
        name = type_path.parent.name
        wrapped = {
            "version": 1,
            "plant": {"id": f"type-{name}"},
            "device_types": {name: type_def},
            "devices": [{"id": "d1", "type": name}],
        }
        errors = sorted(validator.iter_errors(wrapped), key=lambda e: list(e.path))
        if errors:
            for error in errors:
                print(f"{type_path}: {error.message}", file=sys.stderr)
            return 1
        if not (type_path.parent / "default.lua").is_file():
            print(f"{type_path}: default.lua is missing", file=sys.stderr)
            return 1
        type_hits = type_level_unit_ids(config)
        if type_hits:
            print(
                f"{example.name}: unit_id is only allowed at device-level bindings.modbus: "
                + ", ".join(type_hits),
                file=sys.stderr,
            )
            return 1

    failures = negative_cases(schema)
    if failures:
        for failure in failures:
            print(f"schema-check: {failure}", file=sys.stderr)
        return 1
    print(
        f"schema-check: ok ({len(EXAMPLES)} example(s), {len(FACE_EXAMPLES)} face example(s), "
        f"{len(SUB_EXAMPLES)} sub-example(s), {len(TYPES)} type template(s))"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
