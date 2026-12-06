import type { Messages } from "@/lib/i18n";
import type { AuthorKind, ErrorClass } from "@/types/routing";

/** Who made a routing change: the dashboard, the CLI, an agent. */
export function authorLabel(m: Messages, kind: AuthorKind): string {
  return m.routing.changes.authors[kind] ?? kind;
}

/** An error class in words; empty for none. */
export function classLabel(m: Messages, cls: ErrorClass | undefined): string {
  return cls ? (m.routing.classes[cls] ?? cls) : "";
}
