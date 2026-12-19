# MCP

Liftgate offers its operations as MCP tools.

- **HTTP**: `POST /mcp` on the gateway (Streamable HTTP, JSON answers). Send the gateway key like any API call; send `X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID` so `liftgate_session_self` and `{"session": "self"}` mean your session.
- **stdio**: `lg mcp` bridges stdio to the gateway, reading the gateway address and key from the local Liftgate state (no key on the command line) and `LIFTGATE_LAUNCH_ID` from the environment. Launchers (`lg cx`, `lg cc`, `lg oc`, `lg omp`, `lg pi`, `lg dsh`) add it to the harness's MCP configuration for that session only with `--mcp`.

One HTTP batch accepts up to `channel_capacity` messages including notifications.
An oversized batch returns HTTP 413 before any tool runs. Replies arrive in order
as a JSON array. Check for partial effects before retrying an interrupted batch.
The stdio bridge accepts up to 8 MiB per input line including the newline.
Single image calls can carry up to 17 MiB per line.

## Generate images

Start `lg mcp --images-only --image-route agy` to expose only
`liftgate_generate_image`. Discovery follows `GET /v1/images/models`.
A drawing needs a `prompt`. Pass requested controls as separate arguments,
for example `{"prompt":"Origami crane","size":"512x512","background":"transparent"}`.
Use `tools/list` for all settings. Generation consumes quota and may take
several minutes. Check an interrupted call before repeating it.

The tool returns text and image blocks. Send one tool call per stdio line
to save a copy on the client. Follow the display instructions in the result
and reuse the original path in `reference_images` for a variation.
HTTP and JSON-RPC batches use inline image data in both directions.
The full stdio bridge rejects local reference paths in batches before
forwarding any calls. Use `n` to request several images in one tool call.

## Tools and resources

Tools are named `liftgate_<operation id>` (`GET /api/guide` lists them). Arguments are the operation's path and query parameters plus the fields of its JSON body (`body` for whole documents). A tool's result is the operation's JSON answer; refusals come back as tool errors carrying the API's error envelope.

Annotations: reads are `readOnlyHint`; commits, deletions and immediate changes are `destructiveHint`. Drafts are neither: editing a changeset changes nothing until `liftgate_changeset_commit`.

Call `liftgate_host_metrics` for the serving machine's resource use. See
`liftgate://guide/host` for independently authorized terminal tools.

Resources:

- `liftgate://guide/<topic>` (Markdown): every guide topic.
- `liftgate://routes` (every graph) and `liftgate://routes/{id}` (one graph in effect), JSON.
- `liftgate://sessions/self/route` (your session's routing: its graph, bindings, tuned copy and timeline; needs the launch scope) and `liftgate://sessions/{id}/route`.

They are read when asked for, so they always show the routing in effect.

The routing settings (whether agents' commits wait for a person) are not a tool: only the person changes them.

Work in a changeset, simulate, and commit once at the end (topic `self-tuning`).
