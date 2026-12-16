#!/usr/bin/env python3
"""Собрать self-contained вьюер бенча mark2 из bench/results/* и bench/tasks/*.

Запуск: python3 bench/viewer/generate.py [--out DIR]
Пишет index.html (полный документ, для GitHub Pages) и fragment.html (body-only, для Artifact).
Данные вшиваются в страницу; сессии (transcripts) не публикуются. Секретов в results.json нет
(проверено сканированием), но генератор дополнительно вырезает поля с ключами api_key/token/secret.
"""
from __future__ import annotations

import argparse
import json
import re
import tomllib
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent  # bench/
RESULTS = ROOT / "results"
TASKS = ROOT / "tasks"
VIEWER = Path(__file__).resolve().parent

SECRET_KEY = re.compile(r"api_key|apikey|token|secret|password|authorization", re.I)
LAN_HOST = re.compile(r"white\.local|192\.168\.100\.235")


def scrub(obj):
    if isinstance(obj, dict):
        return {k: ("<redacted>" if SECRET_KEY.search(k) else scrub(v)) for k, v in obj.items()}
    if isinstance(obj, list):
        return [scrub(x) for x in obj]
    if isinstance(obj, str) and SECRET_KEY.search(obj) and "=" in obj:
        return "<redacted>"
    return obj


def hardware(base_url: str, model_id: str) -> dict:
    url = base_url or ""
    mid = model_id or ""
    if "api.z.ai" in url:
        return {"device": "cloud", "label": "z.ai Coding Plan", "detail": "облако, подписка"}
    if "openrouter" in url:
        return {"device": "cloud", "label": "OpenRouter", "detail": "облако"}
    if mid.endswith(":cloud") or mid.endswith("-cloud") or "cloud" in mid:
        return {"device": "cloud", "label": "Ollama Cloud", "detail": f"{mid} через локальный Ollama"}
    if "white.local" in url or "192.168.100.235" in url:
        port = url.split(":")[-1].split("/")[0]
        eng = "llama-server" if port in ("18084", "18083", "18082", "8080") else "Ollama"
        return {"device": "rtx5090", "label": f"RTX 5090 ({eng})", "detail": "Arch, 32 GB VRAM, 188 GiB RAM"}
    if ":8092" in url:
        return {"device": "cloud", "label": "Qwen subscription (proxy)", "detail": "qwen3.8-max / qwen4-max, локальный прокси-шим"}
    if ":8094" in url:
        return {"device": "strata", "label": "Strata · inkling SQ-20", "detail": "эндпоинт 127.0.0.1:8094 (туннель/локальный Strata)"}
    if ":8081" in url:
        return {"device": "mac", "label": "Mac · llama-server", "detail": "UD-кванты qwen3.8-27b, MacBook Pro M4 Max, 128 GB"}
    if ":11434" in url:
        return {"device": "mac", "label": "Mac · Ollama", "detail": "MacBook Pro M4 Max, 128 GB unified memory"}
    return {"device": "other", "label": url or "не указано", "detail": mid}


HARNESSES = {
    "mark2": "mark2",
    "qwc": "Qwen Code",
    "omp": "omp",
    "dsh": "dsh",
}


def harness(bin_path: str) -> str:
    """Харнесс прогона по бинарю ранера (`--mark2`): чужие идут через шимы mark2-<id>-shim.sh."""
    m = re.search(r"mark2-([a-z0-9]+)-shim\.sh$", bin_path or "")
    if m:
        return m.group(1)
    return "mark2"


def row_key(alias: str, harness_id: str) -> str:
    """Строка таблиц — пара харнесс × модель; у mark2 ключ — голый алиас (старые ссылки живут)."""
    return alias if harness_id == "mark2" else f"{alias}@{harness_id}"


