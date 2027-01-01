import { useState } from "react";
import { LoaderCircle } from "lucide-react";
import { DiffBlock } from "@/components/ContextRewrites";
import { ProseBlock } from "@/components/CodeBlock";
import { ToolOutputView } from "@/components/ToolExchange";
import { Segmented } from "@/components/ui";
import { byteLength, formatBytes } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { displayToolName, isFailure } from "@/lib/toolcalls";
import type { ToolCallDetail } from "@/types/telemetry";

export function ToolResultComparison({ call }: { call: ToolCallDetail }): React.JSX.Element {
  const { inspector: t, hosted, clientWait } = useI18n().m.tools;
  const provider = call.route === "provider_hosted";
  const [choice, choose] = useState<"diff" | "split" | "raw" | "forwarded" | null>(null);
  const raw = call.output_blocks.flatMap((b) => b.type === "text" ? [b.text] : []).join("\n");
  const images = call.output_blocks.filter((b) => b.type === "image");
  const forwarded = call.forwarded_output;
  const comparable = forwarded != null && forwarded !== raw;
  const mode = comparable ? choice ?? (call.output_spilled ? "diff" : "raw") : "raw";
  const outputProps = { toolName: displayToolName(call), failed: isFailure(call) };
  return (
    <section className="flex min-w-0 flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="lg-section-title m-0">{t.output}</h3>
        {comparable && (
          <>
            <span className="lg-num text-[12px] text-fg-3">
              {formatBytes(call.output_blocks.reduce((n, b) => n + (b.type === "text" ? b.bytes : 0), 0))} → {formatBytes(call.forwarded_output_bytes ?? byteLength(forwarded))}
            </span>
            <Segmented ariaLabel={t.outputView} value={mode} onChange={choose} options={[
              { value: "diff", label: t.outDiff }, { value: "split", label: t.outSplit },
              { value: "forwarded", label: t.outForwarded }, { value: "raw", label: t.outOriginal },
            ]} />
          </>
        )}
      </div>
      {call.status === "pending" && (
        <p className="lg-hint m-0 flex items-center gap-1.5"><LoaderCircle className="lg-spin h-3.5 w-3.5" />{provider ? hosted.waiting : call.client_wait ? clientWait.waiting : t.waiting}</p>
      )}
      {call.client_wait && call.status === "abandoned" && !raw && !images.length ? (
        <p className="lg-hint m-0">{clientWait.noOutput}</p>
      ) : call.status === "pending" && !raw && !images.length ? null : provider && !raw && !images.length ? (
        <p className="lg-hint m-0">{call.status === "abandoned" ? hosted.unfinished : hosted.noOutput}</p>
      ) : mode === "diff" && forwarded != null ? (
        <DiffBlock original={raw} rewritten={forwarded} maxHeight={460} />
      ) : mode === "split" && forwarded != null ? (
        <div className="grid min-w-0 gap-3 lg:grid-cols-2">
          <ProseBlock text={raw} title={t.outOriginal} maxHeight={460} />
          <ProseBlock text={forwarded} title={t.outForwarded} maxHeight={460} />
        </div>
      ) : (
        <ToolOutputView {...outputProps} blocks={mode === "forwarded" && forwarded != null
          ? [{ type: "text", bytes: call.forwarded_output_bytes ?? byteLength(forwarded), text: forwarded }, ...images]
          : call.output_blocks} />
      )}
      {(mode === "diff" || mode === "split") && images.length > 0 && <ToolOutputView {...outputProps} blocks={images} />}
      {call.output_truncated && <p className="lg-hint m-0">{t.outputTruncated}</p>}
      {call.forwarded_output_truncated && <p className="lg-hint m-0">{t.forwardedTruncated}</p>}
    </section>
  );
}
