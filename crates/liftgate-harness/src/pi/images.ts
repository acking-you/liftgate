// Pi can dispatch the first prompt before MCP discovery finishes. Some OMP
// versions lack registerMcpServer entirely. Await discovery and expose the
// same image schema and result through their common extension API.
async function registerLiftgateImages(pi, server) {
  const { execFile } = await import("node:child_process");

  function request(method, params, signal) {
    return new Promise((resolve, reject) => {
      const child = execFile(server.command, server.args, {
        signal,
        timeout: method === "tools/list" ? 7000 : 1800000,
        maxBuffer: 96 * 1024 * 1024,
        windowsHide: true,
      }, (error, stdout) => {
        if (error) return reject(new Error("Liftgate image request interrupted"));
        try {
          const response = JSON.parse(stdout);
          if (response.error) throw new Error(response.error.message);
          resolve(response.result);
        } catch (cause) {
          reject(cause);
        }
      });
      child.stdin.on("error", reject);
      child.stdin.end(JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) + "\n");
    });
  }

  const catalog = await request("tools/list", {}, undefined).catch(() => null);
  const tool = catalog?.tools?.find(t => t.name === "liftgate_generate_image");
  if (!tool) return;
  pi.registerTool({
    name: tool.name,
    label: tool.title,
    // OMP hides discoverable tools when eval is disabled. Keep this one callable directly.
    loadMode: "essential",
    strict: false,
    description: tool.description,
    parameters: tool.inputSchema,
    async execute(_id, args, signal) {
      const result = await request("tools/call", { name: tool.name, arguments: args }, signal);
      if (result.isError) throw new Error(result.content[0]?.text ?? "Image generation failed");
      return { content: result.content, details: {} };
    },
  });
}
