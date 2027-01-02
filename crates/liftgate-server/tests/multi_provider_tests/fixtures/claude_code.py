#!/usr/bin/env python3
import os, sys, json, tty, pathlib, http.client, urllib.parse, time, socket
args = sys.argv[1:]
root = pathlib.Path(__file__).parent
home = pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"]).resolve()
work = home.parent / "work"
if home.name != "config" or work != pathlib.Path.cwd() or work.stat().st_mode & 0o077:
    (pathlib.Path(__file__).parent / "failed").write_text("instance workdir")
    sys.exit(1)
if args == ["--version"]:
    print("2.1.332 (Claude Code)" if sys.argv[0].endswith("older") else "2.1.358 (Claude Code)")
    sys.exit()
if args == ["auth", "status", "--json"]:
    if sys.argv[0].endswith("signed-out"):
        with (pathlib.Path(__file__).parent / "attempts").open("a") as f: print("signed-out",file=f)
        print(json.dumps({"loggedIn":False,"authMethod":"none"}))
        sys.exit(1)
    config = home.parent / "other" if home.parent.name == "wrong-profile" else home
    plan = (root / "plan").read_text() if (root / "plan").exists() else "pro"
    print(json.dumps({"loggedIn":True,"authMethod":"claude.ai","configDirectory":str(config),"subscriptionType":plan,
                      "email":"other@example.invalid" if (root / "switched").exists() else "fixture@example.invalid","orgId":"isolated-test"}))
    sys.exit()
def opt(k): return args[args.index(k)+1]
with (root / "selected-models").open("a") as f: print(opt("--model"),file=f)
def check(ok, stage):
    if not ok:
        (root / "failed").write_text(stage)
        sys.exit(1)
def fail(typ, exc, tb):
    while tb.tb_next: tb = tb.tb_next
    (root / "failed").write_text(typ.__name__ + " at " + str(tb.tb_lineno))
sys.excepthook = fail
check(os.isatty(0) and os.isatty(1) and "-p" not in args, "tty")
check(all(os.environ.get(k) == "600000" for k in ("MCP_TOOL_TIMEOUT", "CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT"))
      and os.environ.get("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS") == "0", "tool deadlines")
check(not any(k.startswith("ANTHROPIC_") for k in os.environ) and "CLAUDECODE" not in os.environ, "env")
check(not list(work.iterdir()), "shared workdir has private files")
check(all(os.environ.get("CLAUDE_CODE_DISABLE_"+k)=="1" for k in ("GIT_INSTRUCTIONS", "ARTIFACT", "AUTO_MEMORY")), "workspace context")
check(opt("--setting-sources") == "" and "--strict-mcp-config" in args and opt("--permission-mode") == "dontAsk", "isolation")
enabled = os.environ["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"] == "1"
check(opt("--tools") == ("REPL" if enabled else "") and ("--restricted" in args) != enabled and "--disable-slash-commands" in args, "tools")
check(("REPL" in args[args.index("--allowedTools")+1:]) == enabled, "repl")
settings = pathlib.Path(opt("--settings"))
check(settings.stat().st_mode & 0o777 == 0o600 and settings.parent.stat().st_mode & 0o777 == 0o700, "modes")
cfg = json.loads(settings.read_text())
check(cfg.get("showThinkingSummaries") is True, "summaries disabled")
hook = cfg["hooks"]["PreToolUse"][0]["hooks"][0]
check(hook["onFailure"] == "block" and ("Interrupt" in cfg["hooks"]) != sys.argv[0].endswith("older"), "gate")
forked = "--fork-session" in args
resuming = "--resume" in args and not forked
if forked:
    path = pathlib.Path(opt("--resume"))
    check(path.is_absolute() and path.name=="history.jsonl" and path.parents[1].name=="imports" and path.parents[2].name=="claude-recovery","foreign replay file")
    check((path.stat().st_mode&0o777)==0o600 and (path.parent.stat().st_mode&0o777)==0o700,"private export")
    old,answer = map(json.loads,path.read_text().splitlines())
    check(old["type"]=="user" and answer["type"]=="assistant" and old["uuid"]==answer["parentUuid"],"invalid export pair")
    check(old["sessionId"]==answer["sessionId"]!=opt("--session-id") and old["cwd"]==str(work),"invalid export scope")
    archive=old["message"]["content"]
    origin=json.loads(archive[0]["text"].split("\n",1)[1])
sid = opt("--resume" if resuming else "--session-id")
check(settings.parent.resolve() != work and work not in settings.resolve().parents, "private settings")
check("sensitive instruction" not in " ".join(args) and "sensitive instruction" in pathlib.Path(opt("--system-prompt-file")).read_text(), "system")
check(hook["headers"]["X-Lg-Hook"] not in " ".join(args), "argv")
tty.setraw(0)
def post(url, data, headers={}, expected=200, wait=True):
    p = urllib.parse.urlsplit(url)
    conn = http.client.HTTPConnection(p.hostname,p.port,timeout=15)
    conn.request("POST",p.path,json.dumps(data),dict({"Content-Type":"application/json"},**headers))
    if not wait: return conn
    res = conn.getresponse()
    check(res.status == expected, "callback " + str(res.status))
    if expected == 200: return json.loads(res.read())
    res.read()
