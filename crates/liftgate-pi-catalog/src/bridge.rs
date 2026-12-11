//! The extension Liftgate loads into `pi --mode rpc` (`-e <path>`) to hand Pi the caller's tools
//! and system prompt, and the records it exchanges with the gateway.

/// The title of the `extension_ui_request` (`method: "input"`) through which the bridge suspends
/// a tool call: its `placeholder` is the call as JSON (`callId`, `name`, `arguments`), and the
/// gateway answers with `extension_ui_response` once the caller ran the tool.
pub const PI_RPC_TOOL_CALL_UI_TITLE: &str = "__liftgate_tool_call__";

/// The command the bridge registers: `/lg_sync <json>` replaces the session's system prompt and
/// tools. Only the gateway that started the process knows the token it requires.
pub const PI_RPC_SYNC_COMMAND: &str = "lg_sync";

/// The environment variable carrying the token `/lg_sync` requires.
pub const PI_RPC_SYNC_TOKEN_ENV: &str = "LIFTGATE_PI_SYNC_TOKEN";

/// The key of the bridge's acknowledgement: a `notify` extension UI request whose `message` is
/// `{"liftgate_sync": <nonce>, "ok": bool, "error"?: string}`, sent before the `prompt`
/// response of the `/lg_sync` it answers.
pub const PI_RPC_SYNC_ACK_KEY: &str = "liftgate_sync";

/// The bridge extension, written owner-only under the state root and loaded with `-e`.
///
/// - Registers the caller's tools as Pi tools (their JSON Schema as parameters). Running one asks
///   `ctx.ui.input(PI_RPC_TOOL_CALL_UI_TITLE, <call>)`, which in RPC mode waits for the gateway's
///   `extension_ui_response` carrying `{ output, is_error, images }`.
/// - `/lg_sync {token, nonce, systemPrompt?, tools?}` replaces the system prompt (returned from
///   `before_agent_start`) and the active tools, then acknowledges `nonce`. A wrong token changes
///   nothing and acknowledges nothing.
pub const LIFTGATE_PI_RPC_BRIDGE_MJS: &str = r#"// Liftgate's tool bridge for `pi --mode rpc`. Written by the gateway; edits are replaced.
export default function liftgatePiRpcBridge(pi) {
  const token = process.env.LIFTGATE_PI_SYNC_TOKEN || "";
  let systemOverride = "";

  const textBlock = (text) => ({ type: "text", text });

  const registerSpec = (spec) => {
    if (!spec || typeof spec.name !== "string" || !spec.name) return;
    const schema =
      spec.input_schema && typeof spec.input_schema === "object"
        ? spec.input_schema
        : { type: "object", properties: {} };
    pi.registerTool({
      name: spec.name,
      label: spec.name,
      description: typeof spec.description === "string" ? spec.description : "",
      parameters: schema,
      async execute(toolCallId, params, signal, _onUpdate, ctx) {
        if (signal?.aborted) {
          return { content: [textBlock("Tool execution aborted")], details: {}, isError: true };
        }
        const call = JSON.stringify({ callId: toolCallId, name: spec.name, arguments: params ?? {} });
        const raw = await ctx.ui.input("__liftgate_tool_call__", call, { signal });
        if (raw === undefined) {
          return { content: [textBlock("Tool execution cancelled")], details: {}, isError: true };
        }
        let reply;
        try {
          reply = JSON.parse(raw);
        } catch {
          reply = { output: String(raw), is_error: false, images: [] };
        }
        const images = Array.isArray(reply.images) ? reply.images : [];
        const content = [];
        if (typeof reply.output === "string" && (reply.output.length > 0 || images.length === 0)) {
          content.push(textBlock(reply.output));
        }
        for (const image of images) {
          if (image && typeof image.data === "string" && typeof image.media_type === "string") {
            content.push({ type: "image", data: image.data, mimeType: image.media_type });
          }
        }
        if (content.length === 0) content.push(textBlock(""));
        return { content, details: {}, isError: Boolean(reply.is_error) };
      },
    });
  };

  const applyTools = (specs) => {
    for (const spec of specs) registerSpec(spec);
    pi.setActiveTools(
      specs.map((spec) => spec?.name).filter((name) => typeof name === "string" && name.length > 0),
    );
  };

  pi.registerCommand("lg_sync", {
    description: "Liftgate: replace this session's system prompt and tools",
    async handler(args, ctx) {
      let payload;
      try {
        payload = JSON.parse(args || "");
      } catch {
        return;
      }
      if (!token || !payload || payload.token !== token) return;
      const ack = (ok, error) =>
        ctx.ui.notify(JSON.stringify({ liftgate_sync: payload.nonce, ok, error }), ok ? "info" : "error");
      try {
        if (typeof payload.systemPrompt === "string") systemOverride = payload.systemPrompt;
        if (Array.isArray(payload.tools)) applyTools(payload.tools);
        ack(true);
      } catch (err) {
        ack(false, String((err && err.message) || err));
      }
    },
  });

  pi.on("before_agent_start", async () =>
    systemOverride.length > 0 ? { systemPrompt: systemOverride } : undefined,
  );

  // Every model call is the caller's: no idle prompt-cache refreshes, which nobody would count
  // and which would go on after a caller left a turn waiting on its tools.
  pi.on("cache_warming_decision", () => ({ action: "stop" }));
}
"#;
