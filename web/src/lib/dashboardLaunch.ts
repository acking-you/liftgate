/** A gateway and its key travel together. Never combine one from a deep
 * link with the other from a previous dashboard session. */
export function dashboardLaunch(hash: string) {
  if (!hash.startsWith("#") || hash.startsWith("#/")) return null;
  const params = new URLSearchParams(hash.slice(1));
  const connection = params.has("api_key") || params.has("base_url")
    ? {
        apiKey: params.get("api_key")?.trim() ?? "",
        baseUrl: params.get("base_url")?.trim().replace(/\/+$/, "") ?? "",
      }
    : null;
  const route = params.get("route")?.trim();
  if (!connection && !route) return null;
  for (const name of ["api_key", "base_url", "route"]) params.delete(name);
  const fragment = route && /^\/[^/]/.test(route) ? route : params.toString();
  return { connection, hash: fragment ? "#" + fragment : "" };
}
