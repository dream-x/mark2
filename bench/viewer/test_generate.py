#!/usr/bin/env python3
"""Тест генератора вьюера: python3 bench/viewer/test_generate.py"""
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate as g  # noqa: E402

assert g.harness("/Users/x/projects/mark2/target/release/mark2") == "mark2"
assert g.harness("/Users/x/projects/mark2/bench/shims/mark2-qwc-shim.sh") == "qwc"
assert g.harness("/tmp/scratchpad/dsh/mark2-omp-shim.sh") == "omp"
assert g.harness("") == "mark2"

assert g.row_key("qwen4max", "mark2") == "qwen4max"
assert g.row_key("qwen4max", "qwc") == "qwen4max@qwc"

assert g.harness_from_label("20261120-141040-qwc-qwen4max-all") == "qwc"
assert g.harness_from_label("20261120-170143-mark2-qwen27udq4-all") == "mark2"
assert g.harness_from_label("20261103-004330-full-v2") == "mark2"

with tempfile.TemporaryDirectory() as tmp:
    d = Path(tmp) / "20261120-141040-qwc-qwen4max-all"
    d.mkdir()
    assert g.load_progress(d, {}) is None
    (d / "progress.log").write_text(
        "bench 20261120-141040-qwc-qwen4max-all: 1 моделей × 27 задач → …\n"
        "[qwen4max] прогрев…\n"
        "[qwen4max] T01 run 1/3 … pass 5.5s\n"
        "[qwen4max] T01 run 2/3 … fail 120.0s\n"
        "[qwen4max] T25 run 1/1 …\n"
    )
    data = g.load_progress(d, {"qwen4max": {"model": "qwen4-max", "base_url": "http://127.0.0.1:8092/v1"}})
    assert data["partial"] is True
    assert data["started_at"] == "2026-11-20T11:10:40Z", data["started_at"]
    assert g.harness(data["config"]["mark2"]) == "qwc"
    assert data["config"]["models"] == [
        {"alias": "qwen4max", "model": "qwen4-max", "base_url": "http://127.0.0.1:8092/v1", "timeout_multiplier": None}
    ]
    assert [(r["task"], r["repeat"], r["pass"], r["wall_time_seconds"]) for r in data["runs"]] == [
        ("T01", 1, True, 5.5), ("T01", 2, False, 120.0)
    ], "прерванный повтор без вердикта не считается"

print("generate: все проверки прошли")