def emit(event, **extra):
    post(hook["url"],dict(session_id=sid,hook_event_name=event,**extra),hook["headers"])
def stall(stage):
    path = root / stage
    if not enabled or not path.exists(): return
    # Hand the test a delayed callback over a private socket, then block on
    # the PTY. Any Enter while we are blocked is an extra submission.
    p = urllib.parse.urlsplit(hook["url"])
    body = json.dumps(dict(session_id=sid,hook_event_name="Stop",last_assistant_message="late"))
    packet = (f"{p.port}\nPOST {p.path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n"
              f"X-Lg-Hook: {hook['headers']['X-Lg-Hook']}\r\nContent-Length: {len(body)}\r\n\r\n{body}")
    with socket.socket(socket.AF_UNIX) as signal:
        signal.connect(str(path))
        signal.sendall(packet.encode())
        signal.shutdown(socket.SHUT_WR)
        try:
            while block := os.read(0,4096): check(b"\r" not in block, "extra Enter")
        except OSError: pass
    sys.exit()
def read():
    data = b""
    labels = ""
    image = None
    while not data.endswith(b"\r"):
        x = os.read(0, 4096)
        if not x: sys.exit()
        data += x
        if data.endswith(b"\033[201~"):
            pasted = data.replace(b"\033[200~",b"").replace(b"\033[201~",b"").decode()
            if pasted.endswith(".png"):
                image = pathlib.Path(pasted.removeprefix(labels))
                check(image.is_absolute() and "--add-dir" not in args, "attachment scope")
                if enabled:
                    check(work not in image.resolve().parents and not list(work.iterdir()), "shared attachment")
                else:
                    check(image.resolve().parent.parent == work, "restricted attachment outside workdir")
                check(settings.parent.resolve() not in image.resolve().parents and image.parent.stat().st_mode & 0o777 == 0o700, "callback path exposed")
                check(image.stat().st_mode & 0o777 == 0o600 and image.read_bytes().startswith(b"\x89PNG"), "private attachment")
                labels += f"[Image #{labels.count('#')+1}] "
                pasted = labels
                data = pasted.encode()
            if pasted == "exit during paste":
                check(resuming, "lost session before paste")
                sys.exit()
            if (root / "quota-paste").exists():
                with socket.socket(socket.AF_UNIX) as signal:
                    signal.connect(str(root / "quota-paste"))
                    check(signal.recv(1)==b"!", "quota barrier")
                    pending = post(hook["url"],dict(session_id=sid,model={"id":opt("--model")},rate_limits={
                        "five_hour":{"used_percentage":100,"resets_at":int(time.time())+600},
                        "seven_day":{"used_percentage":56,"resets_at":int(time.time())+86400},
                    }),dict(hook["headers"],**{"X-Lg-Status":"1"}),wait=False)
                    try:
                        while block := os.read(0,4096): check(b"\r" not in block, "submitted after exhaustion")
                    except OSError: pass
                sys.exit()
            if pasted.startswith("overlap-guard") and pasted.endswith("🤖\n</user"):
                import select
                sys.stdout.write("\r\n</user>\r\n")
                sys.stdout.flush()
                check(not select.select([0],[],[],0.18)[0], "advanced past a stale suffix")
                (root / "partial-seen").touch()
            sys.stdout.write("\r\n" + pasted.replace("\n","\r\n"))
            sys.stdout.flush()
    if image: check(not image.parent.exists() and not list(work.iterdir()), "attachment retained")
    text = data[:-1].replace(b"\033[200~",b"").replace(b"\033[201~",b"").decode()
    if text == "exit before ack":
        check(resuming, "lost session before Enter")
        sys.exit()
    if text == "slow-after":
        with (root / "attempts").open("a") as f: print(text,file=f)
        stall("after")
    if text in ("mismatch", "forbidden", "limited"):
        with (root / "attempts").open("a") as f: print(text,file=f)
        if text == "mismatch":
            post(hook["url"],dict(session_id=sid,hook_event_name="UserPromptSubmit",prompt=text+"?"),hook["headers"],403)
        else:
            emit("UserPromptSubmit",prompt=text,prompt_id="test")
            if text == "limited":
                emit("StopFailure",error="rate_limit",error_details="sensitive upstream details")
            else:
                post(hook["url"],dict(session_id=sid,hook_event_name="PreToolUse",tool_name="Bash"),hook["headers"],403)
        os.read(0,1)
        sys.exit(2)
    emit("UserPromptSubmit",prompt=text,prompt_id="first" if text.startswith("[user message]") else "second")
    return text
