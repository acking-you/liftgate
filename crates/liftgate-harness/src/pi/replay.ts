  // Pi converts hidden custom messages to ordinary user text before the
  // Responses request. Observe provenance while it still exists, then verify
  // the final wire item. No pattern in user text can opt a message in.
  if (typeof pi.on === "function") {
    let session, branch, pending;
    let step = 0;
    const reset = () => {
      session = branch = pending = undefined;
      step = 0;
    };
    pi.on("session_start", reset);
    pi.on("session_tree", reset);
    pi.on("context_with_system", ({ messages }, ctx) => {
      pending = undefined;
      if (ctx.model?.provider !== "agy" || ctx.model.api !== "openai-responses") return;
      const id = ctx.sessionManager.getSessionId();
      if (!id) return;
      if (session !== id) {
        reset();
        session = id;
      }
      const last = messages.at(-1);
      const prior = messages.at(-2);
      if (last?.role === "custom" && last.display === false &&
          (prior?.role === "user" || prior?.role === "toolResult")) {
        const text = typeof last.content === "string" ? last.content :
          last.content?.length === 1 && last.content[0].type === "text" ? last.content[0].text : undefined;
        // display:false also occurs on persisted custom messages.
        if (text?.trim() && !ctx.sessionManager.getBranch().some(entry =>
            entry.type === "custom_message" && entry.customType === last.customType)) {
          pending = text;
        }
      }
    });
    pi.on("before_provider_request", ({ payload }, ctx) => {
      const text = pending;
      pending = undefined;
      if (!session || session !== ctx.sessionManager.getSessionId() ||
          ctx.model?.provider !== "agy" || ctx.model.api !== "openai-responses" ||
          payload?.store !== false || !Array.isArray(payload.input) || payload.previous_response_id) return;
      const last = payload.input.at(-1);
      const hidden = text !== undefined && last?.role === "user" &&
        last.content?.length === 1 && last.content[0].type === "input_text" && last.content[0].text === text;
      // Ordinary sessions keep their usual cache and restart behavior.
      if (!branch && !hidden) return;
      branch ??= globalThis.crypto.randomUUID().replaceAll("-", "");
      const marker = `v1.${branch}.${++step}.${hidden ? 1 : 0}`;
      return { ...payload, metadata: { ...payload.metadata, liftgate_pi_replay: marker } };
    });
  }
