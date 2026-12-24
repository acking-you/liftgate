//! The files a gateway session starts `omp --mode rpc` with: the bridge extension (`-e <path>`)
//! and the settings overlay (`--config <path>`), both written owner-only under
//! `<state root>/omp/`.
//!
//! Oh My Pi takes the caller's tools natively (`set_host_tools`, `host_tool_call`,
//! `host_tool_result`), so its bridge only replaces the system prompt. It speaks Pi's `/lg_sync`
//! protocol: the same command, token variable and acknowledgement
//! (`liftgate_pi_catalog::PI_RPC_SYNC_COMMAND` and its companions).

/// The bridge extension: `/lg_sync <json>` replaces the session's system prompt, for the process
/// that holds the token only.
pub const LIFTGATE_OMP_RPC_BRIDGE_MJS: &str = r#"// Liftgate's system-prompt bridge for `omp --mode rpc`. Written by the gateway; edits are replaced.
export default function liftgateOmpRpcBridge(omp) {
  const token = process.env.LIFTGATE_PI_SYNC_TOKEN || "";
  let systemPrompt = "";

  omp.registerCommand("lg_sync", {
    description: "Liftgate: replace this session's system prompt",
    async handler(args, ctx) {
      let payload;
      try {
        payload = JSON.parse(args || "");
      } catch {
        return;
      }
      if (!token || !payload || payload.token !== token) return;
      if (typeof payload.systemPrompt === "string") systemPrompt = payload.systemPrompt;
      ctx.ui.notify(JSON.stringify({ liftgate_sync: payload.nonce, ok: true }), "info");
    },
  });

  omp.on("before_agent_start", async () => (systemPrompt ? { systemPrompt } : undefined));
}
"#;

/// The settings a gateway session overrides for its run alone (the user's `config.yml` is never
/// written): a turn is the caller's prompt and nothing more, and a failure comes back at once.
/// No hidden notice for a keyword in the prompt, no retry or other model in place of the one
/// asked for, and no model call nobody asked for (cache warming, compaction while idle). The
/// user's own MCP servers stay out: only a name that none has is allowed, since an empty list
/// allows all.
pub const LIFTGATE_OMP_RPC_CONFIG_YML: &str = r#"# Liftgate's settings for `omp --mode rpc`. Written by the gateway; edits are replaced.
magicKeywords:
  enabled: false
retry:
  enabled: false
  modelFallback: false
providers:
  cacheWarming: "off"
compaction:
  idleEnabled: false
mcp:
  allowedServers: ["liftgate-allows-none"]
"#;