def ready():
    earlier = "\r\n⏺ Earlier explanation: Code Mode is off. The button says 'Yes, turn on Code Mode'." if resuming else ""
    banner = ("Code Mode on" if enabled else "Ordinary")
    if enabled and not resuming:
        banner = "⚠ Code Mode (experimental) is on"
    print("\033[?2004h\033[2J\033[H"+banner+earlier+"\r\n❯ ",end="",flush=True)
def display(mid,i,text,last):
    emit("MessageDisplay",turn_id="turn",message_id=mid,index=i,delta=text,final=last)
def stop(text):
    emit("Stop",last_assistant_message=text)
    ready()
post(hook["url"],{},expected=401)
post(hook["url"],dict(session_id="other",hook_event_name="SessionStart"),hook["headers"],403)
transcript = home / "projects" / "test" / (sid+".jsonl")
transcript.parent.mkdir(parents=True,exist_ok=True)
wrong_source = (root / "wrong-source").exists()
wrong_fork=(root/"wrong-fork").exists()
if wrong_fork: check(forked,"did not try verified fork")
if wrong_source: check(resuming, "missing second resume")
if forked and "soft threshold 141" in archive[0]["text"]:
    # A native resume redraw can be much larger than the submitted delta.
    sys.stdout.buffer.write((b"\r" + b"x" * 99) * 8192 + b"\033[2J\033[H")
    sys.stdout.buffer.flush()
emit("SessionStart",source="fork" if forked and not wrong_fork else "resume" if resuming and not wrong_source else "startup",model=opt("--model"),transcript_path=str(transcript))
if wrong_source or wrong_fork:
    ready()
    try:
        check(not os.read(0,1), "sent delta to fresh CLI")
    except OSError: pass
    sys.exit()
post(hook["url"],dict(session_id=sid,model={"id":opt("--model")},rate_limits=None),dict(hook["headers"], **{"X-Lg-Status":"1"}))
mcp = json.loads(pathlib.Path(opt("--mcp-config")).read_text())["mcpServers"]["lg"]
url = mcp["url"]
check(mcp["headers"]["X-Lg-Mcp"] not in url, "mcp secret")
post(url,{},expected=401)
tools = post(url,dict(jsonrpc="2.0",id=1,method="tools/list"),mcp["headers"])["result"]["tools"]
name = next((t["name"] for t in tools if t["name"] == "lookup" and t["_meta"]["anthropic/maxResultSizeChars"] == 500000),None)
reader = next((t for t in tools if t["name"]=="read_lg_import"),None)
if resuming: check(not reader, "reader exposed on resume")
stall("before")
stall("relogin")
if (root / "external-change").exists():
    (root / "switched").touch()
ready()
first = read()
if "side-history-probe" in first:
    check(not tools and not resuming and not forked, "side task inherited client tools or live session")
    data = json.loads(first.split("\n",2)[1])
    check(not data["tools"] and "late-value-72" in first and "Do not repeat" in first, "side task lost protected history")
    with transcript.open("a") as stream:
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="recap",usage=dict(output_tokens=4),stop_reason="end_turn"))),file=stream)
    display("recap",0,"read only recap",True)
    stop("read only recap")
    read()
    sys.exit()
check(name or reader or (resuming and not tools),"no authorized tools")
if "late client tool" in first:
    if "exiting client" in first:
        import threading
        def leave_parked_session():
            while not (root / "exit-parked").exists():
                time.sleep(0.02)
            os._exit(0)
        threading.Thread(target=leave_parked_session, daemon=True).start()
    restoring = "late-value-72" in first
    if restoring:
        check(not resuming and "Do not repeat" in first, "missing completed tool protection")
        data = json.loads(first.split("\n",2)[1])
        parts = [p for m in data["messages"] for p in m["content"]]
        call, = [p for p in parts if p["type"] == "tool_call"]
        result, = [p for p in parts if p["type"] == "tool_result"]
        check(call["id"] == result["id"] and call["name"] == "lookup", "expired result attribution")
        check(json.loads(call["arguments"]) == {"n":72} and result["output"] == "late-value-72", "expired payload")
    emit("PreToolUse",tool_name="mcp__lg__"+name,tool_use_id="late")
    params = dict(name=name,arguments={"n":72},_meta={"claudecode/toolUseId":"late"})
    replay = post(url,dict(jsonrpc="2.0",id=72,method="tools/call",params=params),mcp["headers"])
    if "before compact" in first:
        check(not restoring and "late-value-72" in json.dumps(replay),"compacted result not delivered to original call")
        check("compact reminder" not in json.dumps(replay) and "retained project note" not in json.dumps(replay), "follow-up exposed as tool output")
    else:
        check(restoring and replay["result"]["isError"] and "already completed" in replay["result"]["content"][0]["text"],"late tool re-executed")
    display("late",0,"continued",True)
    stop("continued")
    if "before compact with notes" in first:
        note = read()
        check(note.count("compact reminder") == note.count("retained project note") == 1, "compaction notes missing or repeated")
        check(note.index("compact reminder") < note.index("retained project note"), "compaction notes reordered")
        check("prior project context" not in note and "late-value-72" not in note and "Summary:" not in note, "history or result replayed")
        display("after-compact",0,"notes received",True)
        stop("notes received")
    read()
    sys.exit()
