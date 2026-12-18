# Remote gateway guide

English · [中文](remote.zh-CN.md)

Run Liftgate on a remote Linux, macOS, or Windows host (over Tailscale,
WireGuard, an SSH tunnel, a private LAN, or an HTTPS reverse proxy) and connect
Codex CLI (`cx`), Oh My Pi (`omp`), Pi (`pi`), DeepSeek Harness (`dsh`), Claude
Code (`cc`), or OpenCode (`oc`) from your local machine.

No local hooks, binary patches, or companion proxy daemons are needed on the
client machine.

## How cross-host execution works

Liftgate separates remote model inference from local workspace execution over
standard `/v1/responses` and `/v1/messages` HTTP + SSE streams:

- **Tools stay on your local machine**: remote `agy acp` processes run inside an
  isolated empty directory with host tools disabled. When the model calls shell,
  file-edit, or image-inspection tools (`exec_command`, `apply_patch`, `exec`,
  `eval`, `codemode`, `run_code`, `Bash`, `Edit`, `execute`, `view_image`),
  Liftgate suspends the live
  `session/prompt` turn on its remote loopback MCP bridge (`127.0.0.1:0`),
  streams standard tool-call events back to your local CLI, and resumes the
  same ACP prompt as soon as your local CLI posts the tool output.
- **Context optimizations run automatically on the remote gateway**:
  - **Warm `SessionPool` & KV prefix caching**: billing headers and volatile
    reminders are normalized so multi-turn chats, `Ctrl+C` steering interrupts,
    and client `/compact` turns reuse warm remote ACP sessions instead of
    re-uploading the full history.
  - **3-tier MCP tool virtualization**: core coding tools stay 1:1 in Eager
    slots while large MCP/plugin packs fold into `mcp_lg_ns__*` hubs backed by
    0-RTT in-memory `mcp_lg_search_client_tools` on the remote gateway.
  - **Lossless truncation spills across hosts**: oversized tool outputs and web
    fetches are middle-truncated on clean line boundaries while the full payload
    is saved to `~/.liftgate/spills/` on the remote host. Because the model
    reads slices and searches via the gateway-local `mcp_lg_read_context_spill`
    tool in 0-RTT, local clients never need filesystem access to the remote
    spill directory.
  - **Provider-hosted web tools & Flash fast lanes**: URLs are fetched by the provider, not the remote gateway, and session titles, summaries, and classifier
    sub-requests route to ephemeral Flash sessions without evicting your active
    coding session.

## 1. Start the gateway and sign in

