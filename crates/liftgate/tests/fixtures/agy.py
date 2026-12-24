#!/usr/bin/env python3
"""One-model ACP peer. Each real handshake leaves a marker for the pool test."""

import json
import os
import shutil
import sys
import uuid
from pathlib import Path

HELP = "  --agent   Agent for the ACP session"
if "--version" in sys.argv:
    print("agy 1.6.1")
    sys.exit(0)
if sys.argv[1:2] != ["acp"]:
    sys.exit(1)
if "--help" in sys.argv:
    print(HELP)
    sys.exit(0)


def send(**message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


assert not Path("AGENTS.md").exists()
client_workspace = "--agent=liftgate-client" in sys.argv
if client_workspace:
    assert (Path.cwd() / ".agents/agents/liftgate-client.md").is_file()
else:
    # An agy that takes the option never runs its own main agent, whose tools
    # and subagents work on this machine.
    takes_agent = HELP.split()[0] == "--agent"
    assert ("--agent=liftgate" in sys.argv) == takes_agent
# Neither profile runs agy's own commands or what a person set up for agy. The
# conversations and the sign-in of the home are still there.
assert "--dangerously-skip-permissions" not in sys.argv
assert shutil.which(os.environ["ANTIGRAVITY_PYTHON"]) is None
folder = Path(sys.argv[sys.argv.index("--gemini-dir") + 1])
assert (folder / "antigravity-cli/kept").is_file()
assert not (folder / "config/mcp_config.json").exists()
assert (folder / "config/.migrated").is_file()
rules = json.loads((folder / "config/config.json").read_text())
assert {"command(*)", "read_file(*)", "write_file(*)"} <= set(
    rules["userSettings"]["globalPermissionGrants"]["deny"]
)
agent = (folder / "config/agents/liftgate.md").read_text()
assert "\ntools: [search_web, read_url_content]\n" in agent
servers = {}


def check_permissions(sid):
    server = servers[sid]
    for i, (target, tool, name, allowed) in enumerate([
        (server, "lookup", "call_mcp_tool", True),
        (server + "2", "lookup", "call_mcp_tool", False),
        # The gateway answers for each name on its server.
        (server, "unknown", "call_mcp_tool", True),
        (server, "lookup", "run_command", False),
        # The request asks for no web tools. Only the client agent waits for that.
        (server, "lookup", "read_url_content", not client_workspace),
    ]):
        request_id = f"perm-{i}"
        args = {"ServerName": target, "ToolName": tool, "Arguments": {}}
        send(method="session/request_permission", id=request_id, params={
            "sessionId": sid, "toolCall": {"name": name, "rawInput": args, "args": args},
            "options": [{"kind": kind, "optionId": kind}
                        for kind in ("allow_always", "allow_once", "reject_once")],
        })
        reply = json.loads(sys.stdin.readline())
        assert reply["id"] == request_id
        expected = {"outcome": "selected", "optionId": "allow_once"} if allowed else {"outcome": "cancelled"}
        assert reply["result"]["outcome"] == expected


for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    result = {}
    if method == "initialize":
        with Path(__file__).with_name("starts").open("a") as starts:
            print("start", file=starts)
        result = {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.6.1"}}
    elif method == "session/new":
        model = {"modelId": "gemini-4-carbon-high", "name": "Account model"}
        result = {"sessionId": str(uuid.uuid4()), "models": {"availableModels": [model]}}
        if request["params"].get("mcpServers"):
            servers[result["sessionId"]] = request["params"]["mcpServers"][0]["name"]
    elif method == "session/prompt":
        # 1.6.1 scans each block for slash commands before concatenation.
        blocks = [part["text"] for part in request["params"]["prompt"] if part["type"] == "text"]
        text = "".join(blocks)
        if any("/compact" in block.split() for block in blocks):
            text += "/compact"
        reply = "client-pong" if client_workspace else "gateway-pong"
        check_permissions(request["params"]["sessionId"])
        if "/compact" in text:
            reply += " " + text
        update = {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": reply},
        }
        send(method="session/update", params={
            "sessionId": request["params"]["sessionId"], "update": update
        })
        result = {"stopReason": "end_turn"}
    send(id=request["id"], result=result)