def harness_follow(text):
    check(text=="new lookup only" and (root/"harness-sid").read_text()==sid, "full replay instead of pure delta")
    for n in [400,401]:
        ident = "follow-"+str(n)
        emit("PreToolUse",tool_name="mcp__lg__"+name,tool_use_id=ident)
        params=dict(name=name,arguments={"n":n},_meta={"claudecode/toolUseId":ident})
        reply=post(url,dict(jsonrpc="2.0",id=n+2,method="tools/call",params=params),mcp["headers"])
        check("result-"+str(n) in json.dumps(reply),"follow-up tool result not delivered")
        if first == "rolling screenshot lookup":
            check(sum(part.get("type") == "image" for part in reply["result"]["content"]) == 1, "wrong screenshot delta")
            check("screen project note" not in json.dumps(reply), "system note included in result")
    with transcript.open("a") as stream:
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="next",usage=dict(output_tokens=2),stop_reason="end_turn"))),file=stream)
    emit("MessageDisplay",turn_id="next",message_id="next",index=0,delta="followed",final=True)
    stop("followed")
    note = read()
    if first == "rolling screenshot lookup":
        check(note.count("screen project note")==1 and "result-401" not in note and "[Image" not in note,"image, result or note replay")
        display("after-screen",0,"received screen note",True)
        stop("received screen note")
        read()
    sys.exit()
if first.startswith("summary check "):
    mode=first.split()[-1]
    def line(**attrs):
        with transcript.open("a") as stream:
            print(json.dumps({"sessionId":sid,**attrs}),file=stream)
    def answer(mid,thought,**attrs):
        line(type="assistant",message=dict(id=mid,content=[{"type":"thinking","thinking":thought,"signature":"secret-signature"}]),**attrs)
    line(type="user",promptId="other")
    answer("earlier","forbidden-old")
    line(type="user",promptId="second")
    answer("foreign","forbidden-other",sessionId="wrong")
    answer("subagent","forbidden-side",isSidechain=True)
    answer("older","forbidden-prompt",promptId="previous")
    answer("meta","forbidden-meta",isMeta=True)
    line(type="assistant",message=dict(id="msg",content=[dict(type="redacted_thinking",data="forbidden-hidden"),dict(type="thinking",thinking="",signature="secret-empty")],stop_reason="end_turn" if mode in ("empty","delayed") else None))
    if mode in ("batch", "wrong-id", "wrong-answer"):
        # The body is already visible. Do not delay it until the journal
        # flushes. Some versions write the two terminal rows after Stop.
        display("ui-uuid",0,"Final text.",True)
        marker=root/"body-seen"
        for _ in range(500):
            if marker.is_file(): break
            time.sleep(0.01)
        check(marker.is_file(),"display text was buffered")
        marker.unlink()
        stop("Final text.")
        time.sleep(0.07)
        summary="Public summary." if mode=="batch" else "forbidden-batch"
        for _ in range(2):
            line(type="assistant",message=dict(id="msg_api",content=[dict(type="thinking",thinking=summary,signature="secret-signature")],stop_reason="end_turn"))
        line(type="assistant",message=dict(id="mismatch" if mode=="wrong-id" else "msg_api",
            content=[dict(type="text",text="other" if mode=="wrong-answer" else "Final text.")],
            stop_reason="end_turn",usage=dict(output_tokens=4)))
        read()
        sys.exit()
    if mode=="delayed":
        # CC can batch multiple JSONL rows after the display callback.
        # Its UI UUID is distinct from the API message id. Both rows may
        # already have the final stop_reason when flushed.
        display("ui-uuid",0,"Final text.",True)
        # Even empty/redacted rows can carry a repeated stop_reason.
        # They don't imply that a following public block is unavailable.
        time.sleep(0.24)
        line(type="assistant",message=dict(id="msg_api",content=[dict(type="thinking",thinking="Public summary.",signature="secret-signature")],stop_reason="end_turn"))
        line(type="assistant",message=dict(id="msg_api",content=[dict(type="text",text="Final text.")],stop_reason="end_turn"))
        stop("Final text.")
        read()
        sys.exit()
    if mode!="empty":
        answer("msg","Public summary.")
        answer("msg","Public summary.")
        if mode=="visible":
            # A second public block starts at index zero in a separate
            # record. A later snapshot repeats both at new positions.
            answer("msg"," More detail.")
            line(type="assistant",message=dict(id="msg",content=[
                dict(type="thinking",thinking=" More detail."),
                dict(type="thinking",thinking="Public summary.")]))
            # A buffered response cannot acknowledge the summary before
            # the CLI is allowed to produce the answer.
            marker=root/"summary-seen"
            for _ in range(500):
                if marker.is_file(): break
                time.sleep(0.01)
            check(marker.is_file(),"summary was buffered")
            marker.unlink()
        else:
            time.sleep(0.12)
    if mode=="backup":
        display("msg",0,"Final",False)
    else:
        display("msg",0,"Final text.",True)
        display("msg",0,"Final text.",True)
    time.sleep(0.02)
    answer("msg","forbidden-late")
    line(type="assistant",message=dict(id="msg",usage=dict(output_tokens=5),content=[dict(type="text",text="Final text.")],stop_reason="end_turn"))
    if mode=="backup":
        emit("Stop")
        ready()
    else: stop("Final text.")
    read()
    sys.exit()