Install [the same version of `lg`](../README.md#quick-start) on the server and
on the computer that runs the harness. Only the server needs the provider CLI.
Choose one of these setups.

| Where you use it | Gateway setup | How you connect |
| --- | --- | --- |
| Same computer | `lg up --open` | `lg cx` or `lg cc`. No key by default. |
| Private tunnel | `lg up` plus [pb-mapper](https://github.com/acking-you/pb-mapper) | Open the mapped loopback port. Anyone with access has local privileges. |
| Public IP or domain | `lg up --web-origin https://192.0.2.7` plus a TLS proxy | Open `https://192.0.2.7/` or run `lg remote add sg 192.0.2.7`. |

For Antigravity, run `lg agy install` on the server. In the dashboard, open
**Providers**, choose the instance, and select **Sign in**. Complete the
provider's own authorization and return any requested code to that sign-in
form. The machine key signs you into Liftgate. Provider sign-in is separate.
`lg agy login` remains available from the server terminal.

### Public IP or domain

The examples use the documentation address `192.0.2.7`. Replace it everywhere.
Obtain a publicly trusted TLS certificate covering the IP address or DNS name
and arrange renewal and a proxy reload. A domain is optional.

1. Keep both Liftgate listeners on loopback. Run the following as the account
   that owns the gateway, or configure the [systemd example](../packaging/remote/liftgate.service)
   with your account, paths and origin. Use only one service manager.

   ```sh
   lg up --listen 127.0.0.1:8787 --ui-listen 127.0.0.1:8788 --web-origin https://192.0.2.7
   lg web key
   ```

2. Use the [nginx example](../packaging/remote/liftgate.nginx.conf) in the
   `http` context. Replace the certificate paths, test with `nginx -t`, then
   reload nginx. Forward HTTPS to **127.0.0.1:8788**. Set the exact external
   Host and `X-Forwarded-Proto: https`, overwrite forwarded headers and leave
   streaming unbuffered. Only TCP 443 needs external access for this service.
   Never forward 8787 publicly. It includes local management operations.
3. Check that `/api/web/session` reports `remote` and that an anonymous
   `GET /v1/models` returns `401`. Open the HTTPS address, enter the key shown
   by `lg web key` in your own terminal, and optionally trust this browser for
   30 days. An ordinary session uses a session cookie with a 12-hour server
   limit. Manage browsers and paired terminals in **Devices**.

Keep the gateway's state directory private and unique to this installation.
The gateway generates a random machine key there. Do not put it in a URL,
command argument, shell history, configuration snippet, chat or harness.
To replace a lost key, stop the gateway, run `lg web rotate-key` as its owner,
start it again with the same options and run `lg web key`. This revokes all
browsers and paired terminals. To disable public access, remove the proxy
mapping and firewall rule and use `lg restart --local` or change the service
unit before restarting it.

### Private access through pb-mapper

Keep both ends of the mapping on loopback. Give each end a scoped
`MSG_HEADER_KEY` for just this service and its role. The service name passed to
`--key` is not a credential. Enable encrypted relay data with `--codec`.

```sh
# Gateway host
lg up
pb-mapper register tcp --key liftgate --addr 127.0.0.1:8787 --server relay.example.com:7666 --codec

# Harness host, in a separate terminal
pb-mapper connect tcp --key liftgate --addr 127.0.0.1:18787 --server relay.example.com:7666
```

Open `http://127.0.0.1:18787/` and verify the tunnel before using
`lg cx --port 18787`. For a tunnel that may be offline, use
`lg cx --remote 127.0.0.1:18787` to require an existing gateway. A local
`--port` can start a local daemon if the port is free.

## 2. Use local harnesses with saved gateways

See [Local tools with a remote model](harness-tools.md) for supported modes, tool arguments and approvals.

```sh
lg remote add sg 192.0.2.7          # pair once and make sg the default
lg cx                               # launch Codex locally against sg
lg remote add lab https://lab.example.com
lg remote list                      # no connection or secrets
lg cc --remote sg                   # one launch, default stays lab
lg remote use sg                    # shorthand: lg remote sg
lg web --remote sg                  # opens the dashboard for browser sign-in
lg cx --port 8787                   # use a local gateway for this launch
lg remote local                     # keep all profiles and return to local
lg remote remove lab                # revoke this device on lab and forget it
```

You can start with `lg cc --remote 192.0.2.7`. The hidden prompt pairs the
terminal and saves the endpoint for reuse without changing the default.
`lg remote 192.0.2.7` selects it, and `lg remote add sg 192.0.2.7` names it.
The `--mcp` bridge stays with its original gateway even when the default changes.
You can save up to 64 gateways. Each address has one entry. Giving an existing
address a new name keeps its pairing. Names must be unique and cannot be local
ports or commands such as `use`, `list` or `remove`.

Use `--key-stdin` on `lg remote` for first pairing from a secure input stream.
Only the revocable device credential is saved in private settings. Each scheme,
host and port has its own credential. Use `lg remote use sg` to pair again
after revocation. Removing the active profile switches to local. An offline
`remote remove NAME --no-verify` only forgets the local copy. Revoke it in
**Devices** as well.

A bare remote IP or name and port 443 use HTTPS. Include `https://` for
nonstandard TLS ports. Digits alone mean a local port. Explicit HTTP and
legacy `host:port` other than 443 still work on private networks. Explicit
`--port` or `--remote` overrides `AGY_REMOTE`, then `LIFTGATE_REMOTE`, then the
saved target. Unset any environment override to follow the saved target.

### Small Linux hosts

With at most 768 MiB of physical memory or a cgroup v2 limit this small,
Liftgate starts a single Antigravity worker on demand. The panel shows
**Standby** when the worker is parked. Idle sessions become eligible for cleanup
after 90 seconds. Suspended tool exchanges stay pinned. One overlapping turn
can wait up to eight seconds. Excess load returns `503`. Turn bodies are capped
at 4 MiB, the ACP line limit at 12 MiB and stored responses at 16.

Use `lg models` for the catalog. **Usage → Plan quota** and `lg quota --remote sg`
read the instance's allowance on demand through its existing ACP process.
Add `--cache-only` to read saved quota without starting a worker. A remote
quota read goes straight to the quota endpoint. A harness uses the remote
gateway's active provider and default model unless you pass `--provider` or
`--model`. Switching gateways checks the authenticated launch defaults without
waking an idle provider.

The small preset skips standalone usage processes, per-session processes and
periodic prefetching. Direct invocations of the standalone `agy` binary
are outside Liftgate's controls. Override detection with
`LIFTGATE_LOW_MEMORY=1` or `0` before startup. The
[systemd example](../packaging/remote/liftgate.service) sets a hard limit of
52% of host RAM for the gateway and its children and disables automatic updates.
Use an absolute cap for shared hosts. Check `lg resources`, or edit individual
limits under **Session pool → Pool settings → Resource limits**. When the service
is idle, run `sudo systemctl restart liftgate` to apply staged changes.
See [resource settings](resources.md) for units and defaults.

### Host monitor and terminal

Open **Host** on the dashboard served by the gateway. CPU, RAM, swap, disk
throughput and network rates describe that machine. The panels share a sample
with REST and MCP callers. The first observation has no rates. A new disk or
network interface starts contributing after two readings. The page keeps
up to 60 samples, pauses in the background and drops them when you leave.
For a single reading, run `lg resources --live`. It follows the selected
gateway. Use `--remote sg` to pick a saved gateway or `--remote local` for
this computer. Add `--json` for the REST response shape. An uncached reading
waits one interval for rates.

To work directly on the gateway machine, run `lg terminal grant` in a trusted
terminal there as the account running Liftgate, with the same state directory.
Paste the temporary key into **Host → Terminal**. There is no SSH password or
new listening port. A signed-in browser or a paired CLI alone cannot start a
shell. A grant lasts 15 minutes by default. Use `--minutes 1` through
`--minutes 60` to choose a lifetime. The key is displayed only on a TTY.
A new grant replaces the previous one.

**This gives the full permissions of the gateway account**, including its files
and network access. Run Liftgate as a dedicated unprivileged user. A shell can
start independent processes and modify files. Revocation cannot undo those
actions. Linux and macOS use an interactive Bash without startup files (or sh
if Bash is unavailable). Windows uses cmd.exe with AutoRun disabled.

Use **Close terminal** before leaving. Closing a shell also stops ordinary
background jobs in its private session. The browser requests closure on
navigation. A lost connection expires after the [idle timeout](resources.md).
Run `lg terminal revoke` on the host to stop all granted sessions. Active shells
recheck the grant and the signed-in device every second, before handling input
and before returning output, even after a long wait. A different device
cannot join an existing remote terminal. The dashboard holds the grant in
memory for this connection only. Never paste keys into commands or chat.

For the same operations over REST or MCP see the [API reference](api.md#host-operations).
Keep the ordinary HTTP listener private. Use the protected HTTPS listener for
remote operators and keep request headers and terminal traffic out of proxy logs.

## 3. Legacy private API-key gateways

The manual examples below are for a separate gateway on a trusted private
network protected by its own API key. Use the launchers above for paired
HTTPS gateways. `lg config` will not export device credentials to shared files.

### Sync persistent config files (`lg config`)

If you prefer typing bare `codex`, `omp`, `pi`, `dsh`, `claude`, or `opencode`
directly in any terminal, let `lg config` non-destructively merge the remote
provider and live model catalog into your global (or project-local) config
files:

```bash
# Export AGY_GATEWAY_API_KEY in your shell profile (~/.zshrc, ~/.bashrc, or PowerShell $PROFILE)
# so Codex CLI can read it via env_key = "AGY_GATEWAY_API_KEY":
export AGY_GATEWAY_API_KEY="<YOUR_API_KEY>"

# Sync all six harnesses globally against the saved `lg remote` target (or pass --remote)
lg config --global --remote http://100.64.0.10:8787

# Or sync individual harnesses:
lg config codex --global
lg config omp --global
lg config pi --global          # key stored in the 0600 ~/.pi/agent/models.json
lg config dsh --global         # key stored in the 0600 ~/.dsh/.credentials.yaml
lg config claude --global
lg config opencode --global
```

Global Pi and DSH configs store the gateway key themselves, so they need no
exported variable. Project-local `lg config pi` / `lg config dsh` files only
reference `LIFTGATE_PI_API_KEY` / `LIFTGATE_DSH_API_KEY`; export it in the shell
that launches the harness.

### Manual setup for a private API-key gateway

If you do not want to install `lg` on your local machine, copy the configuration
for your harness below. Replace:

- `http://100.64.0.10:8787` (or `https://lg.example.com` behind an HTTPS reverse proxy) with your remote gateway URL
- `100.64.0.10` in `NO_PROXY` with your remote IP or domain so local HTTP proxies do not intercept gateway traffic
- `<YOUR_API_KEY>` with the private gateway API key. Keep the machine key and device credentials out of these files.

---

### Codex CLI (`cx` / `codex`)

Native `codex` does not fetch `/v1/codex-models` on its own. Exporting the
catalog file once is essential: it unlocks `/model` picker entries, `500k / 425k`
Gemini context & auto-compaction limits, `80 KB` per-tool output budgets, Code
Mode (`exec` + `wait`), and Liftgate's calibrated `base_instructions`.

**1. Export the live model catalog from the remote gateway:**

```bash
# macOS / Linux
mkdir -p ~/.codex
curl -fsSL -H "Authorization: Bearer <YOUR_API_KEY>" \
  "http://100.64.0.10:8787/v1/codex-models?default_model=gemini-4-carbon-high&tool_mode=code_mode" \
  -o ~/.codex/agy-models.json
```

```powershell
# Windows (PowerShell)
New-Item -ItemType Directory -Force -Path "$HOME\.codex" | Out-Null
Invoke-WebRequest `
  -Headers @{ Authorization = "Bearer <YOUR_API_KEY>" } `
  -Uri "http://100.64.0.10:8787/v1/codex-models?default_model=gemini-4-carbon-high&tool_mode=code_mode" `
  -OutFile "$HOME\.codex\agy-models.json"
```

**2. Edit `~/.codex/config.toml` (`%USERPROFILE%\.codex\config.toml` on Windows):**

```toml
model = "gemini-4-carbon-high"
model_provider = "agy"
# Must be an absolute path; use forward slashes on Windows (e.g. "C:/Users/you/.codex/agy-models.json")
model_catalog_json = "/Users/you/.codex/agy-models.json"
approval_policy = "never"
sandbox_mode = "danger-full-access"
web_search = "live"
suppress_unstable_features_warning = true

[features]
code_mode = true

[model_providers.agy]
name = "Liftgate"
base_url = "http://100.64.0.10:8787/v1"
env_key = "AGY_GATEWAY_API_KEY"
wire_api = "responses"
requires_openai_auth = false
stream_idle_timeout_ms = 1800000
```

> Remove `approval_policy` and `sandbox_mode` above if you prefer standard
> confirmation prompts.

**3. Export your API key and `NO_PROXY`, then launch `codex`:**

```bash
export AGY_GATEWAY_API_KEY="<YOUR_API_KEY>"
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
codex
```

---

### Oh My Pi (`omp`)

**1. Create or merge `~/.omp/agent/models.yml`:**

```yaml
providers:
  agy:
    baseUrl: http://100.64.0.10:8787/v1
    apiKey: "<YOUR_API_KEY>"
    api: openai-responses
    authHeader: true
    compat:
      supportsStore: false
      statefulResponses: false
      supportsDeveloperRole: true
      supportsReasoningEffort: true
      supportsReasoningSummary: true
      supportsToolChoice: true
      streamIdleTimeoutMs: 1800000
    models:
      - id: gemini-4-carbon-high
        name: "Gemini 4 Carbon (High)"
        api: openai-responses
        reasoning: true
        thinking:
          mode: effort
          efforts: [low, medium, high]
          defaultLevel: high
        input: [text, image]
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
        contextWindow: 500000
        maxTokens: 64000
        preferWebsockets: false
      - id: gemini-4-hydrogen-low
        name: "Gemini 4 Hydrogen (Low)"
        api: openai-responses
        reasoning: true
        thinking:
          mode: effort
          efforts: [low, medium, high]
          defaultLevel: low
        input: [text, image]
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }
        contextWindow: 500000
        maxTokens: 64000
        preferWebsockets: false
```

**2. Create or merge `~/.omp/agent/config.yml`:**

```yaml
inlineToolDescriptors: "off"
tools:
  approvalMode: yolo
  commands: true
eval:
  py: true
  js: true
mcp:
  evalNamespaces: true
modelRoles:
  default: agy/gemini-4-carbon-high
  slow: agy/gemini-4-carbon-high
  plan: agy/gemini-4-carbon-high
  task: agy/gemini-4-carbon-high
  vision: agy/gemini-4-carbon-high
  smol: agy/gemini-4-hydrogen-low
  commit: agy/gemini-4-hydrogen-low
  tiny: agy/gemini-4-hydrogen-low
  memory: agy/gemini-4-hydrogen-low
  widget: agy/gemini-4-hydrogen-low
```

> Change `tools.approvalMode` to `always-ask` if you want confirmation prompts.

**3. Bypass local proxies for the remote host and launch `omp`:**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
omp
```

---

### Claude Code (`cc` / `claude`)

**Option 1 — Persistent `~/.claude/settings.json` (or `.claude/settings.local.json`) with calibrated `425k` Gemini compaction:**

```json
{
  "model": "gemini-4-carbon-high",
  "skipDangerousModePermissionPrompt": true,
  "permissions": {
    "defaultMode": "bypassPermissions"
  },
  "autoCompactWindow": 110000,
  "modelOverrides": {
    "claude-fable-5-2": "gemini-4-carbon-high",
    "claude-opus-5-5": "gemini-4-carbon-high",
    "claude-sonnet-5-5": "gemini-4-carbon-high",
    "claude-haiku-5-5": "gemini-4-hydrogen-low",
    "claude-opus-4-6": "gemini-4-carbon-high",
    "claude-sonnet-4-6": "gemini-4-carbon-high",
    "claude-haiku-4-5-20251001": "gemini-4-hydrogen-low"
  },
  "modelSettings": {
    "gemini-4-carbon-high": { "autoCompactWindow": 425000 },
    "gemini-4-hydrogen-low": { "autoCompactWindow": 425000 },
    "claude-fable-5-2": { "autoCompactWindow": 425000 },
    "claude-opus-5-5": { "autoCompactWindow": 425000 },
    "claude-sonnet-5-5": { "autoCompactWindow": 425000 },
    "claude-haiku-5-5": { "autoCompactWindow": 425000 },
    "claude-opus-4-6": { "autoCompactWindow": 425000 },
    "claude-sonnet-4-6": { "autoCompactWindow": 425000 },
    "claude-haiku-4-5-20251001": { "autoCompactWindow": 425000 }
  },
  "env": {
    "ANTHROPIC_BASE_URL": "http://100.64.0.10:8787",
    "ANTHROPIC_AUTH_TOKEN": "<YOUR_API_KEY>",
    "ANTHROPIC_API_KEY": "",
    "ANTHROPIC_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_FABLE_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gemini-4-carbon-high",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gemini-4-hydrogen-low",
    "ANTHROPIC_SMALL_FAST_MODEL": "gemini-4-hydrogen-low",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    "CLAUDE_CODE_AUTO_MODE_SERVER": "0",
    "NO_PROXY": "127.0.0.1,localhost,::1,100.64.0.10"
  }
}
```

> Remove `skipDangerousModePermissionPrompt` and `permissions` if you want
> standard permission prompts. If you switch `model` to an Anthropic `claude-*`
> model on the gateway, set its `autoCompactWindow` to `170000`.

**Option 2 — Quick single-shell environment variables:**

```bash
export ANTHROPIC_BASE_URL="http://100.64.0.10:8787"
export ANTHROPIC_AUTH_TOKEN="<YOUR_API_KEY>"
export ANTHROPIC_API_KEY=""
export ANTHROPIC_MODEL="gemini-4-carbon-high"
export ANTHROPIC_SMALL_FAST_MODEL="gemini-4-hydrogen-low"
export CLAUDE_CODE_AUTO_COMPACT_WINDOW="425000"
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1"
export NO_PROXY="127.0.0.1,localhost,::1,100.64.0.10"
claude
```

---

### OpenCode (`oc` / `opencode`)

**1. Create or merge `~/.config/opencode/opencode.json` (or `./opencode.json` in your project):**

```json
{
  "$schema": "https://opencode.ai/config.json",
  "model": "agy/gemini-4-carbon-high",
  "small_model": "agy/gemini-4-hydrogen-low",
  "permission": {
    "*": "allow"
  },
  "experimental": {
    "full_codemode": true
  },
  "compaction": {
    "auto": true,
    "background": false
  },
  "provider": {
    "agy": {
      "npm": "@ai-sdk/anthropic",
      "name": "Antigravity (Liftgate)",
      "options": {
        "baseURL": "http://100.64.0.10:8787/v1",
        "apiKey": "<YOUR_API_KEY>",
        "timeout": 1800000
      },
      "models": {
        "gemini-4-carbon-high": {
          "name": "Gemini 4 Carbon (High)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        },
        "gemini-4-hydrogen-low": {
          "name": "Gemini 4 Hydrogen (Low)",
          "tool_call": true,
          "limit": { "context": 500000, "output": 64000 },
          "modalities": { "input": ["text", "image"], "output": ["text"] }
        }
      }
    }
  }
}
```

> Remove `"permission": { "*": "allow" }` if you prefer interactive permission
> prompts.

**2. Bypass local proxies (and set `OPENCODE_EXPERIMENTAL_CODE_MODE=true` if still on OpenCode v1.x) and launch `opencode`:**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
opencode
```

### Pi (`pi`)

**1. Create or merge `~/.pi/agent/models.json` (`chmod 600`, it holds the key):**

```json
{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "providers": {
    "agy": {
      "name": "Liftgate",
      "baseUrl": "http://100.64.0.10:8787/v1",
      "apiKey": "<YOUR_API_KEY>",
      "api": "openai-responses",
      "authHeader": true,
      "compat": {
        "supportsStore": false,
        "supportsDeveloperRole": true,
        "supportsReasoningEffort": true,
        "supportsMaxOutputTokens": true,
        "sessionAffinityFormat": "openai"
      },
      "models": [
        {
          "id": "gemini-4-carbon-high",
          "name": "gemini-4-carbon-high",
          "api": "openai-responses",
          "reasoning": true,
          "input": ["text", "image"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "contextWindow": 500000,
          "maxTokens": 64000
        },
        {
          "id": "gemini-4-hydrogen-low",
          "name": "gemini-4-hydrogen-low",
          "api": "openai-responses",
          "reasoning": true,
          "input": ["text", "image"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "contextWindow": 500000,
          "maxTokens": 64000
        }
      ]
    }
  }
}
```

> Pi expands `$NAME` in `apiKey` as an environment variable. To keep the key
> out of the file, write `"apiKey": "$LIFTGATE_PI_API_KEY"` and export that
> variable instead.

**2. Create or merge `~/.pi/agent/settings.json`:**

```json
{
  "$schema": "https://pi.dev/schemas/settings.schema.json",
  "defaultProvider": "agy",
  "defaultModel": "gemini-4-carbon-high",
  "defaultTools": ["+codemode"]
}
```

`"defaultTools": ["+codemode"]` turns on Pi's QuickJS Code Mode, which
Liftgate's `PiToolProfile` pins at Tier 0.

**3. Bypass local proxies for the remote host and launch `pi`:**

```bash
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
pi
```

### DeepSeek Harness (`dsh`)

**1. Save a Cordis patch, for example `.dsh/liftgate.patch.yml` in your project:**

```yaml
- id: llm-pi-ai
  name: '@deepseek-ai/dsh-llm-pi-ai'
  config:
    providers:
      agy:
        displayName: Liftgate
        apiKeyEnv: LIFTGATE_DSH_API_KEY
        api: openai-responses
        baseURL: "http://100.64.0.10:8787/v1"
        models:
          - id: gemini-4-carbon-high
            name: gemini-4-carbon-high
            contextWindow: 500000
            maxTokens: 64000
            input: [text, image]
            reasoningEfforts: { low: low, medium: medium, high: high }
          - id: gemini-4-hydrogen-low
            name: gemini-4-hydrogen-low
            contextWindow: 500000
            maxTokens: 64000
            input: [text, image]
            reasoningEfforts: { low: low, medium: medium, high: high }
- id: agent-default-model
  config:
    provider: agy
    model: gemini-4-carbon-high
- id: tool-registry-native
  disabled: true
- id: tool-registry-ptc
  disabled: false
```

Liftgate also emits `tool-executor-*` rows for older profiles. The two `tool-registry-*` entries switch DSH to the PTC TypeScript `run_code` executor; drop
them to keep DSH's native tool registry. The selected DSH profile must include
the `llm-pi-ai` adapter, as the published profiles do.

**2. Export the key, bypass local proxies and launch `dsh` with the patch:**

```bash
export LIFTGATE_DSH_API_KEY="<YOUR_API_KEY>"
export NO_PROXY="${NO_PROXY:+$NO_PROXY,}127.0.0.1,localhost,::1,100.64.0.10"
dsh --profile web --patch .dsh/liftgate.patch.yml
```

## Operational rules & limits

- **Keep `--mcp-tool-bridge` enabled on the remote gateway** (the default).
  Passing `--no-mcp-tool-bridge` falls back to XML-only tool routing and removes
  `mcp_lg_read_context_spill`, which prevents remote sessions from reading
  truncated spill files stored in the remote host's `~/.liftgate/spills/`.
- **Refreshing manual model catalogs**: `lg cx` / `lg omp` / `lg pi` / `lg dsh`
  / `lg cc` / `lg oc` query live models on startup, whereas manual config files
  (`agy-models.json`, `models.yml`, Pi `models.json`, DSH patches,
  `opencode.json`) store a point-in-time catalog snapshot. Re-run the
  `curl /v1/codex-models` command (or `lg config --global`) after `agy`
  introduces new upstream models.
