"""Install local agent archive hooks, preserving existing settings."""
from datetime import datetime, timezone
import argparse
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile


CONFIGS = {
    "codex": (".codex/hooks.json", "Stop"),
    "claude": (".claude/settings.json", "Stop"),
    "qwen": (".qwen/settings.json", "Stop"),
    "copilot": (".copilot/hooks/agent-runs.json", "agentStop"),
    "gemini": (".gemini/settings.json", "AfterAgent"),
    "antigravity": (".gemini/config/hooks.json", "Stop"),
}
EXTENSIONS = {
    "opencode": ".config/opencode/plugins/agent-runs.js",
    "pi": ".pi/agent/extensions/agent-runs.js",
    "omp": ".omp/agent/extensions/agent-runs.js",
}
SOURCE = Path(__file__).resolve().parent


def update(path, content, stamp):
    path = path.resolve()
    if path.exists():
        previous = path.read_bytes()
        if previous == content:
            return
        backup = path.with_name(f"{path.name}.before-agent-runs-{stamp}")
        with backup.open("xb") as stream:
            stream.write(previous)
        mode = stat.S_IMODE(path.stat().st_mode)
    else:
        mode = 0o600
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        try:
            stream.write(content)
            stream.flush()
            os.fchmod(stream.fileno(), mode)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def install(home):
    os.umask(0o077)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    archive = home / ".local/share/agent-runs"
    script = archive / "agent_runs.py"
    db = archive / "runs.sqlite3"
    update(script, (SOURCE / script.name).read_bytes(), stamp)
    command = [sys.executable, str(script), "--db", str(db), "hook"]
    for agent, (location, event) in CONFIGS.items():
        path = home / location
        config = json.loads(path.read_bytes()) if path.exists() else {}
        incoming = json.loads(subprocess.check_output([*command[:-1], "config", agent]))
        if "version" in incoming:
            config.setdefault("version", incoming["version"])
        hooks = config.setdefault("hooks", {}).setdefault(event, [])
        for hook in incoming["hooks"][event]:
            if hook not in hooks:
                hooks.append(hook)
        update(path, (json.dumps(config, ensure_ascii=False, indent=2) + "\n").encode(), stamp)
        print(f"{agent}: {path}")

    for agent, location in EXTENSIONS.items():
        path = home / location
        template = "opencode.js" if agent == "opencode" else "pi.js"
        plugin = (SOURCE / "agent_runs_adapters" / template).read_text()
        settings = f"const archiveCommand = {json.dumps([*command, agent])};\n"
        update(path, (settings + plugin).encode(), stamp)
        print(f"{agent}: {path}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path.home())
    install(parser.parse_args().home.resolve())
