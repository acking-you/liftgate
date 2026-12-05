import type * as React from "react";
import { useLayoutEffect, useRef } from "react";
import { CopyButton } from "@/components/CopyButton";
import { Dot } from "@/components/ui";

/**
 * Text a turn is still writing. It keeps to the end as it grows, unless the reader has scrolled
 * up to read something earlier.
 */
export function LiveOutput({
  title,
  text,
  live,
  placeholder,
  clipped = false,
  maxHeight = 240,
}: {
  title: React.ReactNode;
  text: string;
  live: boolean;
  /** Shown until the first text arrives. */
  placeholder: React.ReactNode;
  /** Only the latest part of the text is shown. */
  clipped?: boolean;
  maxHeight?: number;
}): React.JSX.Element {
  const box = useRef<HTMLPreElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    const el = box.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [text]);
  return (
    <figure className="lg-codeblock m-0">
      <figcaption className="lg-codeblock-head">
        <span className="flex min-w-0 items-center gap-2 truncate">
          {live && <Dot tone="accent" live />}
          {title}
        </span>
        {text && <CopyButton value={text} />}
      </figcaption>
      <pre
        ref={box}
        className="lg-code lg-code-plain"
        style={{ maxHeight }}
        tabIndex={0}
        aria-busy={live}
        onScroll={(ev) => {
          const el = ev.currentTarget;
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
      >
        {clipped && text && "…"}
        {text || <span className="text-fg-4">{placeholder}</span>}
        {live && <span className="lg-caret" aria-hidden="true" />}
      </pre>
    </figure>
  );
}
