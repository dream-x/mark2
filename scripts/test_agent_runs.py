import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class ArchiveTest(unittest.TestCase):
    def test_hooks_search_and_redelivery(self):
        with tempfile.TemporaryDirectory() as directory:
            command = [sys.executable, str(Path(__file__).with_name("agent_runs.py")),
                       "--db", directory + "/runs.db"]
            def run(*args, event=None):
                return subprocess.check_output(command + list(args), text=True,
                                               input=json.dumps(event))
            for agent in ("codex", "claude", "qwen"):
                event = dict(session_id="s", last_assistant_message="Исправлена компакция")
                if agent == "codex":
                    event["turn_id"] = "t"
                    run("hook", agent, event=event)
                run("hook", agent, event=event)
            transcript = Path(directory) / "events.jsonl"
            transcript.write_text(json.dumps(dict(type="assistant.message",
                                      data=dict(content="Готова компакция"))))
            run("hook", "copilot", event=dict(sessionId="s", timestamp=123,
                                              transcriptPath=str(transcript)))
            self.assertEqual(len(run("search", "компакция").splitlines()), 4)
            self.assertEqual(len(run("stats").splitlines()), 4)

    def test_install_preserves_hooks_and_archives_two_turns(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            path = home / ".gemini/settings.json"
            path.parent.mkdir()
            existing = {"hooks": {"AfterAgent": [{"hooks": [
                {"type": "command", "name": "existing", "command": "true"}
            ]}]}}
            path.write_text(json.dumps(existing))
            installer = Path(__file__).with_name("install_agent_runs.py")
            install = [sys.executable, str(installer), "--home", directory]
            subprocess.check_output(install)
            subprocess.check_output(install)
            groups = json.loads(path.read_text())["hooks"]["AfterAgent"]
            self.assertEqual(groups[:-1], existing["hooks"]["AfterAgent"])
            backups = list(path.parent.glob("settings.json.before-agent-runs-*"))
            self.assertEqual(len(backups), 1)
            self.assertEqual(json.loads(backups[0].read_text()), existing)
            self.assertEqual(groups[-1]["hooks"][0]["name"], "agent-runs-archive")
            command = groups[-1]["hooks"][0]["command"]
            for key, word in ((1, "маяк"), (2, "компас"), (2, "компас")):
                output = subprocess.check_output(command, shell=True, text=True, input=json.dumps(
                    dict(session_id="s", timestamp=key, prompt_response=f"архив {word}")
                ))
                self.assertEqual(json.loads(output), {})
            archive = home / ".local/share/agent-runs"
            cli = [sys.executable, str(archive / "agent_runs.py"),
                   "--db", str(archive / "runs.sqlite3")]
            stats = json.loads(subprocess.check_output(cli + ["stats"]))
            self.assertEqual(stats, dict(agent="gemini", stop_events=2, sessions=1))
            hits = subprocess.check_output(cli + ["search", "архив"]).splitlines()
            self.assertEqual({json.loads(hit)["excerpt"] for hit in hits},
                             {"[архив] маяк", "[архив] компас"})

    def test_antigravity_archives_only_final_model_text(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transcript = root / "transcript.jsonl"
            transcript.write_text("\n".join(json.dumps(entry) for entry in [
                {"type": "USER_INPUT", "content": "promptmarker"},
                {"source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
                 "step_index": 2, "created_at": "now", "content": "answermarker"},
            ]))
            command = [sys.executable, str(Path(__file__).with_name("agent_runs.py")),
                       "--db", str(root / "runs.db")]
            event = dict(conversationId="s", transcriptPath=str(transcript),
                         terminationReason="model_stop", workspacePaths=[directory])
            for fully_idle in (False, True, True):
                event["fullyIdle"] = fully_idle
                result = subprocess.check_output(command + ["hook", "antigravity"],
                                                 input=json.dumps(event), text=True)
                self.assertEqual(json.loads(result), {"decision": "allow"})
            hits = subprocess.check_output(command + ["search", "answermarker"]).splitlines()
            self.assertEqual(len(hits), 1)
            self.assertEqual(subprocess.check_output(command + ["search", "promptmarker"]), b"")


if __name__ == "__main__":
    unittest.main()