def load_tasks() -> list[dict]:
    tasks = []
    for d in sorted(TASKS.iterdir()):
        if not d.is_dir():
            continue
        m = re.match(r"(T\d+)-(.+)", d.name)
        if not m:
            continue
        tid, slug = m.group(1), m.group(2)
        meta = {}
        tf = d / "task.toml"
        if tf.exists():
            meta = tomllib.loads(tf.read_text()).get("task", {})
        tags = meta.get("tags", [])
        if "project" in tags:
            tier = "project"
        elif tid in ("T15", "T22", "T23"):
            tier = "context"
        elif "memory" in tags:
            tier = "memory"
        elif "review" in tags:
            tier = "review"
        elif "hard" in tags:
            tier = "hard"
        else:
            tier = "base"
        tasks.append({
            "id": tid, "slug": slug, "tags": tags, "tier": tier,
            "timeout": meta.get("timeout_seconds"), "context_limit": meta.get("context_limit"),
            "max_turns": meta.get("max_turns"), "policy": meta.get("policy"),
        })
    return tasks


PROGRESS_LINE = re.compile(r"^\[(?P<alias>[^\]]+)\] (?P<task>T\d+) run (?P<rep>\d+)/\d+ … (?P<v>pass|fail) (?P<wall>[\d.]+)s$")


def models_by_alias() -> dict:
    f = ROOT / "models.toml"
    if not f.exists():
        return {}
    return {m["alias"]: m for m in tomllib.loads(f.read_text()).get("models", [])}


def harness_from_label(name: str) -> str:
    """Обрезанный прогон без config: харнесс — префикс метки (`<ts>-qwc-…`), как у шимов."""
    label = re.sub(r"^\d{8}-\d{6}-", "", name)
    head = label.split("-", 1)[0]
    return head if head in HARNESSES else "mark2"


def load_progress(d: Path, matrix: dict) -> dict | None:
    """Прерванный прогон: results.json нет, вердикты и тайминги — только в progress.log."""
    p = d / "progress.log"
    if not p.exists():
        return None
    rows = [m.groupdict() for m in map(PROGRESS_LINE.match, p.read_text().splitlines()) if m]
    if not rows:
        return None
    ts = re.match(r"\d{8}-\d{6}", d.name)
    started = ""
    if ts:
        local = datetime.strptime(ts[0], "%Y%m%d-%H%M%S").replace(tzinfo=timezone(timedelta(hours=3)))
        started = local.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
    models = []
    for alias in dict.fromkeys(r["alias"] for r in rows):
        m = matrix.get(alias, {})
        models.append({"alias": alias, "model": m.get("model", ""), "base_url": m.get("base_url", ""),
                       "timeout_multiplier": m.get("timeout_multiplier")})
    runs = [{"model": r["alias"], "task": r["task"], "repeat": int(r["rep"]),
             "pass": r["v"] == "pass", "wall_time_seconds": float(r["wall"])} for r in rows]
    return {"started_at": started, "label": re.sub(r"^\d{8}-\d{6}-", "", d.name) + " (обрезан: progress.log)",
            "partial": True, "config": {"mark2": f"mark2-{harness_from_label(d.name)}-shim.sh", "models": models},
            "runs": runs}


