# MCP

Liftgate offers its operations as MCP tools.

- **HTTP**: `POST /mcp` on the gateway (Streamable HTTP, JSON answers). Send the gateway key like any API call; send `X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID` so `liftgate_session_self` and `{"session": "self"}` mean your session.
- **stdio**: `lg mcp` bridges stdio to the gateway, reading the gateway address and key from the local Liftgate state (no key on the command line) and `LIFTGATE_LAUNCH_ID` from the environment. Launchers add it to a harness's session-only MCP configuration with `--mcp`.

Tools are named `liftgate_<operation id>` (`GET /api/guide` lists them). Arguments are the operation's path and query parameters plus the fields of its JSON body (`body` for whole documents). A tool's result is the operation's JSON answer; refusals come back as tool errors carrying the API's error envelope.

Annotations: reads are `readOnlyHint`; commits, deletions and immediate changes are `destructiveHint`. Drafts are neither: editing a changeset changes nothing until `liftgate_changeset_commit`.

Resources: `liftgate://guide/<topic>` (Markdown) for every guide topic.

Work in a changeset, simulate, and commit once at the end (topic `self-tuning`).
