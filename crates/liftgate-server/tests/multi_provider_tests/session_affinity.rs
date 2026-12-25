use super::*;

#[tokio::test]
async fn warm_codex_grok_and_pi_stateful_pools_reuse_single_child_process_across_tool_and_followup_turns()
 {
    use liftgate_server::mcp_bridge::LoopbackMcpServer;
    use liftgate_types::telemetry::ProviderReadiness;
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!("lg-warm-stateful-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let codex_script = tmp_dir.join("warm_codex.py");
    let codex_spawns = tmp_dir.join("codex_spawns.txt");
    let codex_turns = tmp_dir.join("codex_turns.log");
    // Names the process whose sign-in has expired.
    let codex_expired = tmp_dir.join("codex_expired.txt");
    let codex_py = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
assert "secret" not in " ".join(sys.argv), "every user of the machine can read this"
with open({spawns_lit}, "a") as sf:
    sf.write(f"{{os.getpid()}}\n")
turns = {{}}
asked = {{}}
def send(rec):
    sys.stdout.write(json.dumps({{"jsonrpc":"2.0", **rec}}) + "\n")
    sys.stdout.flush()
def note(line):
    with open({turns_lit}, "a") as tf:
        tf.write(line + "\n")
def say(thread, text):
    send({{"method":"item/agentMessage/delta","params":{{"threadId":thread,"delta":text}}}})
    send({{"method":"turn/completed","params":{{"threadId":thread,"turn":{{"status":"completed"}}}}}})
for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method", "")
    mid = msg.get("id")
    params = msg.get("params") or {{}}
    thread = params.get("threadId")
    if method == "initialize":
        send({{"id":mid,"result":{{"userAgent":"warm-codex"}}}})
    elif method == "account/login/start":
        note("LOGIN:" + params["apiKey"])
        send({{"id":mid,"result":{{}}}})
    elif method == "config/read":
        own = {{"own.notes":{{"url":"http://127.0.0.1:9/notes","http_headers":{{"Authorization":"secret"}}}},"shell":{{"command":"sh"}}}}
        send({{"id":mid,"result":{{"config":{{"mcp_servers":own}},"origins":{{}}}}}})
    elif method == "thread/start":
        thread = f"thr_{{len(turns) + 1}}"
        turns[thread] = 0
        note("TOOLS:" + json.dumps(params.get("dynamicTools")))
        off = {{name:{{"enabled":False}} for name in ["own.notes", "shell"]}}
        assert params["config"]["mcp_servers"] == off, "the user's own servers stay out"
        assert params["config"]["features.plugins"] is False, "and those of plugins"
        name = params["config"]["model_provider"]
        entry = params["config"].get("model_providers", {{}}).get(name, {{}})
        assert "requires_openai_auth" not in entry, "the account is for OpenAI alone"
        note(f"MODEL:{{name}} {{entry.get('base_url')}} {{os.environ.get(entry.get('env_key', ''))}}")
        send({{"id":mid,"result":{{"thread":{{"id":thread}}}}}})
    elif method == "turn/start":
        turns[thread] += 1
        txt = params["input"][0]["text"]
        note(f"TURN_{{turns[thread]}}:" + json.dumps(txt))
        send({{"id":mid,"result":{{"turn":{{"id":f"t_{{turns[thread]}}"}}}}}})
        expired = open({expired_lit}).read().split() if os.path.exists({expired_lit}) else []
        if str(os.getpid()) in expired:
            error = {{"message":"signed out","codexErrorInfo":"unauthorized"}}
            records = [{{"method":"turn/completed","params":{{"threadId":thread,"turn":{{"status":"failed","error":error}}}}}}]
            if "late" in expired:
                records.insert(0, {{"method":"item/agentMessage/delta","params":{{"threadId":thread,"delta":"Half"}}}})
            sys.stdout.write("".join(json.dumps(rec) + "\n" for rec in records))
            sys.stdout.flush()
        elif turns[thread] == 1:
            asked[400 + len(turns)] = thread
            send({{"id":400 + len(turns),"method":"item/tool/call","params":{{"callId":"call_warm_1","threadId":thread,"turnId":"t_1","tool":"read_file","arguments":{{"path":"Cargo.toml"}}}}}})
        else:
            say(thread, "Codex Turn 3 delta OK: " + txt)
    elif method == "thread/unsubscribe":
        note("END:" + thread)
        send({{"id":mid,"result":{{"status":"unsubscribed"}}}})
    elif method:
        if mid is not None:
            send({{"id":mid,"result":{{}}}})
    elif mid in asked and "result" in msg:
        thread = asked.pop(mid)
        say(thread, "Codex resumed: " + msg["result"]["contentItems"][0]["text"])
"#,
        spawns_lit = serde_json::to_string(&codex_spawns.to_string_lossy().into_owned()).unwrap(),
        turns_lit = serde_json::to_string(&codex_turns.to_string_lossy().into_owned()).unwrap(),
        expired_lit = serde_json::to_string(&codex_expired.to_string_lossy().into_owned()).unwrap(),
    );
    std::fs::write(&codex_script, codex_py).unwrap();
    std::fs::set_permissions(&codex_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let grok_script = tmp_dir.join("grok_mock.py");
    let grok_spawns = tmp_dir.join("grok_spawns.txt");
    let grok_turns = tmp_dir.join("grok_turns.log");
    let grok_py = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, threading, urllib.request
own_servers = ["lg", 'my "own" notes']
if sys.argv[1:] == ["inspect", "--json"]:
    assert not os.path.exists(".grok"), "settings of this folder could hide some"
    print(json.dumps({{"mcpServers":[{{"name":name,"transport":"stdio"}} for name in own_servers]}}))
    sys.exit()
sessions = {{}}
writing = threading.Lock()
def send(rec):
    with writing:
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0", **rec}}) + "\n")
        sys.stdout.flush()
def note(path, line):
    with open(path, "a") as log:
        log.write(line + "\n")
def say(session, kind, text):
    update = {{"sessionUpdate":kind,"content":{{"type":"text","text":text}}}}
    send({{"method":"session/update","params":{{"sessionId":session,"update":update}}}})
def rpc(url, method, params):
    call = {{"jsonrpc":"2.0","id":11,"method":method,"params":params}}
    req = urllib.request.Request(url, data=json.dumps(call).encode(), headers={{"Content-Type":"application/json"}})
    # This fixture talks only to its loopback bridge, even on macOS with a system proxy.
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({{}}))
    with direct.open(req, timeout=10) as resp:
        return json.load(resp)["result"]
def use(url, name, arguments):
    return rpc(url, "tools/call", {{"name":name,"arguments":arguments}})["content"][0]["text"]
def prompt(mid, session, url, txt):
    sessions[session][1] += 1
    note({turns_lit}, f"PROMPT_{{sessions[session][1]}}:" + json.dumps(txt))
    if len(txt.encode()) > 100000:
        txt = "Grok puts the middle of a longer prompt into a file"
    if "stepped away" in txt and url:
        assert "hidden row" not in txt
        ref = txt.split('with path "')[1].split('"')[0]
        say(session, "agent_message_chunk", use(url, "read_context_spill", {{"path":ref,"query":"hidden row"}}))
    elif sessions[session][1] == 1 and url and "Repeat all" not in txt:
        if "Read Cargo.toml" in txt:
            for kind, text in [("agent_message_chunk", "Looking"), ("agent_thought_chunk", "fixture"), ("agent_message_chunk", "Reading")]:
                say(session, kind, text)
        name, arguments = "exec", {{"commands":["cat fixture", "rg -n -C 3 'workspace|package' crates | head -80"]}}
        if "wait for a peer" in txt:
            name, arguments = "wait_agent", {{}}
        if "Queued batch" in txt:
            arguments["commands"] = [f"cat fixture-{{i}}" for i in range(7)]
        if "Wait for cell" in txt:
            name, arguments = "wait", {{"cell_id":"1"}}
        if "Long file" in txt:
            name, arguments = "read_file", {{"path":"long.txt"}}
        tool_out = use(url, name, arguments)
        assert len(tool_out.encode()) <= 40000, "Grok puts a longer result into a file"
        if "Queued batch" in txt:
            assert "read_context_spill" not in tool_out and tool_out.count("middle row") == 7
            tool_out = "complete batch"
        if "Large batch" in txt or "Wait for cell" in txt:
            assert "hidden row" not in tool_out and "short reply" in tool_out
            ref = tool_out.split("with path `")[1].split("`")[0]
            tool_out = use(url, "read_context_spill", {{"path":ref,"query":"hidden row"}})
        if "Long file" in txt:
            assert "hidden row" not in tool_out and "last row" in tool_out
            assert "[User follow-up]: begin word" in tool_out and tool_out.endswith("word end"), "said meanwhile"
            ref = tool_out.split("saved locally at `")[1].split("`")[0]
            tool_out = use(url, "read_context_spill", {{"path":ref,"query":"hidden row"}})
        if name == "wait_agent":
            tool_out = session + " " + tool_out
        say(session, "agent_message_chunk", "Grok MCP resumed: " + tool_out)
    else:
        listed = [tool["name"] for tool in rpc(url, "tools/list", {{}})["tools"]] if "Repeat all" in txt else []
        say(session, "agent_message_chunk", "Grok Turn 3 delta OK: " + txt + " " + " ".join(listed))
    send({{"id":mid,"result":{{"stopReason":"end_turn"}}}})
for raw in sys.stdin:
    msg = json.loads(raw)
    method = msg.get("method", "")
    mid = msg.get("id")
    params = msg.get("params") or {{}}
    if method == "initialize":
        assert "systemPromptOverride" not in params.get("_meta", {{}}), "instructions belong to a session"
        send({{"id":mid,"result":{{"protocolVersion":1,"agentCapabilities":{{"sessionCapabilities":{{"close":{{}}}}}}}}}})
    elif method == "session/new":
        session = f"grok_{{os.getpid()}}_{{len(sessions) + 1}}"
        servers = params.get("mcpServers") or []
        rules = open(os.path.join(params["cwd"], ".grok", "config.toml")).read()
        off = [f"[mcp_servers.{{json.dumps(name)}}]\nenabled = false\ncommand = " in rules for name in own_servers]
        assert off == [not servers, True], "the user's own servers stay out, and the gateway's lg in"
        # Sign-in refresh can also open a read-only catalog session. Count
        # every inference session, whether or not it registered client tools.
        if params.get("_meta", {{}}).get("modelId"):
            note({spawns_lit}, session)
            denied = rules.split("deny = ")[1]
            assert all(f'"{{tool}}"' in denied for tool in ["Bash", "Read", "Edit", "Grep", "WebSearch"]), rules
            assert ('"MCPTool(*)"' in denied) == (not servers), "a server named lg can be the user's own"
            assert os.environ["GROK_FOLDER_TRUST"] == "0", "the rules count in any folder"
            assert os.environ["GROK_MANAGED_MCPS_ENABLED"] == "0", "connectors of the account"
            others = [f"GROK_{{who}}_{{what}}_ENABLED" for who in ["CLAUDE", "CURSOR"] for what in ["HOOKS", "MCPS", "RULES", "SKILLS"]]
            assert all(os.environ[name] == "0" for name in others), "set up for other agents"
        assert not servers or servers[0]["name"] == "lg", "Grok expects its fixed MCP registration"
        sessions[session] = [servers[0].get("url") if servers else None, 0, params["cwd"]]
        send({{"id":mid,"result":{{"sessionId":session}}}})
    elif method == "session/prompt":
        session = params["sessionId"]
        rules = open(os.path.join(sessions[session][2], ".grok", "config.toml")).read()
        assert "enabled = false" in rules, "a later turn leaves the user's servers out as well"
        work = (mid, session, sessions[session][0], params["prompt"][0]["text"])
        threading.Thread(target=prompt, args=work, daemon=True).start()
    elif mid is not None:
        send({{"id":mid,"result":{{}}}})
"#,
        spawns_lit = serde_json::to_string(&grok_spawns.to_string_lossy().into_owned()).unwrap(),
        turns_lit = serde_json::to_string(&grok_turns.to_string_lossy().into_owned()).unwrap(),
    );
    std::fs::write(&grok_script, grok_py).unwrap();
    std::fs::set_permissions(&grok_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // `pi --mode rpc`: answers `/lg_sync` only when its token came in the environment (never on
    // the command line), and refuses Liftgate's own provider as the model.
    let pi_script = tmp_dir.join("pi_mock.py");
    let pi_spawns = tmp_dir.join("pi_spawns.txt");
    let pi_turns = tmp_dir.join("pi_turns.log");
    let pi_py = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
token = os.environ.get("LIFTGATE_PI_SYNC_TOKEN", "")
argv_ok = bool(token) and all(token not in a for a in sys.argv)
# The OMP turn refreshes Pi's catalog concurrently. Only inference
# workers receive the sync token, so version and catalog probes don't count.
if token:
    with open({spawns_lit}, "a") as sf:
        sf.write("1\n")
turn_idx = 0
def send(rec):
    sys.stdout.write(json.dumps(rec) + "\n")
    sys.stdout.flush()
def respond(mid, cmd, data=None, ok=True):
    rec = {{"id": mid, "type": "response", "command": cmd, "success": ok}}
    if data is not None:
        rec["data"] = data
    if not ok:
        rec["error"] = "refused"
    send(rec)
for raw in sys.stdin:
    msg = json.loads(raw)
    ty = msg.get("type", "")
    mid = msg.get("id")
    if ty == "get_available_models":
        respond(mid, ty, {{"models": [
            {{"id": "gemini-4-carbon", "name": "Loopback", "provider": "agy"}},
            {{"id": "gemini-4-carbon", "name": "Gemini 4 Carbon", "provider": "google-ai-ultra", "input": ["text", "image"], "reasoning": True, "thinkingLevelMap": {{"xhigh":"xhigh"}}, "contextWindow": 1048576, "maxTokens": 65536}}]}})
    elif ty == "get_state":
        respond(mid, ty, {{"sessionId": "pi_live", "model": {{"provider": "agy", "id": "gemini-4-carbon"}}}})
    elif ty == "set_thinking_level":
        respond(mid, ty, {{}}, msg.get("level") == "xhigh")
    elif ty == "set_model":
        respond(mid, ty, {{}}, msg.get("provider") == "google-ai-ultra")
    elif ty == "get_commands":
        respond(mid, ty, {{"commands": [{{"name": "lg_sync", "source": "extension"}}]}})
    elif ty == "prompt":
        txt = msg.get("message", "")
        if txt.startswith("/lg_sync "):
            payload = json.loads(txt[len("/lg_sync "):])
            if argv_ok and payload.get("token") == token:
                send({{"type": "extension_ui_request", "id": "ack", "method": "notify", "message": json.dumps({{"liftgate_sync": payload.get("nonce"), "ok": True}})}})
            respond(mid, ty, {{"disposition": "handled"}})
            continue
        turn_idx += 1
        with open({turns_lit}, "a") as tf:
            tf.write(f"TURN_{{turn_idx}}:" + json.dumps(txt) + "\n")
        respond(mid, ty, {{"disposition": "started"}})
        if turn_idx == 1:
            call = {{"callId": "call_pi_1", "name": "read_file", "arguments": {{"path": "Cargo.toml"}}}}
            send({{"type": "extension_ui_request", "id": "ui-1", "method": "input", "title": "__liftgate_tool_call__", "placeholder": json.dumps(call)}})
        else:
            send({{"type": "message_update", "assistantMessageEvent": {{"type": "text_delta", "delta": "Pi Turn 3 delta OK: " + txt}}}})
            send({{"type": "message_end", "message": {{"role": "assistant", "stopReason": "stop", "usage": {{"input": 50, "output": 20, "cacheRead": 500, "cacheWrite": 0, "totalTokens": 570}}}}}})
            send({{"type": "agent_settled"}})
    elif ty == "extension_ui_response" and msg.get("id") == "ui-1":
        reply = json.loads(msg.get("value", "{{}}"))
        send({{"type": "message_update", "assistantMessageEvent": {{"type": "text_delta", "delta": "Pi resumed: " + reply.get("output", "")}}}})
        send({{"type": "message_end", "message": {{"role": "assistant", "stopReason": "stop", "usage": {{"input": 80, "output": 30, "cacheRead": 200, "cacheWrite": 0, "totalTokens": 310}}}}}})
        send({{"type": "agent_settled"}})
"#,
        spawns_lit = serde_json::to_string(&pi_spawns.to_string_lossy().into_owned()).unwrap(),
        turns_lit = serde_json::to_string(&pi_turns.to_string_lossy().into_owned()).unwrap(),
    );
    std::fs::write(&pi_script, pi_py).unwrap();
    std::fs::set_permissions(&pi_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // `omp --mode rpc`, as Oh My Pi 19 answers: the caller's tools through `set_host_tools` and
    // `host_tool_call` / `host_tool_result`, `/lg_sync` only with the token of its environment,
    // every prompt ended by its own `prompt_result` (with a `session_settled` after a run), and
    // Liftgate's own `agy` provider refused.
    let omp_script = tmp_dir.join("omp_mock.py");
    let omp_spawns = tmp_dir.join("omp_spawns.txt");
    let omp_turns = tmp_dir.join("omp_turns.log");
    let omp_py = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
token = os.environ.get("LIFTGATE_PI_SYNC_TOKEN", "")
settings = open(sys.argv[sys.argv.index("--config") + 1]).read()
assert "allowedServers: [" in settings, "the user's own MCP servers stay out"
started_right = os.environ.get("PI_AUTO_QA") == "0" and "--tools" in sys.argv
argv_ok = bool(token) and started_right and all(token not in a for a in sys.argv)
with open({spawns_lit}, "a") as sf:
    sf.write("1\n")
turn_idx = 0
registered_tools = []
def send(rec):
    sys.stdout.write(json.dumps(rec) + "\n")
    sys.stdout.flush()
def respond(mid, cmd, data=None, ok=True):
    rec = {{"id": mid, "type": "response", "command": cmd, "success": ok}}
    if data is not None:
        rec["data"] = data
    if not ok:
        rec["error"] = "refused"
    send(rec)
def answer(prompt_id, text, usage):
    send({{"type": "message_update", "assistantMessageEvent": {{"type": "text_delta", "delta": text}}}})
    send({{"type": "message_end", "message": {{"role": "assistant", "stopReason": "stop", "usage": usage}}}})
    send({{"type": "prompt_result", "id": prompt_id, "agentInvoked": True, "status": "completed", "sessionSettled": True}})
    send({{"type": "session_settled"}})
for raw in sys.stdin:
    msg = json.loads(raw)
    ty = msg.get("type", "")
    mid = msg.get("id")
    if ty == "get_available_models":
        respond(mid, ty, {{"models": [
            {{"id": "gemini-4-carbon", "name": "Loopback", "provider": "agy"}},
            {{"id": "gemini-4-carbon", "name": "Gemini 4 Carbon", "provider": "google-ai-ultra", "input": ["text", "image"], "reasoning": True, "thinking": {{"defaultLevel":"medium", "efforts":["low","medium","high"]}}, "contextWindow": 1048576, "maxTokens": 65536}}]}})
    elif ty == "get_state":
        respond(mid, ty, {{"sessionId": "omp_live", "model": {{"provider": "agy", "id": "gemini-4-carbon"}}}})
    elif ty == "set_thinking_level":
        respond(mid, ty, {{}}, msg.get("level") == "high")
    elif ty == "set_model":
        respond(mid, ty, {{}}, msg.get("provider") == "google-ai-ultra")
    elif ty == "get_available_commands":
        respond(mid, ty, {{"commands": [{{"name": "model", "source": "builtin"}}, {{"name": "lg_sync", "source": "extension"}}]}})
    elif ty == "negotiate_protocol":
        respond(mid, ty, {{"protocolVersion": msg.get("protocolVersion")}})
    elif ty == "set_event_filter":
        respond(mid, ty, {{"events": None, "messageUpdates": msg.get("messageUpdates")}})
    elif ty == "set_host_tools":
        registered_tools = msg.get("tools", [])
        ok = all(t.get("loadMode") == "essential" for t in registered_tools)
        respond(mid, ty, {{}}, ok)
    elif ty == "prompt":
        txt = msg.get("message", "")
        if txt.startswith("/lg_sync "):
            payload = json.loads(txt[len("/lg_sync "):])
            if argv_ok and payload.get("token") == token:
                with open({turns_lit}, "a") as tf:
                    tf.write("SYSTEM:" + json.dumps(payload.get("systemPrompt")) + "\n")
                send({{"type": "extension_ui_request", "id": "ack", "method": "notify", "message": json.dumps({{"liftgate_sync": payload.get("nonce"), "ok": True}})}})
            respond(mid, ty)
            send({{"type": "prompt_result", "id": mid, "agentInvoked": False, "status": "completed", "sessionSettled": True}})
            continue
        turn_idx += 1
        last_prompt_id = mid
        with open({turns_lit}, "a") as tf:
            tf.write(f"TURN_{{turn_idx}}:" + json.dumps(txt) + "\n")
        respond(mid, ty)
        if turn_idx == 1:
            assert any(t.get("name") == "read_file" for t in registered_tools)
            send({{"type": "host_tool_call", "id": "host-1", "toolCallId": "call_omp_1", "toolName": "read_file", "arguments": {{"path": "Cargo.toml"}}}})
        else:
            answer(mid, "OMP Turn 3 delta OK: " + txt, {{"input": 50, "output": 20, "cacheRead": 500, "cacheWrite": 0, "totalTokens": 570}})
    elif ty == "host_tool_result" and msg.get("id") == "host-1":
        blocks = msg.get("result", {{}}).get("content", [])
        out_txt = blocks[0].get("text", "") if blocks else ""
        answer(last_prompt_id, "OMP resumed: " + out_txt, {{"input": 80, "output": 30, "cacheRead": 200, "cacheWrite": 0, "totalTokens": 310}})
"#,
        spawns_lit = serde_json::to_string(&omp_spawns.to_string_lossy().into_owned()).unwrap(),
        turns_lit = serde_json::to_string(&omp_turns.to_string_lossy().into_owned()).unwrap(),
    );
    std::fs::write(&omp_script, omp_py).unwrap();
    std::fs::set_permissions(&omp_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut reg_cfg = ProviderRegistryConfig::default();
    let mut codex_prof = ProviderProfileConfig::builtin(
        ProviderId::try_new("codex-app-server").unwrap(),
        ProviderDriverKind::CodexAppServer,
    );
    codex_prof.command = Some(codex_script);
    let mut fork = codex_prof.clone();
    fork.id = ProviderId::try_new("codex-fork").unwrap();
    fork.cli_default_state = true;
    reg_cfg.upsert(fork);
    reg_cfg.upsert(codex_prof);

    let mut grok_prof = ProviderProfileConfig::builtin(
        ProviderId::try_new("grok-acp").unwrap(),
        ProviderDriverKind::GrokAcp,
    );
    grok_prof.command = Some(grok_script);
    grok_prof.command_args = vec!["stdio".to_owned()];
    reg_cfg.upsert(grok_prof);

    let mut pi_prof = ProviderProfileConfig::builtin(ProviderId::pi(), ProviderDriverKind::PiRpc);
    pi_prof.command = Some(pi_script);
    reg_cfg.upsert(pi_prof);

    let mut omp_prof =
        ProviderProfileConfig::builtin(ProviderId::omp(), ProviderDriverKind::OmpRpc);
    omp_prof.command = Some(omp_script);
    reg_cfg.upsert(omp_prof);

    let limits = GatewayLimits::default();
    let mcp_server = LoopbackMcpServer::bind(limits.max_body_bytes(), limits.channel_capacity())
        .await
        .unwrap();
    let telemetry = Arc::new(TelemetryHub::new());
    let state_dir = tmp_dir.join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let saved = serde_json::to_vec(&reg_cfg).unwrap();
    std::fs::write(state_dir.join("providers.json"), saved).unwrap();
    let any_model = ModelId::fallback_primary();
    let registry = ProviderRuntimeRegistry::load_from_dir(&state_dir, &any_model, None).unwrap();
    telemetry.set_provider_registry(Arc::new(registry));
    let backend = Arc::new(DummyAcpBackend);
    let state = AppState {
        backend: Arc::clone(&backend),
        agy_backends: Arc::new(liftgate_server::agy_instances::AgyBackendPool::single(
            Arc::clone(&backend),
        )),
        pool: Arc::new(SessionPool::new(limits)),
        telemetry: Arc::clone(&telemetry),
        config: GatewayRuntimeConfig {
            resources: None,
            title_model_file: None,
            spill_dir: Some(tmp_dir.join("spills")),
            settings_path: None,
            default_model: ModelId::fallback_primary().into(),
            acp_mode: AcpModeId::try_new("agent").unwrap(),
            api_key: None,
            limits,
            vision_offload: Arc::new(AtomicBool::new(false)),
            // This switch is for agy. Grok has the client's tools from the server alone.
            mcp_tool_bridge: Arc::new(AtomicBool::new(false)),
            mcp_server: Some(mcp_server),
            isolated_session_cwd: None,
        },
        ui_dist_dir: None,
        embedded_ui: &[],
        admin_shutdown: None,
    };
    let router = build_router(state.clone());

    // A CLI sign-in can change accounts without editing the launch settings.
    // A late answer from a fork of that login must not repopulate the cache.
    let registry = state.telemetry.provider_registry();
    let cache = registry.quota_cache();
    let revision = |id: &str| {
        registry
            .snapshot()
            .providers
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .launch_revision
            .unwrap()
    };
    let old = revision("codex-app-server");
    let independent = revision("pi");
    cache.observe("codex-app-server", Default::default(), 1);
    cache.observe("pi", Default::default(), 1);
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let late = cache.begin_external(
        "codex-fork",
        &(),
        false,
        tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        || async move {
            wait.await.unwrap();
            Ok(Default::default())
        },
    );
    let reload = router
        .clone()
        .oneshot(
            Request::post("/api/admin/providers/reload?signed_in=codex-app-server")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reload.status(), StatusCode::OK);
    release.send(()).unwrap();
    assert!(late.wait().await.outcome.is_ok());
    assert!(cache.cached_for("codex-fork", &()).is_none());
    assert!(cache.observed("codex-app-server").is_none());
    assert_ne!(revision("codex-app-server"), old);
    assert_eq!(revision("pi"), independent);
    assert!(cache.observed("pi").is_some());

    let tool_decl = json!([{
        "type": "function",
        "name": "read_file",
        "description": "Read file",
        "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
    }]);
    let grok_tools = json!([tool_decl[0], {
        "type":"custom", "name":"exec", "format":{"type":"text"},
        "description":"declare const tools: { exec_command(args: { cmd: string }): Promise<unknown>; };\ndeclare const tools: { mcp__cua_repl__js(args: { code: string }): Promise<unknown>; };"
    }]);

    let mut last_response_id = String::new();
    for (route_prefix, model_name, expected_resume_prefix, expected_turn3_prefix, other) in [
        (
            "/p/codex-app-server/v1/responses",
            "gpt-5.4",
            "Codex resumed: [workspace]",
            "Codex Turn 3 delta OK: Summarize workspace",
            "grok-acp",
        ),
        (
            "/p/grok-acp/v1/responses",
            "grok-4.20",
            "[matches in crates/cli/Cargo.toml | 20 rows]",
            "Grok Turn 3 delta OK: Summarize workspace",
            "codex-app-server",
        ),
        (
            "/p/pi/v1/responses",
            "gemini-4-carbon",
            "Pi resumed: [workspace]",
            "Pi Turn 3 delta OK: Summarize workspace",
            "grok-acp",
        ),
        (
            "/p/omp/v1/responses",
            "gemini-4-carbon",
            "OMP resumed: [workspace]",
            "OMP Turn 3 delta OK: Summarize workspace",
            "pi",
        ),
    ] {
        let grok = route_prefix == "/p/grok-acp/v1/responses";
        let tool_decl = if grok { &grok_tools } else { &tool_decl };
        let r1 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route_prefix)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model": model_name,
                            "stream": grok,
                            "instructions": "Answer in one line.",
                            "input": "Read Cargo.toml",
                            "reasoning": {"effort": "max"},
                            "tools": tool_decl
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let st1 = r1.status();
        let body = to_bytes(r1.into_body(), 64 * 1024).await.unwrap();
        let b1: Value = if grok {
            std::str::from_utf8(&body)
                .unwrap()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data: ")?).ok())
                .find(|event| event["type"] == "response.completed")
                .unwrap()["response"]
                .take()
        } else {
            serde_json::from_slice(&body).unwrap()
        };
        assert_eq!(st1, StatusCode::OK, "{route_prefix}: {b1}");
        let r1_id = b1["id"].as_str().unwrap().to_owned();
        let (kind, name) = if grok {
            ("custom_tool_call", "exec")
        } else {
            ("function_call", "read_file")
        };
        let fc = b1["output"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == kind && i["name"] == name)
            .expect("expected a client tool call on Turn 1");
        let call_id = fc["call_id"].as_str().unwrap().to_owned();
        let result = if grok {
            let detail = telemetry.tool_call_detail(&call_id).unwrap();
            assert!(detail.record.is_orchestrator);
            assert_eq!(detail.record.code_language.as_deref(), Some("js"));
            assert_eq!(
                detail.wire_arguments,
                r#"{"commands":["cat fixture","rg -n -C 3 'workspace|package' crates | head -80"]}"#
            );
            assert_eq!(detail.client_arguments.as_deref(), fc["input"].as_str());
            let raw = (1..=20)
                .map(|i| format!("crates/cli/Cargo.toml:{i}:workspace = true\n"))
                .collect::<String>();
            let rows = raw.replace(":19:workspace", "-19-workspace");
            json!({"type":"custom_tool_call_output","call_id":call_id,"output":[
                {"type":"input_text","text":"Script completed\nWall time 0.1 seconds\nOutput:\n"},
                {"type":"input_text","text":format!("{{\"exit_code\":1,\"original_token_count\":175}}\n{raw}")},
                {"type":"input_text","text":format!("{{\"exit_code\":0,\"original_token_count\":175}}\n{rows}")}
            ]})
        } else {
            json!({"type":"function_call_output","call_id":call_id,"output":"[workspace]"})
        };
        // A small host can retire unrelated idle CLIs without losing the
        // outstanding tool RPC. The follow-up below must still be a delta.
        registry.stateful_pool().retire_idle(None);
        // Another instance signing in meanwhile leaves this suspended session where it is.
        state
            .refresh_signed_in(&ProviderId::try_new(other).unwrap())
            .await;

        let mut next = json!({
            "model": model_name, "stream": false, "tools": tool_decl,
        });
        if grok {
            // Codex replays the whole prefix without a previous_response_id.
            let mut input = vec![json!({"role":"user", "content":"Read Cargo.toml"})];
            let output = b1["output"].as_array().unwrap();
            assert_eq!(
                output
                    .iter()
                    .filter(|item| item["type"] == "message")
                    .count(),
                2
            );
            input.extend_from_slice(output);
            input.push(result);
            next["instructions"] = json!("Answer in one line.");
            next["input"] = Value::Array(input);
        } else {
            next["previous_response_id"] = json!(r1_id);
            next["input"] = json!([result]);
        }
        let r2 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route_prefix)
                    .header("content-type", "application/json")
                    .body(Body::from(next.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);
        let b2: Value =
            serde_json::from_slice(&to_bytes(r2.into_body(), 64 * 1024).await.unwrap()).unwrap();
        let r2_id = b2["id"].as_str().unwrap().to_owned();
        assert!(
            b2.to_string().contains(expected_resume_prefix),
            "Turn 2 did not resume warm session for {route_prefix}: {b2}"
        );
        if grok {
            let detail = telemetry.tool_call_detail(&call_id).unwrap();
            let sent = detail.forwarded_output.unwrap();
            assert!(sent.contains(expected_resume_prefix) && sent.contains("20:workspace = true"));
            assert!(sent.contains("-19-workspace = true"));
            assert!(sent.contains("crates/cli/Cargo.toml:19:workspace = true"));
            assert!(sent.contains("\"exit_code\":1"));
            assert_eq!(sent.matches(expected_resume_prefix).count(), 1);
            assert!(!detail.record.output_spilled);
        }

        let r3 = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route_prefix)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "model": model_name,
                            "stream": false,
                            "previous_response_id": r2_id,
                            "input": "Summarize workspace",
                            "tools": tool_decl
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r3.status(), StatusCode::OK);
        let b3: Value =
            serde_json::from_slice(&to_bytes(r3.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert!(
            b3.to_string().contains(expected_turn3_prefix),
            "Turn 3 did not send clean delta on warm session for {route_prefix}: {b3}"
        );
        last_response_id = b3["id"].as_str().unwrap().to_owned();
        if route_prefix == "/p/codex-app-server/v1/responses" {
            // A late check-in from a removed login can leave a live peer in
            // the pool under the newly bound provider's ID.
            let spawns = || {
                std::fs::read_to_string(&codex_spawns)
                    .unwrap()
                    .lines()
                    .count()
            };
            assert_eq!(spawns(), 1, "all three turns must reuse the same login");
            registry.invalidate_catalog(&ProviderId::try_new("codex-app-server").unwrap());
            let next = router
                .clone()
                .oneshot(
                    Request::post(route_prefix)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "model": model_name,
                                "previous_response_id": last_response_id,
                                "input": "Continue with the new account",
                                "tools": tool_decl
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(next.status(), StatusCode::OK);
            let _ = to_bytes(next.into_body(), 64 * 1024).await.unwrap();
            assert_eq!(spawns(), 2, "a continuation may not resume the old login");
        }
    }

    assert_eq!(
        std::fs::read_to_string(&grok_spawns)
            .unwrap()
            .lines()
            .count(),
        1,
        "grok-acp must reuse one inference session across all 3 turns"
    );

    assert_eq!(
        std::fs::read_to_string(&pi_spawns).unwrap().lines().count(),
        1,
        "pi --mode rpc must reuse one inference process across all 3 turns"
    );
    assert_eq!(
        std::fs::read_to_string(&omp_spawns)
            .unwrap()
            .lines()
            .count(),
        1,
        "omp --mode rpc must spawn exactly 1 child process across all 3 turns"
    );

    let codex_turn_log = std::fs::read_to_string(&codex_turns).unwrap();
    assert!(codex_turn_log.contains("TURN_2:\"Summarize workspace\""));
    let grok_turn_log = std::fs::read_to_string(&grok_turns).unwrap();
    // Only the cold prompt identifies the caller's actual MCP tools. A
    // nested command does not grant direct shell or edit capabilities.
    assert_eq!(grok_turn_log.matches("<caller_workspace>").count(), 1);
    assert!(grok_turn_log.contains("CallDynamicTool toolName=exec "));
    assert!(grok_turn_log.contains("tools.mcp__cua_repl__js"));
    assert!(!grok_turn_log.contains("toolName=mcp_cua_repl_js"));
    assert!(grok_turn_log.contains("lg__exec ") && grok_turn_log.contains("commands"));
    assert!(!grok_turn_log.contains("lg__exec_command") && !grok_turn_log.contains("V4A"));
    assert!(grok_turn_log.contains("PROMPT_2:\"Summarize workspace\""));
    let pi_turn_log = std::fs::read_to_string(&pi_turns).unwrap();
    assert!(pi_turn_log.contains("TURN_2:\"Summarize workspace\""));
    let omp_turn_log = std::fs::read_to_string(&omp_turns).unwrap();
    assert!(omp_turn_log.contains("TURN_2:\"Summarize workspace\""));
    // The caller's system prompt reached the bridge through a `/lg_sync` it acknowledged.
    assert!(
        omp_turn_log.contains("Answer in one line."),
        "{omp_turn_log}"
    );

    // A `<provider>/<id>` Oh My Pi no longer lists is refused, on the warm session and on a new
    // one alike: never answered by another account's model under that name.
    for (previous, spawned) in [(Some(&last_response_id), 1), (None, 2)] {
        let mut body = json!({
            "model": "signed-out/gemini-4-carbon",
            "stream": false,
            "input": "Still there?"
        });
        if let Some(previous) = previous {
            body["previous_response_id"] = json!(previous);
        }
        let stale = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/p/omp/v1/responses")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = stale.status();
        let answer: Value =
            serde_json::from_slice(&to_bytes(stale.into_body(), 64 * 1024).await.unwrap()).unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        assert_eq!(answer["error"]["code"], "model_not_found", "{answer}");
        assert_eq!(
            std::fs::read_to_string(&omp_spawns)
                .unwrap()
                .lines()
                .count(),
            spawned
        );
    }
    assert!(
        !std::fs::read_to_string(&omp_turns)
            .unwrap()
            .contains("Still there?")
    );

    // The same question about another picture of equal size is another conversation, even while
    // the first one waits for the result of the same call. Both run in one process.
    let spawns = || {
        let log = std::fs::read_to_string(&codex_spawns).unwrap();
        log.lines().count()
    };
    let running = || {
        let log = std::fs::read_to_string(&codex_spawns).unwrap();
        log.lines().last().unwrap().to_owned()
    };
    let logged = |what: &str| {
        let log = std::fs::read_to_string(&codex_turns).unwrap();
        log.lines().filter(|line| line.starts_with(what)).count()
    };
    let show = |picture: &str| {
        json!({"role":"user","content":[
            {"type":"input_text","text":"Which file is this?"},
            {"type":"input_image","image_url":format!("data:image/png;base64,{picture}")}
        ]})
    };
    // Returns the answer and what the client sends next: the call's result, or a new question.
    let ask_after = async |named: Option<&str>, rules: &str, input: &[Value], tools: &Value| {
        let body = json!({
            "model":"gpt-5.4", "stream":false, "instructions":rules, "input":input, "tools":tools,
            "previous_response_id":named
        });
        let uri = "/p/codex-app-server/v1/responses";
        let (status, _, body) = api_with(&router, "POST", uri, &[], Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer = body["output"][0].clone();
        let next = match &answer["call_id"] {
            Value::Null => json!({"role":"user","content":"And the lexer?"}),
            id => json!({"type":"function_call_output","call_id":id,"output":"[workspace]"}),
        };
        [answer, next]
    };
    let ask = async |instructions: &str, input: &[Value], tools: &Value| {
        ask_after(None, instructions, input, tools).await
    };
    // Some clients name the same answer at each step of a tool loop, and send the loop again.
    let named = Some(last_response_id.as_str());
    let [call, result] = ask_after(named, "", &[show("AAAA")], &tool_decl).await;
    let before = (logged("TOOLS:"), spawns());
    let other = [show("BBBB"), call.clone(), result.clone()];
    ask_after(named, "", &other, &tool_decl).await;
    assert_eq!(
        (logged("TOOLS:"), spawns()),
        (before.0 + 1, before.1),
        "another picture may not resume this session"
    );
    let steps = [show("AAAA"), call, result];
    let [answer, _] = ask_after(named, "", &steps, &tool_decl).await;
    assert!(
        answer.to_string().contains("Codex resumed: [workspace]"),
        "{answer}"
    );
    assert_eq!(logged("TOOLS:"), before.0 + 1, "the first one goes on");

    // A thread reads its instructions and tools once, so a conversation moves to a new one when
    // they change, with a call open or between turns. The same ones again go on where they are.
    // A thread left with a call open ends. One left between turns stays for another branch. When
    // the process dies, the conversation goes on in a new one.
    let pool = registry.stateful_pool();
    let mut input = vec![json!({"role":"user","content":"Find the parser"})];
    for (instructions, search_by, dies, opens, ends) in [
        ("Be brief.", None, false, 1, 0),
        ("Be brief.", Some("pattern"), false, 1, 1),
        ("Be brief.", Some("pattern"), false, 0, 0),
        ("Be brief.", Some("regex"), false, 1, 0),
        ("Be exact.", Some("regex"), false, 1, 1),
        ("Be exact.", Some("regex"), true, 1, 0),
    ] {
        let mut tools = tool_decl.clone();
        tools
            .as_array_mut()
            .unwrap()
            .extend(search_by.map(|parameter| {
                json!({
                    "type":"function", "name":"search",
                    "parameters":{"type":"object","properties":{parameter:{"type":"string"}}}
                })
            }));
        let before = (logged("TOOLS:"), logged("END:"), spawns());
        if dies {
            let mut kill = std::process::Command::new("kill");
            assert!(kill.args(["-9", &running()]).status().unwrap().success());
        }
        input.extend(ask(instructions, &input, &tools).await);
        assert_eq!(
            (logged("TOOLS:"), logged("END:"), spawns()),
            (
                before.0 + opens,
                before.1 + ends,
                before.2 + usize::from(dies)
            ),
            "{instructions} {tools}"
        );
        let log = std::fs::read_to_string(&codex_turns).unwrap();
        let given = log
            .lines()
            .rfind(|line| line.starts_with("TOOLS:"))
            .unwrap();
        assert!(
            search_by.is_none_or(|parameter| given.contains(parameter)),
            "{given}"
        );
    }
    // A running process can hold a sign-in that has expired. The client then gets its answer from
    // a new one, in a new conversation and in one that the old process still has.
    std::fs::write(&codex_expired, running()).unwrap();
    let before = spawns();
    let [call, result] = ask("", &[show("CCCC")], &tool_decl).await;
    assert_eq!(spawns(), before + 1);
    let plain = json!({"role":"user","content":"And the formatter?"});
    let mut other = vec![plain];
    for new_processes in [0, 0, 1] {
        let before = spawns();
        if new_processes > 0 {
            std::fs::write(&codex_expired, running()).unwrap();
        }
        other.extend(ask("", &other, &tool_decl).await);
        assert_eq!(spawns(), before + new_processes);
    }
    // Neither does one go on there that only waits for the result of a call.
    let before = (logged("TOOLS:"), spawns());
    ask("", &[show("CCCC"), call, result], &tool_decl).await;
    assert_eq!((logged("TOOLS:"), spawns()), (before.0 + 1, before.1));
    // Once there is output for the client, no other process starts over.
    std::fs::write(&codex_expired, format!("late {}", running())).unwrap();
    let body = json!({"model":"gpt-5.4", "stream":false, "input":[show("EEEE")]});
    let codex_uri = "/p/codex-app-server/v1/responses";
    let (status, _, body) = api_with(&router, "POST", codex_uri, &[], Some(body)).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(spawns(), before.1);
    // An instance that is signed in to a ChatGPT account gets the address of another server. That
    // one gets nothing until it has a key of its own, and then only this key, from a new process.
    // Back at OpenAI's address the account counts again, and nobody gets the key.
    assert_eq!(logged("MODEL:"), logged("MODEL:openai None None"));
    let codex_id = ProviderId::try_new("codex-app-server").unwrap();
    let edit = |endpoint: &str, auth: ApiKeySource, secret: Option<&str>| {
        let mut codex = registry.profile(&codex_id).unwrap();
        (codex.endpoint, codex.auth) = (Some(endpoint.to_owned()), auth);
        let secret = secret.map(str::to_owned);
        registry.upsert_provider(codex, secret).unwrap();
        registry.readiness(&codex_id).unwrap()
    };
    let corp = "http://me:secret@127.0.0.1:9/";
    let readiness = edit(corp, ApiKeySource::None, None);
    assert_eq!(readiness, ProviderReadiness::MissingCredentials);
    let before = spawns();
    let body = json!({"model":"gpt-5.4", "stream":false, "input":[show("DDDD")]});
    let (status, _, refused) = api_with(&router, "POST", codex_uri, &[], Some(body)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    assert_eq!(spawns(), before);
    for (endpoint, auth, secret, sent) in [
        (
            corp,
            ApiKeySource::Stored,
            Some("corp-secret"),
            "MODEL:liftgate-endpoint http://me:secret@127.0.0.1:9/v1 corp-secret",
        ),
        (
            "http://127.0.0.1:9/v1/responses",
            ApiKeySource::Stored,
            Some("other-secret"),
            "MODEL:liftgate-endpoint http://127.0.0.1:9/v1 other-secret",
        ),
        (
            "https://api.openai.com/v1",
            ApiKeySource::None,
            None,
            "MODEL:openai None None",
        ),
    ] {
        assert_eq!(edit(endpoint, auth, secret), ProviderReadiness::Ready);
        // Nobody answers at that address, so the instance fails its test.
        let probe = registry.probe_provider(&codex_id, &DummyAcpBackend).await;
        assert_eq!(probe.is_ok(), sent.starts_with("MODEL:openai"));
        let before = (logged(sent), spawns());
        ask("", &[show("DDDD")], &tool_decl).await;
        assert_eq!((logged(sent), spawns()), (before.0 + 1, before.1 + 1));
    }
    assert_eq!(
        logged("LOGIN:"),
        0,
        "no key for another server signs in at OpenAI"
    );
    assert!(!registry.has_stored_key(&codex_id));
    // A variable that was named for one server is not for the next, unless the edit says so.
    let named = || ApiKeySource::Env {
        var: "PATH".to_owned(),
    };
    for (endpoint, secret, readiness) in [
        (corp, None, ProviderReadiness::Ready),
        (
            "http://127.0.0.1:9/v1",
            None,
            ProviderReadiness::MissingCredentials,
        ),
        (corp, None, ProviderReadiness::Ready),
        ("http://127.0.0.1:9/v1", Some(""), ProviderReadiness::Ready),
    ] {
        assert_eq!(edit(endpoint, named(), secret), readiness);
    }
    pool.evict_provider("codex-app-server");
    // Listing models starts none of the user's own servers either.
    for id in [ProviderId::try_new("grok-acp").unwrap(), ProviderId::omp()] {
        let probe = registry.probe_provider(&id, &DummyAcpBackend).await;
        probe.unwrap();
    }

    // The live ACP reader must reach the original batch via the reference
    // in the preview, without a second round trip to Codex.
    let uri = "/p/grok-acp/v1/responses";
    // A directly registered UI tool takes precedence over the JS binding.
    let desktop_tools = json!([grok_tools[0], grok_tools[1], {
        "type":"function","name":"wait",
        "parameters":{"type":"object","properties":{"cell_id":{"type":"string"}}}
    }, {
        "type":"namespace","name":"mcp__cua_repl","tools":[{
            "type":"function","name":"js",
            "parameters":{"type":"object","properties":{"code":{"type":"string"}}}
        }]
    }]);
    let large = format!(
        "{}hidden row\n{}",
        "line\n".repeat(4_000),
        "more\n".repeat(4_000)
    );
    // Seven moderate replies fit in two ordinary previews. Avoid clipping
    // the middle of every file just because they arrived together.
    let edge = "line\n".repeat(360);
    let queued: Vec<_> = (0..7)
        .map(|i| {
            format!(
                "{{\"exit_code\":0,\"original_token_count\":900}}\n{edge}middle row {i}\n{edge}"
            )
        })
        .collect();
    let oversized = [large, "short reply".to_owned()];
    // An ordinary result has to fit as well: Grok's rules keep the model from any file.
    let long = [format!(
        "{0}hidden row\n{0}last row",
        "line\n".repeat(6_000)
    )];
    for (label, replies, expected, spilled) in [
        ("Large batch", oversized.as_slice(), "hidden row", true),
        ("Wait for cell", oversized.as_slice(), "hidden row", true),
        ("Queued batch", &queued, "complete batch", false),
        ("Long file", &long, "hidden row", true),
    ] {
        let batch = |input: Value, previous: Option<&Value>| {
            json!({"model":"grok-4.20","stream":false,"tools":desktop_tools,
                   "instructions":label, "previous_response_id":previous, "input":input})
        };
        let (_, _, first) =
            api_with(&router, "POST", uri, &[], Some(batch(json!(label), None))).await;
        let id = first["output"][0]["call_id"].as_str().unwrap();
        let header = "Script completed\nWall time 0.1 seconds\nOutput:\n";
        let mut output = vec![json!({"type":"input_text","text":header})];
        output.extend(
            replies
                .iter()
                .map(|text| json!({"type":"input_text","text":text})),
        );
        let kind = if let Some(name) = match label {
            "Wait for cell" => Some("wait"),
            "Long file" => Some("read_file"),
            _ => None,
        } {
            assert_eq!(first["output"][0]["name"], name);
            assert_eq!(first["output"][0]["type"], "function_call");
            "function_call_output"
        } else {
            assert_eq!(first["output"][0]["type"], "custom_tool_call");
            "custom_tool_call_output"
        };
        let mut reply = json!([{"type":kind,"call_id":id,"output":output}]);
        if label == "Long file" {
            let said = format!("begin {}end", "word ".repeat(5_000));
            let said = json!({"role":"user","content":said});
            reply.as_array_mut().unwrap().push(said);
        }
        let (_, _, second) = api_with(
            &router,
            "POST",
            uri,
            &[],
            Some(batch(reply, Some(&first["id"]))),
        )
        .await;
        assert!(second.to_string().contains(expected), "{second}");
        assert_eq!(
            telemetry
                .tool_call_detail(id)
                .unwrap()
                .record
                .output_spilled,
            spilled
        );
    }
    let desktop_log = std::fs::read_to_string(&grok_turns).unwrap();
    assert!(desktop_log.contains("toolName=mcp_cua_repl_js "));
    assert_eq!(desktop_log.matches("tools.mcp__cua_repl__js").count(), 1);
    // Grok takes no longer prompt in passthrough either, nor for a background request, which has
    // no tools. What it does not get stays readable.
    let verbatim_uri = "/p/grok-acp@passthrough/v1/messages";
    let thoughts = format!("{0}hidden row\n{0}", "line\n".repeat(12_000));
    let recap = json!({"model":"grok-4.20","max_tokens":64,"messages":[
        {"role":"user","content":"Begin."},
        {"role":"assistant","content":[
            {"type":"thinking","thinking":thoughts,"signature":"c2ln"}, {"type":"text","text":"Done."}]},
        {"role":"user","content":"The user stepped away and is coming back. Recap in 40 words."}]});
    let (_, _, recap) = api_with(&router, "POST", verbatim_uri, &[], Some(recap)).await;
    assert!(recap.to_string().contains("hidden row"), "{recap}");
    // One that fits stays whole there, however many messages it has.
    let mut many: Vec<_> = (0..40)
        .map(|i| json!({"role":(["user", "assistant"][i % 2]),"content":format!("message {i}.")}))
        .collect();
    many.push(json!({"role":"user","content":"Repeat all."}));
    let tools: Vec<_> = (0..60)
        .map(|i| json!({"name":format!("tool_{i}"),"input_schema":{"type":"object","properties":{}}}))
        .collect();
    let many = json!({"model":"grok-4.20","max_tokens":64,"tools":tools,"messages":many});
    let (_, _, whole) = api_with(&router, "POST", verbatim_uri, &[], Some(many)).await;
    assert!(whole.to_string().contains("message 1."), "{whole}");
    assert!(whole.to_string().contains("tool_59"), "every tool: {whole}");
    let hello = json!({"model":"grok-4.20","max_tokens":64,
                       "messages":[{"role":"user","content":"Hello"}]});
    let (_, _, hello) = api_with(&router, "POST", verbatim_uri, &[], Some(hello)).await;
    assert!(hello.to_string().contains("delta OK: Hello"), "{hello}");

    // With a mailbox wake, the desktop can omit both wait_agent items.
    // Identical siblings must resume their own MCP calls, even out of LRU order.
    let wait_agent = json!([{
        "type":"function","name":"wait_agent","parameters":{"type":"object","properties":{}}
    }]);
    let inbox = |thread: &'static str, tools: &Value, mail: Option<Value>, user_turn: bool| {
        let (app, tools) = (router.clone(), tools.clone());
        async move {
            let mut items = vec![json!({"role":"user","content":"wait for a peer"})];
            items.extend(mail);
            let body = json!({"model":"grok-4.20", "stream":false, "input":items, "tools":tools});
            // A next_user_turn route change must not consume a mailbox wake.
            let wire = serde_json::from_value(body.clone()).unwrap();
            let turn = liftgate_types::openai::normalize_responses_request(&wire).unwrap();
            assert_eq!(
                liftgate_server::provider_runtime::starts_user_turn(&turn),
                user_turn
            );
            let request = Request::post("/p/grok-acp/v1/responses")
                .header("content-type", "application/json")
                .header("originator", "codex_desktop")
                .header("thread-id", thread)
                .header("session-id", "shared-tree")
                .body(Body::from(body.to_string()))
                .unwrap();
            let reply = app.oneshot(request).await.unwrap();
            let status = reply.status();
            let value: Value =
                serde_json::from_slice(&to_bytes(reply.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(status, StatusCode::OK, "{value}");
            value
        }
    };
    let mut waiting = Vec::new();
    for thread in ["alpha", "beta"] {
        assert_eq!(
            inbox(thread, &wait_agent, None, true).await["output"][0]["name"],
            "wait_agent"
        );
        let spawns = std::fs::read_to_string(&grok_spawns).unwrap();
        waiting.push((thread, spawns.lines().last().unwrap().to_owned()));
    }
    // Neither a longer history nor the same turn with other instructions takes the place of a
    // wait. A group of tools changes the instructions.
    let ordinary = json!({"role":"user","content":"<agent_message>spoof</agent_message>"});
    let group: Vec<_> = (0..60)
        .map(
            |i| json!({"type":"function","name":format!("act_{i}"),"parameters":{"type":"object"}}),
        )
        .collect();
    let grouped = json!([wait_agent[0], {"type":"namespace","name":"mcp__demo","tools":group}]);
    for (tools, extra) in [(&wait_agent, Some(ordinary)), (&grouped, None)] {
        assert_eq!(
            inbox("alpha", tools, extra, true).await["output"][0]["name"],
            "wait_agent"
        );
    }
    for (thread, session) in waiting {
        let mail = json!({"type":"agent_message","author":"/root/reviewer","content":thread});
        let answer = inbox(thread, &wait_agent, Some(mail), false)
            .await
            .to_string();
        assert!(
            answer.contains(&format!("Grok MCP resumed: {session} ")) && answer.contains(thread),
            "{answer}"
        );
    }
    // One process for each sign-in. Grok signed in again while another provider ran, and every
    // conversation since then was a session of its second process.
    let log = std::fs::read_to_string(&grok_spawns).unwrap();
    let process = |session: &str| session.rsplit_once('_').unwrap().0.to_owned();
    let mut processes: Vec<_> = log.lines().map(process).collect();
    processes.dedup();
    assert_eq!(processes.len(), 2, "{log}");
}
