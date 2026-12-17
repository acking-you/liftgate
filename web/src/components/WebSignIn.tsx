import type { FormEvent } from "react";
import { ArrowRight, LockKeyhole, Terminal } from "lucide-react";
import { LiftgateMark } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { LocaleToggle } from "@/components/LocaleToggle";
import { ThemeToggle } from "@/components/ThemeToggle";
import { Button } from "@/components/ui";
import { useI18n } from "@/lib/i18n";

/** A short, recognizable label. Only the cookie identifies a trusted device. */
function browserName(fallback: string): string {
  const ua = navigator.userAgent;
  const browser = /Edg\//.test(ua) ? "Edge" : /Firefox|FxiOS/.test(ua) ? "Firefox" :
    /Chrome|CriOS/.test(ua) ? "Chrome" : /Safari/.test(ua) ? "Safari" : fallback;
  const platform = /iPhone/.test(ua) ? "iPhone" : /iPad/.test(ua) ? "iPad" :
    /Android/.test(ua) ? "Android" : /Macintosh/.test(ua) ? "macOS" :
    /Windows/.test(ua) ? "Windows" : /Linux/.test(ua) ? "Linux" : "";
  return platform ? `${browser} · ${platform}` : browser;
}

export function WebSignIn({ busy, error, signIn }: {
  busy: boolean;
  error: string | null;
  signIn: (data: { key: string; trust: boolean; name: string }) => void;
}): React.JSX.Element {
  const t = useI18n().m.access;
  const submit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    signIn({ key: String(data.get("key") ?? "").trim(), trust: data.has("trust"), name: browserName(t.browser) });
  };
  return (
    <div className="grid min-h-dvh grid-rows-[auto_1fr]">
      <header className="flex items-center justify-between px-5 py-4 sm:px-8 sm:py-6">
        <div className="flex items-center gap-2 text-base font-semibold"><LiftgateMark size={28} />Liftgate</div>
        <div className="flex items-center gap-2"><LocaleToggle /><ThemeToggle /></div>
      </header>
      <main className="grid place-items-center px-4 pt-4 pb-[12vh]">
        <section aria-labelledby="access-title" className="w-full max-w-[400px] rounded-2xl border border-line bg-surface p-6 shadow-sm sm:p-8">
          <h1 id="access-title" className="m-0 text-[23px] font-semibold tracking-tight">{t.title}</h1>
          <div className="mt-2 flex items-center gap-1.5 text-[13px] text-fg-3">
            <LockKeyhole className="size-3.5 text-ok-fg" aria-hidden="true" />
            <span className="lg-num break-all">{location.host}</span>
          </div>
          <form onSubmit={submit} className="mt-7">
            <label htmlFor="key" className="text-[13px] font-medium">{t.key}</label>
            <input className="lg-input lg-num mt-2 h-11 w-full text-[15px]" name="key" id="key"
              type="password" aria-describedby="key-help" autoComplete="off" spellCheck={false}
              autoCapitalize="none" required maxLength={128} disabled={busy} />
            {error && <p className="mt-2 text-[13px] text-err-fg" role="alert">{error}</p>}
            <label className="my-5 flex cursor-pointer items-center gap-2.5 text-[13px] text-fg-2">
              <input className="size-4 accent-accent-solid" type="checkbox" name="trust" disabled={busy} />
              {t.trust}
            </label>
            <Button className="h-10 w-full text-sm" variant="primary" type="submit" disabled={busy}>
              {busy ? t.signingIn : t.submit}<ArrowRight aria-hidden="true" />
            </Button>
          </form>
          <div className="mt-6 border-t border-line pt-5">
            <p className="m-0 text-[12.5px] text-fg-3" id="key-help">{t.keyHint}</p>
            <div className="mt-2 flex items-center gap-2.5 rounded-lg bg-sunken py-1.5 pr-1.5 pl-3">
              <Terminal className="size-4 text-fg-3" aria-hidden="true" />
              <code className="lg-num flex-1 text-[13px] text-fg-2">lg web key</code>
              <CopyButton value="lg web key" />
            </div>
          </div>
        </section>
      </main>
    </div>
  );
}
