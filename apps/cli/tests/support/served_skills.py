"""Drive the CLI against real HTTP, including the request-wide limits."""

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[4]
                       / ".agents/skills/verify-skill-studio/scripts"))
from served_skills_fixture import server

with tempfile.TemporaryDirectory() as home, server() as fixture:
    base = f"http://127.0.0.1:{fixture.server_port}"
    env = {"PATH": os.defpath, "HOME": home, "SKILL_STUDIO_TELEMETRY": "0",
           "http_proxy": "http://127.0.0.1:1", "no_proxy": ""}
    threading.Thread(target=fixture.serve_forever, daemon=True).start()

    def run(path, success=True, endpoint=None, expected_exit=None):
        fixture.calls.clear()
        proc = subprocess.run([sys.argv[1], "served-skills", "--server", "My server",
                               "--url", endpoint or base + path, "--json"], capture_output=True, env=env,
                              timeout=8, check=False)
        assert (proc.returncode == 0) == success, (proc.stdout, proc.stderr)
        if expected_exit is not None:
            assert proc.returncode == expected_exit, (proc.returncode, proc.stdout)
        data = json.loads(proc.stdout)
        assert data["server"] == "My server", data
        return data

    invalid = run("", False, base.replace("http://", "http://user:secret@"))
    assert invalid["error"]["code"] == "invalid_request" and "secret" not in str(invalid)
    assert not fixture.calls
    catalog = run("/mcp")["catalog"]
    assert [s["name"] for s in catalog["skills"]] == ["served-check", "served-notes"]
    assert catalog["skills"][0] == {
        "name": "served-check", "description": "Description of served-check",
        "uri": "catalog://fixture/served-check/SKILL.md",
    }
    assert fixture.calls == [("server/discover", None), ("skills/list", None),
                             ("skills/list", "next catalog page")]
    assert run("/empty")["catalog"] == {"status": "listed", "skills": []}
    assert run("/unsupported")["catalog"] == {"status": "unsupported"}
    assert fixture.calls == [("server/discover", None)]
    for path in ("/legacy", "/legacy-session"):
        assert run(path)["catalog"] == {"status": "unsupported"}
        assert fixture.calls == [("server/discover", None)]
    assert len(run("/stream")["catalog"]["skills"]) == 1
    assert run("/many", False)["error"]["code"] == "incomplete"
    assert len(fixture.calls) == 11
    assert run("/bytes", False)["error"]["code"] == "incomplete"
    assert run("/redirect", False, expected_exit=5)["error"]["code"] == "execution_failed"
    assert len(fixture.calls) == 1
    assert run("/slow", False)["error"]["code"] == "incomplete"
    fixture.shutdown()
    fixture.server_close()
    assert run("/mcp", False, expected_exit=74)["error"]["code"] == "io"

# Replay the recorded remote use beside a locally installed skill of the same name.
with tempfile.TemporaryDirectory() as home:
    root = Path(__file__).resolve().parents[4]
    recording = root / "docs/verification/pi-served-skill.jsonl"
    subprocess.run([sys.executable, root / ".agents/skills/verify-skill-studio/scripts/check_pi_served_skill.py",
                    "--check", recording], check=True)
    local = Path(home) / ".pi/agent/skills/served-check"
    local.mkdir(parents=True)
    (local / "SKILL.md").write_text("---\nname: served-check\ndescription: Local control.\n---\n")
    sessions = Path(home) / ".pi/agent/sessions/control"
    sessions.mkdir(parents=True)
    now = datetime.now(timezone.utc).isoformat()
    session = sessions / "recording.jsonl"
    records = [json.loads(line) for line in recording.read_text().splitlines()]
    session.write_text("".join(json.dumps({**row, "timestamp": now}) + "\n" for row in records))

    def local_uses():
        result = subprocess.check_output([sys.argv[1], "usage", "--agent", "pi", "--include-zero", "--home", home, "--json"],
                                         env={"HOME": home, "PATH": os.defpath, "SKILL_STUDIO_TELEMETRY": "0"})
        return [(row["skill"], row["uses"]) for row in json.loads(result)["rows"]]

    assert local_uses() == [("served-check", 0)]
    with session.open("a") as out:
        call = {"type": "toolCall", "name": "read", "arguments": {"path": str(local / "SKILL.md")}}
        print(json.dumps({"type": "message", "timestamp": now, "message": {"role": "assistant", "content": [call]}}),
              file=out)
    assert local_uses() == [("served-check", 1)]
