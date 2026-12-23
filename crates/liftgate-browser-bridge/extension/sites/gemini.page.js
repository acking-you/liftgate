// What is done and read on a page of gemini.google.com, in one step each. It runs beside the page's
// own scripts, in a world of its own.
{
  const one = (selector, at = document) => at.querySelector(selector);
  const all = (selector, at = document) => [...at.querySelectorAll(selector)];
  const words = (element) => element?.textContent.replace(/\s+/g, " ").trim() ?? "";
  const editor = () => one("rich-textarea .ql-editor");
  const modes = () => all("gem-menu-item[data-mode-id]");
  const levels = () => all("gem-menu-item:not([data-mode-id]):not([value])");
  const titled = (items, title) =>
    items.find((item) => [".sublabel", ".label"].some((part) => words(one(part, item)).toLowerCase() === title));

  // ---- an answer as Markdown: the page shows it rendered

  const inline = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return node.data;
    if (node.nodeType !== Node.ELEMENT_NODE) return "";
    const inner = [...node.childNodes].map(inline).join("");
    switch (node.localName) {
      case "br": return "\n";
      case "code": return `\`${node.textContent}\``;
      case "b": case "strong": return inner.trim() ? `**${inner}**` : inner;
      case "i": case "em": return inner.trim() ? `*${inner}*` : inner;
      case "a": return node.href && inner.trim() !== node.href ? `[${inner}](${node.href})` : inner;
      case "button": case "mat-icon": case "source-footnote": case "sources-carousel-inline": return "";
      default: return node.dataset.math ? `$${node.dataset.math}$` : inner;
    }
  };
  const indent = (text, by) => text.replace(/\n(?=[^\n])/g, `\n${by}`);
  const list = (element, mark) =>
    [...element.children].map((item, at) => {
      const own = mark(at);
      return own + indent(flow(item), " ".repeat(own.length));
    }).join("\n");
  const row = (element) => `| ${[...element.cells].map((cell) => inline(cell).trim().replaceAll("|", "\\|").replaceAll("\n", " ")).join(" | ")} |`;
  const block = (element) => {
    const code = one("code-block pre, pre", element) ?? (element.localName === "pre" ? element : null);
    if (code && !/^(ul|ol|blockquote)$/.test(element.localName)) {
      const language = words(one(".code-block-decoration span", element)).toLowerCase();
      const text = code.textContent.replace(/\n$/, "");
      const fence = text.includes("```") ? "````" : "```";
      return `${fence}${/^[\w+#-]+$/.test(language) ? language : ""}\n${text}\n${fence}`;
    }
    const table = element.localName === "table" ? element : one("table", element);
    if (table) {
      const [head, ...rows] = table.rows;
      return head ? [row(head), `|${" --- |".repeat(head.cells.length)}`, ...rows.map(row)].join("\n") : "";
    }
    const heading = /^h([1-6])$/.exec(element.localName);
    if (heading) return `${"#".repeat(Number(heading[1]))} ${inline(element).trim()}`;
    switch (element.localName) {
      case "ul": return list(element, () => "- ");
      case "ol": return list(element, (at) => `${(element.start || 1) + at}. `);
      case "blockquote": return flow(element).replace(/^/gm, "> ");
      case "hr": return "---";
      default: return inline(element).trim();
    }
  };
  const BLOCKS = /^(p|ul|ol|pre|blockquote|h[1-6]|hr|table|code-block|response-element|div)$/;
  /** Blocks of an element, or its text when it has none. */
  const flow = (element) => {
    const parts = [];
    let text = "";
    for (const node of element.childNodes) {
      if (node.nodeType === Node.ELEMENT_NODE && BLOCKS.test(node.localName)) {
        if (text.trim()) parts.push(text.trim());
        text = "";
        parts.push(block(node));
      } else {
        text += inline(node);
      }
    }
    if (text.trim()) parts.push(text.trim());
    return parts.filter(Boolean).join(/^(ul|ol|li)$/.test(element.localName) ? "\n" : "\n\n");
  };

  /** The JSON object `text` begins with. */
  const object = (text) => {
    let depth = 0;
    let quoted = false;
    for (let at = 0; at < text.length; at += 1) {
      const char = text[at];
      if (quoted) {
        if (char === "\\") at += 1;
        else if (char === '"') quoted = false;
      } else if (char === '"') quoted = true;
      else if (char === "{") depth += 1;
      else if (char === "}" && (depth -= 1) === 0) return JSON.parse(text.slice(0, at + 1));
    }
    return null;
  };

  globalThis.liftgate = {
    /** Where the page is and whether it can take a message. */
    state: () => ({
      path: location.pathname,
      // The button names the model once the app behind the page works.
      ready: Boolean(editor() && words(one("[data-test-id=logo-pill-label-container]"))),
      signedOut: Boolean(one("a[href*='accounts.google.com/ServiceLogin'], a[href*='accounts.google.com/AccountChooser']")) || location.hostname !== "gemini.google.com",
      answers: all("model-response").length,
      temporary: Boolean(one(".is-temporary-chat")),
      mode: words(one("[data-test-id=logo-pill-label-container]")),
    }),

    newChat: () => one("a[href='/app'][aria-label]")?.click(),
    temporaryChat: () => one("temp-chat-button button")?.click(),

    /** The model menu: its models, and its thinking levels once they are unfolded. */
    menu: () => ({
      models: modes().map((item) => ({ name: words(one(".sublabel", item)) || words(one(".label", item)), about: words(one(".label", item)), chosen: item.ariaChecked === "true" })),
      levels: levels().map((item) => ({ name: words(one(".label", item)), chosen: item.ariaChecked === "true" })),
    }),
    showMenu(shown) {
      if (shown !== modes().length > 0) one("[data-test-id=bard-mode-menu-button]")?.click();
    },
    unfoldLevels: () => one("gem-menu-item[value=thinking_level]")?.click(),
    chooseModel: (name) => titled(modes(), name)?.click(),
    chooseLevel: (name) => titled(levels(), name)?.click(),

    write(text) {
      const box = editor();
      box.replaceChildren(...text.split("\n").map((line) => {
        const paragraph = document.createElement("p");
        paragraph.append(line || document.createElement("br"));
        return paragraph;
      }));
      box.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
    },
    /** Presses the button, if it is there yet. */
    send() {
      const button = one(".send-button.submit button");
      button?.click();
      return Boolean(button);
    },
    /** Whether the page has taken the message. */
    sent: () => !words(editor()) || Boolean(one(".send-button.stop")),
    stop: () => one(".send-button.stop button")?.click(),

    /** The last answer as far as it is there. A later one may still change its last block. */
    answer() {
      const answers = all("model-response");
      const last = answers.at(-1);
      return {
        path: location.pathname,
        answers: answers.length,
        blocks: last ? all("message-content .markdown", last).flatMap((content) => [...content.children].map(block)).filter(Boolean) : [],
        busy: Boolean(one(".send-button.stop")),
        /** Differs whenever something moves, also while the model only thinks. */
        sign: `${answers.length} ${last?.textContent.length} ${Boolean(one(".send-button.stop"))}`,
        // The page puts a message it could not send back where it was written.
        returned: Boolean(words(editor())),
        notice: words(one("snack-bar-container, simple-snack-bar, .response-error, [data-test-id*=error]")),
      };
    },

    /** The next step to delete the chat at `path`, and whether it is gone. No other chat is touched. */
    remove(path) {
      if (location.pathname !== path) return true;
      const confirm = all("[role=dialog] button").find((button) => words(button) === "Delete");
      const choose = one("gem-menu-item[value=delete]");
      (confirm ?? choose ?? one("conversation-actions-icon button"))?.click();
      return false;
    },

    /**
     * The limits the usage page was sent with, and nothing else of it. They are JSON in a string of
     * one of its scripts, beside other answers that name only some of the fields.
     */
    limits() {
      const field = '\\"getUsageInfo\\":';
      for (const { textContent } of document.scripts) {
        for (const rest of textContent.split(field).slice(1)) {
          const [string] = /^[^"\\]*(?:\\.[^"\\]*)*/s.exec(rest);
          const { pools } = object(JSON.parse(`"${string}"`)) ?? {};
          if (!pools) continue;
          return {
            pools: pools.map(({ poolType, percentageUsed, gxu }) => ({
              poolType,
              percentageUsed,
              gxu: gxu && { windowRefreshesAt: gxu.windowRefreshesAt },
            })),
          };
        }
      }
      return null;
    },
  };
}