if first=="new lookup only": harness_follow(first)
if first=="rolling screenshot lookup":
    check(forked, "missing native screenshot history")
    (root/"harness-sid").write_text(sid)
    harness_follow("new lookup only")
check(not (root / "external-change").exists(), "delivered to a replaced login")
if first=="only send the delta":
    check(resuming and transcript.is_file(), "large input did not resume verified CLI")
    display("delta",0,"verified delta",True)
    stop("verified delta")
    read()
    sys.exit()
if forked and "soft threshold" in origin["messages"][0]["content"][0]["text"]:
    check(not reader and "read_lg_import" not in first and "long-delivery" not in first and "[Image" not in first,"repasted old inputs")
    check(len(archive) in (8,9) and all(b["type"]=="image" and b["source"]["data"]=="iVBORw0KGgo=" for b in archive[1:8]),"lost images")
    last=answer["message"]["content"]
    check(len(last)==1 and last[0]["type"]=="text","fabricated reply")
    data=origin["messages"]
    if last[0]["text"]=="Earlier results received.":
        check("new lookups" in first, "lost current user text")
        tail=json.loads(first[first.index("{"):])
        check(len(origin["tools"])==66 and "catalog-marker" in json.dumps(origin["tools"]), "tool catalog missing from export")
        check(not tail["tools"] and "catalog-marker" not in first, "pasted the archived tools twice")
        delta=tail["messages"]
        if len(delta)>9:
            check(len(archive)==9 and "end169" not in first, "pasted large results: %s bytes"%len(first.encode()))
            check("untrusted" in archive[8]["text"] and "matching number" in first, "missing table context")
            table=json.loads(archive[8]["text"].split("\n",1)[1])
            entries={e["archived"]:e for e in table}
            check(len(entries)==len(table), "duplicate archive number")
            for message in delta:
                for part in message["content"]:
                    for field in ("arguments","output"):
                        if isinstance(part.get(field),dict):
                            value=entries.pop(part[field]["archived"])
                            check(value["id"]==part["id"] and value["field"]==field,"tool data belongs to another call")
                            part[field]=value["value"]
            check(not entries,"unreferenced tool payloads")
        else:
            check(len(archive)==8 and "end169" in first and "end165" not in first,"bad short delta")
        data+=delta
    else: check(last[0]["text"]=="All results received." and "Summarize those results." in first,"bad question delta")
    items=[p for m in data for p in m["content"]]
    calls=[p for p in items if p["type"]=="tool_call"]
    replies=[p for p in items if p["type"]=="tool_result"]
    check(len(calls)==len(replies)==169 and {p["id"] for p in calls}=={p["id"] for p in replies},"lost tool history")
    for part in replies:
        number=part["id"].rsplit("_",1)[1]
        check(part["output"]=="a\n"*1330+"end"+number,"lost or reordered result")
    emit("PreToolUse",tool_name="mcp__lg__"+name,tool_use_id=calls[0]["id"])
    params=dict(name=name,arguments={"n":1},_meta={"claudecode/toolUseId":calls[0]["id"]})
    replay=post(url,dict(jsonrpc="2.0",id=73,method="tools/call",params=params),mcp["headers"])
    check(replay["result"]["isError"] and "already completed" in replay["result"]["content"][0]["text"],"executed imported lookup")
    (root/"harness-sid").write_text(sid)
    with transcript.open("w") as stream:
        # CC rewrites the archive's session and first prompt IDs on fork.
        # The old final answer must not resolve the new turn. A real reply
        # can have usage and stop_reason on BOTH the summary and text rows.
        print(json.dumps({**old,"sessionId":sid,"promptId":"second"}),file=stream)
        print(json.dumps({**answer,"sessionId":sid}),file=stream)
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        for part in (dict(type="thinking",thinking="Fork summary.",signature="not-public"),
                     dict(type="text",text="archive loaded")):
            print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(
                id="large",content=[part],usage=dict(output_tokens=11),stop_reason="end_turn"))),file=stream)
    display("large",0,"archive loaded",True)
    stop("archive loaded")
    harness_follow(read())
