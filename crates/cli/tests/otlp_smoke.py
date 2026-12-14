"""Exercise the real CLI with a scripted SSE model and an OTLP/HTTP receiver."""
import json
import os
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def check_resume(binary, tmp, origin, env, spans):
    session_file, = Path(tmp, ".mark2/sessions").rglob("*.jsonl")
    session_id = json.loads(session_file.read_text().splitlines()[0])["id"]
    cmd = [binary, "--model", "fixture", "--base-url", origin + "/v1"]
    subprocess.run(cmd + ["-p", "-C", tmp, "--continue", "next"],
                   capture_output=True, timeout=30, check=True, env=env)

    # Load that same JSONL from an editor and wait for a complete turn before EOF.
    with subprocess.Popen(cmd + ["--acp"], text=True, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        timer = threading.Timer(30, proc.kill)
        timer.start()
        try:
            for i, (method, params) in enumerate([
                ("initialize", dict(protocolVersion=1, clientCapabilities={})),
                ("session/load", dict(cwd=tmp, mcpServers=[], sessionId=session_id)),
                ("session/prompt", dict(sessionId=session_id, prompt=[dict(type="text", text="again")])),
            ], 1):
                packet = dict(jsonrpc="2.0", id=i, method=method, params=params)
                print(json.dumps(packet), file=proc.stdin, flush=True)
                for line in proc.stdout:
                    reply = json.loads(line)
                    if reply.get("id") == i:
                        assert "result" in reply, reply
                        break
                else:
                    raise AssertionError("ACP closed before replying")
            proc.stdin.close()
            assert proc.wait() == 0
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()

    sessions = [s for s in spans if s["name"] == "mark2.session"]
    assert len(sessions) == 3, sessions
    for session in sessions:
        attrs = {a["key"]: a["value"] for a in session["attributes"]}
        assert attrs["session.id"]["stringValue"] == session_id
        assert attrs["gen_ai.request.model"]["stringValue"] == "fixture"
        assert any(s["name"] == "mark2.turn" and s["parentSpanId"] == session["spanId"]
                   for s in spans)


def check(binary, exit_code):
    spans = []
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            packet = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/v1/traces":
                for resource in packet["resourceSpans"]:
                    for scope in resource["scopeSpans"]:
                        spans.extend(scope["spans"])
                payload, mime = b"{}", "application/json"
            else:
                assert self.path == "/v1/chat/completions"
                requests.append(packet)
                if len(requests) == 1:
                    edit = dict(path="example.txt", old_string="before", new_string="after")
                    delta = {"tool_calls": [dict(index=0, id="fixture-edit", type="function",
                                                 function=dict(name="edit", arguments=json.dumps(edit)))]}
                    reason = "tool_calls"
                else:
                    delta, reason = {"content": "finished"}, "stop"
                event = dict(choices=[dict(index=0, delta=delta, finish_reason=reason)])
                payload = ("data: " + json.dumps(event) + "\n\ndata: [DONE]\n\n").encode()
                mime = "text/event-stream"
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server, tempfile.TemporaryDirectory() as tmp:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}"
        env = {k: v for k, v in os.environ.items() if not k.startswith("OTEL_")}
        env.update(HOME=tmp, OTEL_EXPORTER_OTLP_ENDPOINT=origin,
                   OTEL_EXPORTER_OTLP_TRACES_PROTOCOL="http/json")
        config = Path(tmp, ".config/mark2/config.toml")
        config.parent.mkdir(parents=True)
        config.write_text(f'[agent]\npost_edit_command = "exit {exit_code}"\n')
        example = Path(tmp, "example.txt")
        example.write_text("before")
        try:
            result = subprocess.run([binary, "-p", "--yolo", "--model", "fixture",
                                     "--base-url", origin + "/v1", "-C", tmp, "PRIVATE_PROMPT_925"],
                                    capture_output=True, text=True, timeout=30, env=env)
            if exit_code == 0:
                check_resume(binary, tmp, origin, env, spans)
        finally:
            server.shutdown()
        assert result.returncode == 0, result.stderr
        assert example.read_text() == "after"
        edit_trace = next(s["traceId"] for s in spans if s["name"] == "mark2.tool")
        edit_spans = [s for s in spans if s["traceId"] == edit_trace]
        by_name = {s["name"]: s for s in edit_spans}
        assert sum(s["name"] == "mark2.model" for s in edit_spans) == 2, by_name.keys()
        parent = by_name["mark2.session"]
        for name in ("mark2.turn", "mark2.tool", "mark2.post_edit"):
            child = by_name[name]
            assert child["parentSpanId"] == parent["spanId"] and child["traceId"] == parent["traceId"]
            parent = child
        attrs = {a["key"]: a["value"] for a in child["attributes"]}
        assert attrs["outcome"]["stringValue"] == ("failed" if exit_code else "passed")
        assert int(attrs["exit_code"]["intValue"]) == exit_code
        if exit_code:
            assert child["status"]["code"] in (2, "STATUS_CODE_ERROR")
        assert "PRIVATE_PROMPT_925" not in json.dumps(spans)


if __name__ == "__main__":
    for code in (0, 7):
        check(sys.argv[1], code)
