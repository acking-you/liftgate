import type * as React from "react";
import { useContext, useMemo, useSyncExternalStore } from "react";
import { type Messages, catalogs } from "@/i18n";
import { I18nContext, type I18nState } from "@/lib/i18n-context";
import { activeLocale, setLocale, subscribeLocale } from "@/lib/locale";

export { activeLocale, systemLocale, type Locale } from "@/lib/locale";
export type { Messages };

/** Messages for formatters outside React. Components should use useI18n(). */
export function msg(): Messages {
  return catalogs[activeLocale()];
}

export function I18nProvider({ children }: { children: React.ReactNode }): React.JSX.Element {
  const locale = useSyncExternalStore(subscribeLocale, activeLocale, activeLocale);
  const value = useMemo<I18nState>(() => ({ locale, m: catalogs[locale], setLocale }), [locale]);
  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nState {
  const ctx = useContext(I18nContext);
  if (!ctx) throw new Error("useI18n must be used inside <I18nProvider>");
  return ctx;
}
