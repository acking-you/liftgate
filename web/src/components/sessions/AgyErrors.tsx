import type * as React from "react";
import { useMemo, useState } from "react";
import { ChevronDown, ChevronUp, CircleAlert } from "lucide-react";
import { CodeBlock } from "@/components/CodeBlock";
import { Button } from "@/components/ui";
import { formatClock, formatSmartTime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { StderrLogEntry } from "@/types/telemetry";

/** Newest stderr line the person collapsed the block at; a newer line opens it again. */
const COLLAPSED_AT_KEY = "lg.sessions.agyErrorsCollapsedAt";

function readCollapsedAt(): number {
  try {
    return Number(window.localStorage.getItem(COLLAPSED_AT_KEY)) || 0;
  } catch {
    return 0;
  }
}

/**
 * The last lines `agy acp` wrote to stderr. The caller renders it only when there are lines; it
 * can be collapsed, and opens again by itself when a newer line arrives.
 */
export function AgyErrors({ lines }: { lines: readonly StderrLogEntry[] }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.infra.sessions;
  const [collapsedAt, setCollapsedAt] = useState(readCollapsedAt);
  const newest = lines.reduce((max, e) => Math.max(max, e.timestamp_unix_ms), 0);
  const open = newest > collapsedAt;
  const log = useMemo(() => lines.map((e) => `[${formatClock(e.timestamp_unix_ms)}] ${e.line}`).join("\n"), [lines]);

  const toggle = (): void => {
    const next = open ? newest : 0;
    setCollapsedAt(next);
    try {
      window.localStorage.setItem(COLLAPSED_AT_KEY, String(next));
    } catch {
      /* Private mode: the choice lasts until the page reloads. */
    }
  };

  return (
    <section className="lg-card border-warn-solid/50" aria-labelledby="lg-agy-errors-title">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3">
        <span className="flex-none text-warn [&>svg]:size-4" aria-hidden="true">
          <CircleAlert />
        </span>
        <h2 id="lg-agy-errors-title" className="m-0 text-[14px] font-semibold text-fg">
          {t.stderrTitle}
        </h2>
        <span className="text-[12px] text-fg-3">{t.stderrSub(lines.length, formatSmartTime(newest))}</span>
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto"
          aria-expanded={open}
          aria-controls="lg-agy-errors"
          onClick={toggle}
        >
          {open ? <ChevronUp /> : <ChevronDown />}
          {open ? t.collapse : t.expand}
        </Button>
      </div>
      <div id="lg-agy-errors" className="px-4 pb-4" hidden={!open}>
        {open && <CodeBlock code={log} language="text" title="stderr" tone="err" maxHeight={420} />}
      </div>
    </section>
  );
}
