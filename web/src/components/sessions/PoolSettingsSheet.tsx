import type * as React from "react";
import { useEffect, useState } from "react";
import { CircleAlert } from "lucide-react";
import { ResourceSettingsCard } from "./ResourceSettingsCard";
import { AutoUpdateCard } from "@/components/AutoUpdateCard";
import { Card, Figure, KV, Note, Pill, SwitchRow, Tag } from "@/components/ui";
import { Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { formatNumber, formatUptime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";

/**
 * What used to sit above the session list: the runtime switches, the agy ACP server and the
 * idle auto-update of every component, in a sheet opened from the pool's settings button.
 */
export function PoolSettingsSheet({
  open,
  onOpenChange,
  onOpenScheduler,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onOpenScheduler: () => void;
}): React.JSX.Element {
  const { client, snapshot, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.infra.sessions;
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const acp = snapshot?.acp_process;
  const mcpBridge = snapshot?.mcp_tool_bridge_enabled ?? true;
  const visionOffload = snapshot?.vision_offload_enabled ?? false;
  // A switch that failed earlier is not news the next time the sheet opens.
  useEffect(() => {
    if (!open) setError(null);
  }, [open]);

  const toggle = async (action: () => Promise<unknown>): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await refresh();
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet open={open} onOpenChange={onOpenChange} title={t.settings} description={t.settingsSub}>
      {error && (
        <Note tone="err" icon={<CircleAlert />}>
          {t.failed(error)}
        </Note>
      )}

      {open && <ResourceSettingsCard />}
      <Card title={t.switches}>
        <div className="flex flex-col gap-4">
          <SwitchRow
            title={t.mcp}
            hint={t.mcpHint}
            checked={mcpBridge}
            disabled={busy}
            onChange={(next) => void toggle(() => client.setMcpToolBridge(next))}
          />
          <div className="border-t border-line" />
          <SwitchRow
            title={t.vision}
            hint={t.visionHint}
            checked={visionOffload}
            disabled={busy}
            onChange={(next) => void toggle(() => client.setVisionOffload(next))}
          />
        </div>
      </Card>

      <Card
        title={acp?.agent_name ?? "Antigravity ACP Server"}
        sub={acp ? t.isolation(acp.supervision_strategy) : undefined}
        actions={
          acp && (
            <>
              <Pill tone={acp.connected ? "ok" : acp.standby ? "neutral" : "err"}>{acp.connected ? t.connected(acp.pid) : acp.standby ? t.standby : t.disconnected}</Pill>
              <Tag>
                {acp.os} / {acp.arch}
              </Tag>
              {acp.agent_version && <Tag>agy {acp.agent_version}</Tag>}
            </>
          )
        }
      >
        {acp ? (
          <div className="flex flex-col gap-5">
            <div className="grid grid-cols-2 gap-4 sm:grid-cols-4">
              <Figure label={t.uptime} value={formatUptime(acp.uptime_secs)} sub={t.protocol(acp.protocol_version)} />
              <Figure
                label={t.rpc}
                value={`${formatNumber(acp.rpc_requests_sent)} / ${formatNumber(acp.rpc_responses_received)}`}
                sub={t.inFlight(acp.rpc_pending_in_flight)}
              />
              <Figure
                label={t.frames}
                value={formatNumber(acp.rpc_notifications_received)}
                sub={t.streams(acp.active_prompt_streams)}
              />
              <Figure
                label={t.defaultModel}
                value={<span className="lg-num text-[13px]">{acp.default_model}</span>}
                sub={t.mode(acp.acp_mode)}
              />
            </div>
            <KV
              items={[
                [t.binary, acp.binary_path],
                [t.cwd, acp.session_cwd],
                [t.proxy, acp.agy_proxy ? acp.agy_proxy : t.direct],
                [
                  t.autoUpdate,
                  `${(acp.auto_update_enabled ?? true) ? t.on : t.off}${
                    acp.latest_known_version ? t.upstream(acp.latest_known_version) : ""
                  }${acp.auto_update_note ? ` · ${acp.auto_update_note}` : ""}`,
                ],
              ]}
            />
          </div>
        ) : (
          <p className="lg-hint m-0">{t.waiting}</p>
        )}
      </Card>

      <AutoUpdateCard onOpenScheduler={onOpenScheduler} />
    </Sheet>
  );
}
