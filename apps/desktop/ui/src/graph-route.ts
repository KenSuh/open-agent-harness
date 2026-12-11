export type GraphKind = "wiki" | "database";
export type GraphLocale = "en" | "ko";

/** Only the native window identity selects the graph renderer. The URL carries presentation preferences. */
export function graphRoute(label: string, search: string) {
  const kind: GraphKind | null = label === "wiki-graph" ? "wiki" : label === "database-graph" ? "database" : null;
  if (!kind) return null;
  const params = new URLSearchParams(search);
  const locale: GraphLocale = params.get("locale") === "ko" ? "ko" : "en";
  const theme = params.get("theme");
  return { kind, locale, theme: theme === "light" || theme === "dark" ? theme : "system" };
}
