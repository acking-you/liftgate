export type Locale = "zh" | "en";

const STORAGE_KEY = "lg_locale";

/** Chinese when the browser's preferred language is any Chinese variant, English otherwise. */
export function systemLocale(): Locale {
  if (typeof navigator === "undefined") return "en";
  const preferred = navigator.languages?.[0] ?? navigator.language ?? "en";
  return /^zh\b/i.test(preferred) ? "zh" : "en";
}

function storedLocale(): Locale | null {
  try {
    const value = window.localStorage.getItem(STORAGE_KEY);
    return value === "zh" || value === "en" ? value : null;
  } catch {
    return null;
  }
}

let preference = storedLocale();
let current = preference ?? systemLocale();
const subscribers = new Set<() => void>();

export function activeLocale(): Locale {
  return current;
}

export function subscribeLocale(notify: () => void): () => void {
  if (!subscribers.size) {
    refresh();
    window.addEventListener("languagechange", refresh);
  }
  subscribers.add(notify);
  return () => {
    subscribers.delete(notify);
    if (!subscribers.size) window.removeEventListener("languagechange", refresh);
  };
}

/** Choosing the system language resumes following the browser. */
export function setLocale(next: Locale): void {
  preference = next === systemLocale() ? null : next;
  try {
    if (preference) window.localStorage.setItem(STORAGE_KEY, preference);
    else window.localStorage.removeItem(STORAGE_KEY);
  } catch {
    // Keep the choice in memory when storage is unavailable.
  }
  refresh();
}

function refresh(): void {
  current = preference ?? systemLocale();
  document.documentElement.lang = current === "zh" ? "zh-CN" : "en";
  for (const notify of subscribers) notify();
}
