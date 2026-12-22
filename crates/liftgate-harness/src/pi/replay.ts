  // Pi converts hidden custom messages to ordinary user text before the
  // Responses request. Observe provenance while it still exists, then verify
  // the final wire items. No pattern in user text can opt a message in.
  if (typeof pi.on === "function") {
    const MAX_HIDDEN = 4; // The same limit as in liftgate-pi-replay.
    let session, branch, seen;
    let step = 0;
    const reset = () => {
      session = branch = seen = undefined;
      step = 0;
    };
    const ANY = Symbol("any user item");
    const soleText = (content, type) => typeof content === "string" ? content :
      content?.length === 1 && content[0].type === type ? content[0].text : undefined;
    pi.on("session_start", reset);
    pi.on("session_tree", reset);
    // With `-e` this handler runs before those of other extensions. Pi never
    // saves what they return here, so anything they add lasts for one request.
    // Record how the saved conversation ends to find such items later.
    pi.on("context_with_system", ({ messages }, ctx) => {
      seen = undefined;
      if (ctx.model?.provider !== "agy" || ctx.model.api !== "openai-responses") return;
      const id = ctx.sessionManager.getSessionId();
      if (!id) return;
      if (session !== id) {
        reset();
        session = id;
      }
      // display:false also occurs on persisted custom messages.
      const isHidden = message => message?.role === "custom" && message.display === false &&
        !ctx.sessionManager.getBranch().some(entry =>
          entry.type === "custom_message" && entry.customType === message.customType);
      let end = messages.length;
      while (isHidden(messages[end - 1])) end--;
      // What was sent since the last reply. Pi leaves out failed replies, so a
      // prompt that was sent again directly follows itself.
      const sent = [];
      let index = end - 1;
      for (; index >= 0; index--) {
        const { role, content, stopReason, excludeFromContext } = messages[index];
        if (stopReason === "error" || stopReason === "aborted" || excludeFromContext) continue;
        if (role === "system" || role === "assistant" || role === "toolResult") break;
        // Pi words command output and summaries itself.
        sent.unshift(role === "user" || role === "custom" ? soleText(content, "text") : ANY);
      }
      if (sent.length === 0 && messages[index]?.role !== "toolResult") return;
      seen = { sent, hidden: messages.slice(end).map(({ content }) => soleText(content, "text")) };
    });
    // Other extensions can also insert, cut or rewrite items anywhere else, so
    // totals prove nothing. The new items follow the last saved message. Find
    // it from the end, where a prompt that was sent twice matches itself.
    const hiddenItems = (input, { sent, hidden }) => {
      const textAt = index => input[index]?.role === "user" ?
        soleText(input[index].content, "input_text") : null;
      const matches = (start, texts) => texts.every((text, offset) => text === ANY ?
        input[start + offset]?.role === "user" : textAt(start + offset) === text);
      const isText = text => text?.trim();
      for (let count = hidden.length; count <= MAX_HIDDEN; count++) {
        const start = input.length - count;
        if (sent.length > 0 ? textAt(start - 1) !== sent.at(-1) :
            !input[start - 1]?.type?.endsWith("_call_output")) continue;
        const tail = input.slice(start).map((_, offset) => textAt(start + offset));
        if (tail.reduce((next, text) => text === hidden[next] ? next + 1 : next, 0) < hidden.length) continue;
        // Everything sent since the last reply must still be there. Otherwise
        // an older copy of the prompt could stand in for a rewritten one.
        if (matches(start - sent.length, sent) && tail.every(isText)) return count;
        break;
      }
      // This extension saw these items itself, so their own text can identify
      // them unless the user typed the same.
      return hidden.length <= MAX_HIDDEN &&
        hidden.every(text => isText(text) && !sent.includes(text)) &&
        matches(input.length - hidden.length, hidden) ? hidden.length : 0;
    };
    pi.on("before_provider_request", ({ payload }, ctx) => {
      const context = seen;
      seen = undefined;
      if (!session || session !== ctx.sessionManager.getSessionId() ||
          ctx.model?.provider !== "agy" || ctx.model.api !== "openai-responses" ||
          payload?.store !== false || !Array.isArray(payload.input) || payload.previous_response_id) return;
      const hidden = context ? hiddenItems(payload.input, context) : 0;
      // Ordinary sessions keep their usual cache and restart behavior.
      if (!branch && !hidden) return;
      branch ??= globalThis.crypto.randomUUID().replaceAll("-", "");
      const marker = `v1.${branch}.${++step}.${hidden}`;
      return { ...payload, metadata: { ...payload.metadata, liftgate_pi_replay: marker } };
    });
  }
