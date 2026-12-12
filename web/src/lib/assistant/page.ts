import type { Route } from "@/hooks/useHashRoute";
import type { Evidence } from "@/types/assistant";
import { maxAttachment, redact } from "./evidence";

const skip = [
  ".lg-assistant", ".lg-companion", "[hidden]", "[inert]", '[aria-hidden="true"]',
  "[data-assistant-private]", "[contenteditable]", "input", "textarea", "script", "style",
  "template", "noscript", "svg", "canvas", "video", "audio", "option", "iframe",
].join(",");

const landmarks = "h1,h2,h3,h4,h5,h6,article,section,dialog,table,thead,tbody,tr,ul,ol,li,details,summary,pre,nav";
const interactive = "button,a,select,[role=tab],[role=switch],[role=button],label";
const clean = (value: string) => value.replace(/\s+/g, " ").trim();

/** Capture only displayed dashboard content. No HTML, storage, input values,
 * query parameters, request headers, image bytes or assistant messages. */
function outline(root: HTMLElement) {
  const lines: string[] = [];
  let remaining = maxAttachment;
  let nodes = 0;
  let truncated = false;
  const add = (level: number, text: string) => {
    const line = "  ".repeat(Math.min(level, 10)) + clean(text);
    if (!line.trim()) return;
    if (line.length > remaining) truncated = true;
    lines.push(line.slice(0, remaining));
    remaining -= line.length + 1;
  };
  function visit(element: HTMLElement, level: number, depth: number) {
    if (remaining <= 0 || ++nodes > 5000 || depth > 40) {
      truncated = true;
      return;
    }
    if (element.matches(skip) || !element.getClientRects().length || getComputedStyle(element).visibility === "hidden") return;
    const tag = element.getAttribute("role") ?? element.localName;
    const label = element.getAttribute("aria-label") || element.title;
    const landmark = element.matches(landmarks);
    const control = element.matches(interactive);
    const state = ["pressed", "checked", "selected", "expanded", "current"]
      .filter((name) => element.hasAttribute("aria-" + name))
      .map((name) => name + "=" + element.getAttribute("aria-" + name));
    if (element.matches(":disabled")) state.push("disabled");
    if (element instanceof HTMLSelectElement) {
      add(level, [tag, label, element.selectedOptions.item(0)?.textContent].filter(Boolean).join(" · "));
      return;
    }
    if (landmark || control || label) {
      const suffix = [label, ...state].filter(Boolean).join(" · ");
      add(level++, "[" + tag + "]" + (suffix ? " " + suffix : ""));
    }
    if (element instanceof HTMLImageElement) {
      if (element.alt) add(level, element.alt);
      return;
    }
    for (const child of element.childNodes) {
      if (remaining <= 0 || nodes > 5000) { truncated = true; break; }
      if (child instanceof HTMLElement) visit(child, level, depth + 1);
      else if (child.nodeType === Node.TEXT_NODE && child.nodeValue) add(level, child.nodeValue.slice(0, remaining + 1));
    }
  }
  visit(root, 0, 0);
  return lines.join("\n") + (truncated ? "\n…" : "");
}

export function pageEvidence(route: Route, label: string, context: Evidence, capture: boolean): Evidence {
  const url = new URL(location.pathname, location.origin);
  url.hash = "/" + route.view + (route.arg ? "/" + encodeURIComponent(redact(route.arg)) : "");
  const main = document.querySelector<HTMLElement>(".lg-main");
  const dialog = document.querySelector<HTMLElement>('[role="dialog"][data-state="open"]:not(.lg-assistant)');
  const root = dialog ?? main;
  const tree = capture && root ? redact(outline(root)) : "";
  const header = [label, url.href, new Date().toISOString(), context.text, tree].filter(Boolean).join("\n\n");
  return { label, text: header.length <= maxAttachment ? header : header.slice(0, maxAttachment - 2) + "\n…" };
}
