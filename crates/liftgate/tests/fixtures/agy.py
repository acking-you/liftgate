#!/usr/bin/env python3
"""One-model ACP peer. Each real handshake leaves a marker for the pool test."""

import json
import sys
import uuid
from pathlib import Path

if "--version" in sys.argv:
    print("agy 1.6.1")
    sys.exit(0)
if sys.argv[1:2] != ["acp"]:
    sys.exit(1)


def send(**message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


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
    elif method == "session/prompt":
        # 1.6.1 scans each block for slash commands before concatenation.
        blocks = [part["text"] for part in request["params"]["prompt"] if part["type"] == "text"]
        text = "".join(blocks)
        if any("/compact" in block.split() for block in blocks):
            text += "/compact"
        update = {
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "gateway-pong " + text},
        }
        send(method="session/update", params={
            "sessionId": request["params"]["sessionId"], "update": update
        })
        result = {"stopReason": "end_turn"}
    send(id=request["id"], result=result)