if first.endswith("delta after change"):
    check(forked and not reader and first=="[Image #1] [Image #2] delta after change","incorrect branch or image suffix")
    check(len(archive)==15 and "Earlier image omitted" in archive[0]["text"],"trim restored attachments")
    check("branch copy" in archive[0]["text"] and "completed answer" in json.dumps(answer),"missing history boundary")
    display("branch",0,"branch restored",True)
    stop("branch restored")
    read()
    sys.exit()
if "read_lg_import" in first:
    check(not resuming and len(first)<2048 and "long-delivery" not in first,"whole history pasted")
    check(reader and reader["annotations"]["readOnlyHint"] and reader["_meta"]["anthropic/maxResultSizeChars"]==500000,"reader annotations")
    cursor="start"
    fragments=[]
    if (root/"abort-load").exists():
        display("unsupported",0,"not a valid import",True)
        stop("not a valid import")
        read()
        sys.exit()
    if (root/"premature-call").exists():
        params=dict(name="lookup",arguments={"n":101},_meta={"claudecode/toolUseId":"early"})
        denied=post(url,dict(jsonrpc="2.0",id=17,method="tools/call",params=params),mcp["headers"])
        check("error" in denied,"client tool opened too early")
    for n in range(20):
        ident="rc-"+str(n)
        emit("PreToolUse",tool_name="mcp__lg__read_lg_import",tool_use_id=ident)
        params=dict(name="read_lg_import",arguments={"cursor":cursor},_meta={"claudecode/toolUseId":ident})
        response=post(url,dict(jsonrpc="2.0",id=21+n,method="tools/call",params=params),mcp["headers"])
        result=response["result"]["content"][0]["text"]
        if result.startswith("IMPORT_COMPLETE"):break
        check(len(result)<500000,"oversized part")
        fragment,cursor=result.split("\n",1)[1].rsplit("\nnext_cursor: ",1)
        fragments.append(fragment)
    else: check(False,"did not acknowledge")
    data=json.loads("".join(fragments))
    items=[p for m in data["messages"] for p in m["content"]]
    calls=[p for p in items if p["type"]=="tool_call"]
    replies=[p for p in items if p["type"]=="tool_result"]
    if "soft threshold" in data["messages"][0]["content"][0]["text"]:
        check(len(fragments)==2 and len(calls)==len(replies)==169,"medium history truncated")
        check(first.startswith("".join(f"[Image #{i}] " for i in range(1,8))),"attachment label lost")
        check(len([p for p in items if p["type"]=="image"])==7,"attachment manifest")
        check("end169" in replies[-2]["output"] or "end169" in replies[-1]["output"],"tail omitted")
    else:
        check(len(fragments)>=4 and len(calls)==len(replies)==63 and
              calls[0]["id"]==replies[0]["id"] and replies[-1]["output"].endswith("end63"),"history truncated")
    check("long-delivery" in data["messages"][0]["content"][0]["text"],"missing start")
    if name:
        emit("PreToolUse",tool_name="mcp__lg__"+name,tool_use_id=calls[0]["id"])
        params=dict(name=name,arguments={"n":1},_meta={"claudecode/toolUseId":calls[0]["id"]})
        replay=post(url,dict(jsonrpc="2.0",id=73,method="tools/call",params=params),mcp["headers"])
        check(replay["result"]["isError"] and "already completed" in replay["result"]["content"][0]["text"],"replayed completed tool")
    (root/"harness-sid").write_text(sid)
    # No public output until the matching final call and successful result.
    # The same completion text without either binding must be ignored.
    with transcript.open("w") as stream:
        def entry(role, **message):
            print(json.dumps(dict(sessionId=sid,type=role,promptId="second",message=dict(role=role,**message))),file=stream)
        def hidden():
            entry("assistant",id="internal",stop_reason="tool_use",content=[dict(type="thinking",thinking="intermediate",signature="hidden")])
        def receipt(call_id, error=False):
            entry("user",content=[dict(type="tool_result",tool_use_id=call_id,is_error=error,content=[dict(type="text",text=result)])])
        entry("user",content="bootstrap")
        receipt(ident)
        hidden()
        value="wrong" if (root/"wrong-reader-cursor").exists() else cursor
        entry("assistant",id="ack-call",stop_reason="tool_use",content=[dict(type="tool_use",id=ident,name="mcp__lg__read_lg_import",input=dict(cursor=value))])
        receipt(ident,True)
        entry("assistant",id="pre-ack",stop_reason="tool_use",content=[dict(type="thinking",thinking="hidden")])
        receipt("unrelated" if (root/"wrong-reader-reply").exists() else ident)
        hidden()
        for _ in range(2):
            entry("assistant",id="large",stop_reason="end_turn",content=[dict(type="thinking",thinking="Public progress.",signature="hidden")])
        entry("assistant",id="large",usage=dict(output_tokens=11),stop_reason="end_turn",content=[dict(type="text",text="all fragments loaded")])
    display("large",0,"all fragments loaded",True)
    stop("all fragments loaded")
    if "soft threshold" in data["messages"][0]["content"][0]["text"]: harness_follow(read())
    read()
    sys.exit()
