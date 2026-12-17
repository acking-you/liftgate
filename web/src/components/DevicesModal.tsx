import { LogOut, Monitor, ShieldCheck, Terminal } from "lucide-react";
import { Button } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useWebAccess } from "@/hooks/webAccess";
import { useI18n } from "@/lib/i18n";

export function DevicesModal({ open, onOpenChange }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}): React.JSX.Element | null {
  const { m: { access: t }, locale } = useI18n();
  const access = useWebAccess();
  if (!access) return null;
  const { current, devices, change, error, busy } = access;
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" });
  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.devices} description={location.host}>
      <div className="mt-4 max-h-[50dvh] divide-y divide-line overflow-auto">
        {[current, ...devices.filter((d) => d.id !== current.id)].map((device) => {
          const here = device.id === current.id;
          const Icon = device.cli ? Terminal : device.trusted ? ShieldCheck : Monitor;
          return (
            <div key={device.id} className="flex items-center gap-3 py-4">
              <Icon aria-hidden="true" className="size-5 shrink-0 text-accent" />
              <div className="min-w-0 flex-1">
                <div className="break-words text-[13px] font-semibold">
                  {device.name || t.browser}{here && <span className="ml-2 text-xs text-accent">{t.current}</span>}
                </div>
                <p className="mt-1 text-xs text-fg-3">
                  {device.cli ? t.paired : <>{device.trusted ? t.trusted : t.session} · {t.expires(date.format(device.expires * 1000))}</>}
                </p>
              </div>
              {!here && <Button size="sm" disabled={busy} onClick={() => change("revoke", { id: device.id })}>{t.revoke}</Button>}
            </div>
          );
        })}
      </div>
      {error && <p role="alert" className="text-err-fg">{error}</p>}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-4">
        <Button disabled={busy} onClick={() => change("logout")}><LogOut />{t.logout}</Button>
        {!current.trusted && <Button variant="primary" disabled={busy} onClick={() => change("trust")}>{t.trust}</Button>}
      </div>
    </Modal>
  );
}
