export interface ConnectionConfig {
  baseUrl: string;
  apiKey: string;
}

/** Only reuse a browser sign-in for the exact gateway selected by the link. */
export function dashboardLaunch(hash: string, saved?: ConnectionConfig) {
  if (!hash.startsWith("#") || hash.startsWith("#/")) return null;
  const params = new URLSearchParams(hash.slice(1));
  let connection = null;
  if (params.has("api_key") || params.has("base_url")) {
    const baseUrl = params.get("base_url")?.trim().replace(/\/+$/, "") ?? "";
    connection = !params.has("api_key") && saved?.baseUrl === baseUrl
      ? saved
      : { baseUrl, apiKey: params.get("api_key")?.trim() ?? "" };
  }
  const route = params.get("route")?.trim();
  if (!connection && !route) return null;
  for (const name of ["api_key", "base_url", "route"]) params.delete(name);
  const fragment = route && /^\/[^/]/.test(route) ? route : params.toString();
  return { connection, hash: fragment ? "#" + fragment : "" };
}