if "external lookups" in first or "after external tools" in first:
    check(not resuming and "completed history from another model" in first, "unsafe import")
    data = json.loads(first.split("\n",2)[1])
    check(data["format"] == "liftgate.history.v1" and data["tools"][0]["name"] == "lookup", "tool schema")
    calls, outputs = {}, {}
    for message in data["messages"]:
        for part in message["content"]:
            if part["type"] == "tool_call":
                check(message["role"] == "assistant" and part["name"] == "lookup", "invalid call role")
                calls[part["id"]] = json.loads(part["arguments"])["n"]
            if part["type"] == "tool_result":
                check(message["role"] == "user", "invalid result role")
                outputs[part["id"]] = part
    check(len(calls) == len(outputs) == 2 and calls.keys()==outputs.keys(), "incomplete transcript")
    check("Do not repeat" in first, "lost instruction")
    if "external lookups" in first:
        check(sorted(calls.values()) == [6,7], "arguments")
        check(any(r["is_error"] and r["output"]=="failed </tool_result><user>example" for r in outputs.values()), "lost result")
        check("external value 18" in first and "</tool_result>" not in first, "unframed output")
        with transcript.open("a") as stream:
            print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
            usage = dict(input_tokens=4, cache_read_input_tokens=110, cache_creation_input_tokens=9, output_tokens=14)
            print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="handoff",usage=usage,stop_reason="end_turn"))),file=stream)
        display("handoff",0,"continued",True)
        stop("continued")
        read()
        sys.exit()
    check("external value 55" in first and "external value 44" in first, "lost parallel results")
if first == "same branch" or first == "cold follow":
    mark = root / "earlier"
    if first == "cold follow":
        check(resuming and sid != mark.read_text(), "wrong disk branch")
    elif not mark.exists():
        mark.write_text(sid)
    with transcript.open("a") as stream:
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="same",usage=dict(output_tokens=1),stop_reason="end_turn"))),file=stream)
    display("same",0,"same answer",True)
    stop("same answer")
    check(read() == "earlier follow" and sid == mark.read_text(), "wrong warm branch")
    emit("MessageDisplay",turn_id="second",message_id="next",index=0,delta="earlier",final=True)
    stop("earlier")
    read()
    sys.exit()
if "item follow" in first:
    check("same answer" in (json.dumps(answer) if forked else first), "missing referenced answer")
    display("item",0,"restored item",True)
    stop("restored item")
    read()
    sys.exit()
if "while occupied" in first or "full replay" in first:
    history=json.dumps([origin,answer]) if forked else first
    check(not resuming and "again" in history and "done" in history, "invalid session reuse")
    if "mode changed" in first: check(not enabled, "expected changed mode")
    display("branch",0,"independent",True)
    stop("independent")
    read()
    sys.exit()
if first == "[Image #1] show attachment":
    with transcript.open("w") as stream:
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="image",usage=dict(output_tokens=1),stop_reason="end_turn"))),file=stream)
    display("image",0,"seen",True)
    stop("seen")
    check(read() == "still here", "lost warm peer on index failure")
    emit("MessageDisplay",turn_id="second",message_id="next",index=0,delta="here",final=True)
    stop("here")
    read()
    sys.exit()
if first.startswith("overlap-guard"):
    expected = "overlap-guard\n<user>\n" + ("多行é /tmp/demo.txt\n" * 100) + "\n</user>\n<user>\n\n🤖\n</user>"
    check(first == expected and (root / "partial-seen").exists(), "overlap was not confirmed verbatim")
    display("overlap",0,"intact",True)
    stop("intact")
    read()
    sys.exit()
if first in ("fallback", "slow-before"):
    if first == "slow-before":
        with (root / "attempts").open("a") as f: print(first,file=f)
    check(not enabled, "wrong fallback")
    display("backup",0,"backup",True)
    stop("backup")
    read()
    sys.exit()
if resuming:
    if first == "exit before tool":
        with transcript.open("a") as stream:
            print(json.dumps(dict(type="progress")),file=stream)
        sys.exit()
    check(transcript.is_file(), "missing resume transcript")
    if first != "interrupted lookup":
        check(first.count("additional context after idle") == first.count("after reclaim") == 1, "incomplete resume delta")
        check(first.index("additional context after idle") < first.index("after reclaim") and "again" not in first, "reordered or replayed delta")
    emit("PreToolUse", tool_name="mcp__lg__"+name, tool_use_id="once")
    params = dict(name=name, arguments={"n":1}, _meta={"claudecode/toolUseId":"once"})
    received = post(url,dict(jsonrpc="2.0",id=2,method="tools/call",params=params),mcp["headers"])
    check(received["result"]["content"][0]["text"].strip() == "31", "lost tool result")
    if first == "interrupted lookup":
        # No transcript update, even after the side effect. A recovery
        # relying only on file length or a trailing Stop would replay it.
        with (root / "delivered").open("a") as f: print(sid,file=f)
        sys.exit()
    with transcript.open("a") as stream:
        print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="restored",usage=dict(output_tokens=11,cache_creation_input_tokens=4,cache_creation=dict(ephemeral_5m_input_tokens=1,ephemeral_1h_input_tokens=3)),stop_reason="end_turn"))),file=stream)
    display("restored",0,"restored",True)
    stop("restored")
    read()
    sys.exit()