def load_runs() -> tuple[list[dict], list[dict]]:
    runs, records = [], []
    matrix = models_by_alias()
    for d in sorted(RESULTS.iterdir()):
        if not d.is_dir():
            continue
        p = d / "results.json"
        if not p.exists():
            p = d / "checkpoint.json"
        if p.exists():
            try:
                data = json.loads(p.read_text())
            except Exception:
                continue
        else:
            data = load_progress(d, matrix)
            if data is None:
                continue
        res = data.get("results", data)
        rr = res.get("runs", [])
        if not rr:
            continue
        cfg = res.get("config", data.get("config", {})) or {}
        h_id = harness(cfg.get("mark2") or "")
        models = []
        for m in cfg.get("models", []):
            hw = hardware(m.get("base_url", ""), m.get("model", ""))
            models.append({
                "alias": row_key(m.get("alias"), h_id), "model_alias": m.get("alias"),
                "model": m.get("model"),
                "base_url": LAN_HOST.sub("<хост скрыт>", m.get("base_url") or ""),
                "multiplier": m.get("timeout_multiplier"),
                "hw": hw,
            })
        started = res.get("started_at") or data.get("started_at") or ""
        finished = res.get("finished_at") or data.get("finished_at") or ""
        label = res.get("label") or data.get("label") or d.name
        npass = sum(1 for r in rr if r.get("pass"))
        runs.append({
            "id": d.name, "label": label, "started": started, "finished": finished,
            "harness": h_id, "partial": bool(res.get("partial")),
            "models": models, "total": len(rr), "pass": npass,
            "tasks": sorted({r.get("task") for r in rr}),
        })
        hw_by_alias = {m["model_alias"]: m["hw"] for m in models}
        mid_by_alias = {m["model_alias"]: m["model"] for m in models}
        for r in rr:
            alias = r.get("model")
            sess = r.get("session") or {}
            har = r.get("harness") or {}
            tok = r.get("tokens") or {}
            ver = r.get("verify") or {}
            vstderr = LAN_HOST.sub("<хост скрыт>", (ver.get("stderr") or "")[:400])
            vstdout = LAN_HOST.sub("<хост скрыт>", (ver.get("stdout") or "")[:200])
            records.append({
                "run": d.name, "alias": row_key(alias, h_id), "model_alias": alias, "harness": h_id,
                "model_id": r.get("model_id") or mid_by_alias.get(alias, ""),
                "hw": hw_by_alias.get(alias, {"device": "other", "label": "?"}),
                "task": r.get("task"), "repeat": r.get("repeat"),
                "pass": bool(r.get("pass")), "exit": r.get("exit_code"),
                "timed_out": bool(r.get("timed_out")),
                "wall": r.get("wall_time_seconds"), "timeout": r.get("timeout_seconds"),
                "tin": tok.get("input"), "tout": tok.get("output"), "tcached": tok.get("cached"),
                "msgs": sess.get("assistant_messages"), "tools": sess.get("tool_uses"),
                "tool_errors": sess.get("tool_errors"), "compactions": sess.get("compactions"),
                "stop": sess.get("stop_reason"),
                "coerced": har.get("coerced"), "churn": har.get("nudges_write_churn"),
                "loop": har.get("nudges_loop_detection"), "post_edit": har.get("post_edit_failures"),
                "verify_exit": ver.get("exit_code"), "verify_stderr": vstderr, "verify_stdout": vstdout,
                "error": LAN_HOST.sub("<хост скрыт>", (r.get("error") or "")[:200]),
                "started": r.get("started_at"),
            })
    return runs, records


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, default=VIEWER)
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    tasks = load_tasks()
    runs, records = load_runs()
    harness_ids = sorted({r["harness"] for r in runs}, key=lambda h: (h != "mark2", h))
    data = {
        "generated": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "tasks": tasks, "runs": runs, "records": scrub(records),
        "harnesses": [{"id": h, "label": HARNESSES.get(h, h)} for h in harness_ids],
    }
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":"))
    template = (VIEWER / "template.html").read_text()
    if "__DATA__" not in template:
        raise SystemExit("в template.html нет плейсхолдера __DATA__")
    fragment = template.replace("__DATA__", payload)
    (args.out / "fragment.html").write_text(fragment)
    full = (
        "<!doctype html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"utf-8\">\n"
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n"
        "<title>mark2 bench — модели, железо, тулзы</title>\n</head>\n<body>\n"
        + fragment + "\n</body>\n</html>\n"
    )
    (args.out / "index.html").write_text(full)
    print(f"runs={len(runs)} records={len(records)} tasks={len(tasks)}")
    print(f"wrote {args.out/'index.html'} ({len(full)//1024} KiB) и fragment.html")


if __name__ == "__main__":
    main()
