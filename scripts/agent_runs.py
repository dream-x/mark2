"""Local, cross-agent Stop hook and searchable result archive."""
import argparse
import json
import os
from pathlib import Path
import shlex
import sqlite3
import sys
import time

COMMAND_HOOK_AGENTS = ("codex", "claude", "qwen", "copilot", "gemini", "antigravity")
AGENTS = (*COMMAND_HOOK_AGENTS, "opencode", "pi", "omp")


def transcript_entries(path):
    try:
        with Path(path).expanduser().open(encoding="utf8") as stream:
            for line in stream:
                try:
                    entry = json.loads(line)
                except ValueError:
                    continue
                if isinstance(entry, dict):
                    yield entry
    except (OSError, UnicodeError):
        return


def copilot_answer(transcript, timestamp):
    # The Stop hook can arrive before the CLI flushes its JSONL writer.
    deadline = time.monotonic() + 0.75
    while True:
        answer = ""
        for entry in transcript_entries(transcript):
            if entry.get("type") == "user.message":
                answer = ""
            if entry.get("type") == "assistant.message":
                answer = entry.get("data", {}).get("content") or ""
        if answer or not timestamp or time.monotonic() >= deadline:
            return answer
        time.sleep(0.05)


def record(db, agent, event):
    session = event.get("session_id") or event.get("sessionId") or event.get("conversationId")
    if not session:
        raise ValueError("missing session ID")
    transcript = event.get("transcript_path") or event.get("transcriptPath") or ""
    answer = event.get("last_assistant_message") or event.get("prompt_response") or ""
    key = event.get("turn_id") or event.get("timestamp")
    cwd = event.get("cwd", "")
    if agent == "copilot" and transcript and not answer:
        answer = copilot_answer(transcript, key)
    if agent == "antigravity":
        if event.get("terminationReason") != "model_stop" or not event.get("fullyIdle"):
            return
        cwd = next(iter(event.get("workspacePaths") or []), "")
        if transcript:
            for entry in transcript_entries(transcript):
                if entry.get("type") == "USER_INPUT":
                    answer = ""
                if (entry.get("source"), entry.get("type"), entry.get("status")) == (
                    "MODEL", "PLANNER_RESPONSE", "DONE"
                ) and entry.get("content"):
                    answer = entry["content"]
                    key = f'{entry.get("step_index")}:{entry.get("created_at")}'
        if not answer:
            return
    with db:
        row = db.execute("""INSERT INTO stops(agent,session,event_key,cwd,transcript,answer,event)
            VALUES (?,?,?,?,?,?,?) ON CONFLICT(agent,session,event_key,event) DO NOTHING""",
            (agent, session, key, cwd, transcript, answer,
             event.get("hook_event_name", "Stop")))
        if row.rowcount:
            db.execute("INSERT INTO search(rowid,answer,cwd) VALUES (?,?,?)",
                       (row.lastrowid, answer, cwd))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", type=Path, default=Path.home()/".local/share/agent-runs/runs.sqlite3")
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("hook").add_argument("agent", choices=AGENTS)
    sub.add_parser("config").add_argument("agent", choices=COMMAND_HOOK_AGENTS)
    sub.add_parser("search").add_argument("query")
    sub.add_parser("stats")
    args = parser.parse_args()
    if args.action == "config":
        command = shlex.join([sys.executable, str(Path(__file__).resolve()), "--db",
                              str(args.db.resolve()), "hook", args.agent])
        hook = {"type": "command", "command": command}
        config = {"hooks": {"Stop": [{"hooks": [hook]}]}}
        if args.agent == "copilot":
            config = {"version": 1, "hooks": {"agentStop": [{"type": "command", "bash": command}]}}
        elif args.agent == "gemini":
            hook["name"] = "agent-runs-archive"
            config = {"hooks": {"AfterAgent": [{"hooks": [hook]}]}}
        elif args.agent == "antigravity":
            config = {"hooks": {"Stop": [hook]}}
        print(json.dumps(config, indent=2))
        return
    os.umask(0o077)
    args.db.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(args.db, timeout=10)
    db.executescript("""
        CREATE TABLE IF NOT EXISTS stops(id INTEGER PRIMARY KEY, agent TEXT, session TEXT,
          event_key TEXT, cwd TEXT, transcript TEXT, answer TEXT, event TEXT,
          received_at TEXT DEFAULT CURRENT_TIMESTAMP, UNIQUE(agent,session,event_key,event));
        CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(answer,cwd,content='stops',content_rowid='id');
    """)
    if args.action == "hook":
        record(db, args.agent, json.load(sys.stdin))
        print('{"decision":"allow"}' if args.agent == "antigravity" else "{}")
    elif args.action == "stats":
        for row in db.execute("""SELECT agent,count(*),count(DISTINCT session) FROM stops
                                 GROUP BY agent ORDER BY agent"""):
            print(json.dumps(dict(zip(("agent", "stop_events", "sessions"), row))))
    else:
        literal = '"' + args.query.replace('"', '""') + '"'
        for row in db.execute("""SELECT agent,session,received_at,transcript,
             snippet(search,0,'[',']','…',24) FROM search JOIN stops ON stops.id=search.rowid
             WHERE search MATCH ? ORDER BY rank LIMIT 50""", (literal,)):
            print(json.dumps(dict(zip(("agent","session","received_at","transcript","excerpt"), row)),
                             ensure_ascii=False))


if __name__ == "__main__":
    main()