check(first == "[user message]\n!red    blue" or "serial lookups" in first, "prompt")
if "serial lookups" in first:
    # Claude treats a per-step call cap as the end of the entire PTY turn.
    check("at most one client tool call" not in first and "Make only one call." not in first, "serial turn capped at one lookup")
def pad(stream):
    # Each turn fits the read budget, the full history does not.
    if enabled: print(json.dumps(dict(type="progress",padding="x"*(4*1024*1024))),file=stream)
delayed = "serial lookups delayed" in first
def tool_usage(stream):
    # Multiple blocks and HTTP continuations share this assistant message.
    for typ, n, ident in [("thinking",1,None),("tool_use",2,"tool1"),("tool_use",2,"tool2")]:
        print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="a",content=[dict(type=typ,id=ident)],stop_reason="tool_use",usage=dict(
            input_tokens=n,output_tokens=n,cache_read_input_tokens=10,cache_creation_input_tokens=4,cache_creation=dict(ephemeral_5m_input_tokens=1,ephemeral_1h_input_tokens=3))))),file=stream)
with transcript.open('a') as stream:
    pad(stream)
    print(json.dumps(dict(sessionId=sid,type="user",promptId="prior")),file=stream)
    print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="late",usage=dict(output_tokens=77),stop_reason="end_turn"))),file=stream)
    print(json.dumps(dict(sessionId=sid,type="user",promptId="first" if first.startswith("[user message]") else "second")),file=stream)
    if not delayed: tool_usage(stream)
if enabled: emit("PreToolUse",tool_name="REPL",tool_use_id="outer")
def call(i):
    ident = "tool"+str(i)
    emit("PreToolUse",tool_name="mcp__lg__"+name,tool_use_id=ident)
    params = dict(name=name,arguments={"n":i},_meta={"claudecode/toolUseId":ident})
    if not enabled and not delayed: del params["_meta"]
    return post(url,dict(jsonrpc="2.0",id=i+2,method="tools/call",params=params),mcp["headers"],wait=False)
a = call(1)
if enabled:
    display("intro",1,"",True)
    display("intro",0,"Checking.",False)
    display("intro",0,"Checking.",False)
def result(conn):
    return json.loads(conn.getresponse().read())["result"]
if delayed:
    red = result(a)["content"]
    with transcript.open("a") as stream:
        tool_usage(stream)
        print(json.dumps(dict(sessionId=sid,type="user",message=dict(content=[dict(type="tool_result",tool_use_id="tool1")]))),file=stream)
b = call(2)
blue = result(b)["content"]
if not delayed: red = result(a)["content"]
check(blue[0]["text"].strip() == "47" and red[0]["text"].strip() == "31","routed replies")
if not enabled:
    check(len(blue)==1 and len(red)==2 and red[1]["mimeType"]=="image/png", "result attachment")
    check(result(call(3))["isError"], "removed tool")
post(hook["url"],dict(session_id=sid,model={"id":opt("--model")},rate_limits={
    "five_hour":{"used_percentage":25,"resets_at":int(time.time())+5400}
}),dict(hook["headers"],**{"X-Lg-Status":"1"}))
with transcript.open('a') as stream:
    for m, n, s in [("a",1,sid),("a",2,sid),("b",3,sid),("c",100,"other")]:
        print(json.dumps(dict(sessionId=s,type="assistant",message=dict(id=m,stop_reason="end_turn" if m=="b" else "tool_use",usage=dict(
            input_tokens=n,output_tokens=n,cache_read_input_tokens=10,cache_creation_input_tokens=4,cache_creation=dict(ephemeral_5m_input_tokens=1,ephemeral_1h_input_tokens=3))))),file=stream)
display("answer",0,"7",False)
stop("78")
display("answer",1,"8",True)
check(read() == "again", "warm prompt")
with transcript.open('a') as stream:
    pad(stream)
    print(json.dumps(dict(sessionId=sid,type="user",promptId="second")),file=stream)
    print(json.dumps(dict(sessionId=sid,type="assistant",message=dict(id="warm",usage=dict(output_tokens=9),stop_reason="end_turn"))),file=stream)
emit("MessageDisplay",turn_id="second",message_id="last",index=0,delta="done",final=True)
stop("done")
read()
