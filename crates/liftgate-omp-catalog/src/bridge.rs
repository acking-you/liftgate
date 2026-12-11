//! The lightweight extension Liftgate loads into `omp --mode rpc` (`-e <path>`).
//!
//! Unlike `pi --mode rpc`, Oh My Pi has native RPC host tools (`set_host_tools`, `host_tool_call`,
//! `host_tool_result`), so tools need no UI dialog workaround. This extension only:
//! 1. Registers `/lg_sync` (token-gated) to replace the session's system prompt dynamically via
//!    `before_agent_start`.
//! 2. Stops idle prompt-cache warming timers (`cache_warming_decision`), so every upstream call is
//!    one the caller initiated.

/// The command the bridge registers: `/lg_sync <json>` replaces the session's system prompt. Only
/// the gateway process that spawned `omp --mode rpc` knows the token it requires.
pub const OMP_RPC_SYNC_COMMAND: &str = "lg_sync";

/// The environment variable carrying the token `/lg_sync` requires.
pub const OMP_RPC_SYNC_TOKEN_ENV: &str = "LIFTGATE_OMP_SYNC_TOKEN";

/// The key of the bridge's acknowledgement: a `notify` extension UI request whose `message` is
/// `{"liftgate_omp_sync": <nonce>, "ok": bool, "error"?: string}`, sent before `omp` answers the
/// `/lg_sync` prompt command.
pub const OMP_RPC_SYNC_ACK_KEY: &str = "liftgate_omp_sync";

/// The bridge extension, written owner-only under `<state root>/omp/liftgate-bridge.mjs` and
/// loaded with `-e`.
pub const LIFTGATE_OMP_RPC_BRIDGE_MJS: &str = r#"// Liftgate's system-prompt bridge for `omp --mode rpc`. Written by the gateway; edits are replaced.
export default function liftgateOmpRpcBridge(omp) {
  const token = process.env.LIFTGATE_OMP_SYNC_TOKEN || "";
  let systemOverride = "";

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
      const ack = (ok, error) =>
        ctx.ui.notify(JSON.stringify({ liftgate_omp_sync: payload.nonce, ok, error }), ok ? "info" : "error");
      try {
        if (typeof payload.systemPrompt === "string") systemOverride = payload.systemPrompt;
        ack(true);
      } catch (err) {
        ack(false, String((err && err.message) || err));
      }
    },
  });

  omp.on("before_agent_start", async () =>
    systemOverride.length > 0 ? { systemPrompt: systemOverride } : undefined,
  );

  // Every model call is the caller's: disable idle prompt-cache warming timers.
  omp.on("cache_warming_decision", () => ({ action: "stop" }));
}
"#;
