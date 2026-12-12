// Loaded from the assistant's temporary home by Pi and Oh My Pi. They share
// registerTool but not a common native MCP transport in headless mode.
export default async function assistant(pi) {
  pi.registerProvider("agy", JSON.parse(process.env.LG_ASSISTANT_PROVIDER));
  let sequence = 0;
  async function request(method, params, signal) {
    const notification = method.startsWith("notifications/");
    const reply = await fetch(process.env.LG_ASSISTANT_MCP, {
      method: "POST",
      headers: {
        Authorization: "Bearer " + process.env.LG_ASSISTANT_RELAY,
        "Content-Type": "application/json",
        Accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: notification ? undefined : ++sequence, method, params }),
      signal: signal ?? AbortSignal.timeout(10000),
    });
    if (!reply.ok) throw new Error("Liftgate MCP " + reply.status);
    if (notification) return;
    const body = await reply.json();
    if (body.error) throw new Error(body.error.message);
    return body.result;
  }

  await request("initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "liftgate-assistant", version: "1" },
  });
  await request("notifications/initialized", {});
  const { tools } = await request("tools/list", {});
  for (const tool of tools) {
    pi.registerTool({
      name: "lg_" + tool.name,
      label: tool.title,
      description: tool.description,
      parameters: tool.inputSchema,
      async execute(_id, args, signal) {
        const result = await request("tools/call", { name: tool.name, arguments: args }, signal);
        if (result.isError) throw new Error(result.content[0]?.text ?? "Liftgate operation failed");
        return { content: result.content, details: {} };
      },
    });
  }
}
