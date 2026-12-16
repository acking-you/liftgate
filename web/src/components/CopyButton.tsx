import * as React from "react";
import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export function CopyButton({
  value,
  label,
  title,
}: {
  value: string | (() => string);
  /** When set the button shows text; otherwise it is an icon-only control. */
  label?: string;
  title?: string;
}): React.JSX.Element {
  const { m } = useI18n();
  const [copied, setCopied] = useState(false);
  const hint = title ?? m.common.copy;

  const handleCopy = (ev: React.MouseEvent): void => {
    ev.stopPropagation();
    const text = typeof value === "function" ? value() : value;
    navigator.clipboard.writeText(text).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => {
        // Clipboard is unavailable outside secure contexts; nothing to recover.
      },
    );
  };

  return (
    <button
      type="button"
      className="lg-btn"
      data-size="sm"
      data-variant={label ? undefined : "ghost"}
      data-icon={label ? undefined : "true"}
      title={label ? undefined : hint}
      aria-label={label ? undefined : hint}
      onClick={handleCopy}
    >
      {copied ? <Check className="text-ok" /> : <Copy />}
      {label && <span>{copied ? m.common.copied : label}</span>}
    </button>
  );
}

/** Values to copy, one per row: a label, the value and a copy button. */
export function CopyRows({
  rows,
  labelClassName = "w-[4.5rem]",
  wrap = false,
}: {
  rows: ReadonlyArray<readonly [label: string, value: string]>;
  /** Width of the label column, shared by every row. */
  labelClassName?: string;
  /** Keep the whole value readable on narrow screens. */
  wrap?: boolean;
}): React.JSX.Element {
  return (
    <div className="divide-y divide-line rounded-lg border border-line">
      {rows.map(([label, value]) => (
        <div key={label} className="flex items-center gap-3 py-1 pr-1 pl-3">
          <span className={cn("shrink-0 truncate text-[12px] text-fg-3", labelClassName)}>{label}</span>
          <code className={cn("lg-num min-w-0 flex-1 text-[12px] text-fg", wrap ? "text-balance break-all" : "truncate")}>
            {value}
          </code>
          <CopyButton key={value} value={value} title={value} />
        </div>
      ))}
    </div>
  );
}
