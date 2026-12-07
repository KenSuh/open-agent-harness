// 한국어: 탐색기 합성 응답 — 위키 노트 이웃과 영향 지도 질의의 결정적 가짜 답이다. 테스트와 시각 하니스만 쓰며 실제 프로젝트 자료는 없다.
import type {
  ImpactBinding,
  ImpactQueryDto,
  ImpactQueryReq,
  ImpactQueryRowDto,
  WikiNoteDto,
  WikiNoteLinkDto,
  WikiBacklinkDto,
} from "../../src/contract";

const HUB_LINKS = 140;

interface NoteSeed {
  title: string | null;
  text: string;
  links: WikiNoteLinkDto[];
  backlinks: WikiBacklinkDto[];
}

const link = (target: string, line: number, state: WikiNoteLinkDto["state"], path: string | null, extra: Partial<WikiNoteLinkDto> = {}): WikiNoteLinkDto => ({
  target,
  wiki: !target.includes("/") || !target.endsWith(".md"),
  line,
  count: 1,
  state,
  path,
  open: state === "note" ? path : null,
  candidates: [],
  candidates_total: 0,
  ...extra,
});

/** A candidate the note reader opens. */
const note = (path: string) => ({ path, open: path });

const back = (path: string, title: string | null, line: number, state: WikiBacklinkDto["state"] = "confirmed"): WikiBacklinkDto => ({
  path,
  open: path,
  title,
  line,
  count: 1,
  state,
});

const NOTES: Record<string, NoteSeed> = {
  "index.md": {
    title: "동네서점 위키",
    text: "# 동네서점 위키\n\n- [[2026-출시-계획]] 출시 계획\n- [[결제-점검]]\n- [[회의록]]\n- [[허브]] 모든 노트\n",
    links: [
      link("2026-출시-계획", 3, "note", "결정/2026-출시-계획.md"),
      link("결제-점검", 4, "note", "결정/결제-점검.md"),
      link("회의록", 5, "ambiguous", null, { candidates: [note("회의/2026/회의록.md"), note("회의/회의록.md")], candidates_total: 2 }),
      link("허브", 6, "note", "허브.md"),
    ],
    backlinks: [back("결정/2026-출시-계획.md", "2026 출시 계획", 9), back("허브.md", "모든 노트", 1)],
  },
  "결정/2026-출시-계획.md": {
    title: "2026 출시 계획",
    text: "---\ntitle: \"2026 출시 계획\"\n---\n# 출시 계획\n\n출시는 3월 첫째 주로 옮긴다. [[결제-점검]]이 먼저다.\n회의 기록은 [[회의록]]에, 지난 결정은 [[없는-노트]]에 있었다.\n배포 절차는 [README](../../../README.md)를 본다.\n돌아가기: [색인](../index.md)\n",
    links: [
      link("결제-점검", 6, "note", "결정/결제-점검.md"),
      link("회의록", 7, "ambiguous", null, { candidates: [note("회의/2026/회의록.md"), note("회의/회의록.md")], candidates_total: 2 }),
      link("없는-노트", 7, "missing", null),
      link("../../../README.md", 8, "outside", null),
      link("../index.md", 9, "note", "index.md"),
    ],
    backlinks: [
      back("index.md", "동네서점 위키", 3),
      back("결정/결제-점검.md", "결제 모듈 점검", 4),
      back("회의/2026-02-03.md", null, 2, "ambiguous"),
    ],
  },
  "결정/결제-점검.md": {
    title: "결제 모듈 점검",
    text: "# 결제 모듈 점검\n\n카드 결제 실패 재시도는 세 번까지.\n[[2026-출시-계획]] 전에 끝낸다.\n",
    links: [link("2026-출시-계획", 4, "note", "결정/2026-출시-계획.md")],
    backlinks: [back("index.md", "동네서점 위키", 4), back("결정/2026-출시-계획.md", "2026 출시 계획", 6)],
  },
  "허브.md": {
    title: "모든 노트",
    text: "# 모든 노트\n" + Array.from({ length: HUB_LINKS }, (_, n) => `- [[노트-${String(n).padStart(3, "0")}]]`).join("\n") + "\n",
    links: Array.from({ length: HUB_LINKS }, (_, n) => link(`노트-${String(n).padStart(3, "0")}`, n + 2, "note", `노트/노트-${String(n).padStart(3, "0")}.md`)),
    backlinks: [back("index.md", "동네서점 위키", 6)],
  },
};

/** The answer core gives for one note of the synthetic wiki, or its `OAH_WIKI_NOTE_MISSING` refusal. */
export function sampleWikiNote(projectId: string, path: string): WikiNoteDto {
  const seed = NOTES[path] ?? (path.startsWith("노트/") ? { title: path.slice(3, -3), text: `# ${path.slice(3, -3)}\n[[허브]]\n`, links: [link("허브", 2, "note", "허브.md")], backlinks: [back("허브.md", "모든 노트", 3)] } : undefined);
  if (!seed) {
    throw { code: "OAH_WIKI_NOTE_MISSING", message: `the note ${path} is not in the wiki folder now; it may have been moved or deleted`, hint: null };
  }
  return {
    project_id: projectId,
    dir: "docs/wiki",
    path,
    title: seed.title,
    revision: "sha256:" + "5e".repeat(32),
    bytes: new TextEncoder().encode(seed.text).length,
    text: seed.text,
    text_truncated: false,
    links: seed.links,
    links_total: seed.links.length,
    backlinks: seed.backlinks,
    backlinks_total: seed.backlinks.length,
    files_scanned: 726,
    names_indexed: 1_204,
    scan_truncated: false,
    skipped_total: 3,
  };
}

const row = (binding: ImpactBinding, layer: ImpactQueryRowDto["layer"], kind: string, source: string, line: number | null, detail: string, entity: string | null = null): ImpactQueryRowDto => ({
  id: `${binding}|${layer}|${source}|${line ?? ""}`,
  binding,
  layer,
  kind,
  source,
  line,
  detail,
  score: 1,
  entity,
});

function fileRows(): ImpactQueryRowDto[] {
  return [
    row("pin", "gates", "gate", "GATES.md", 12, "G3 결제 회귀 검사"),
    row("pin", "gates", "gate", "docs/릴리스/GATES.md", 4, "G1 checkout smoke"),
    row("exec", "lexical", "ci", ".github/workflows/test.yml", 41, "path"),
    ...Array.from({ length: 60 }, (_, n) => row("link", n % 3 === 0 ? "db" : "lexical", "code", `src/주문/모듈-${String(n).padStart(2, "0")}.ts`, n + 3, n % 3 === 0 ? "uses db_table:orders" : "path", n % 3 === 0 ? "db_table:orders" : null)),
    ...Array.from({ length: 75 }, (_, n) => row("mention", n % 2 ? "cochange" : "lexical", n % 2 ? "code" : "doc", `docs/wiki/노트/노트-${String(n).padStart(3, "0")}.md`, n % 2 ? null : 1, n % 2 ? `changed together in ${(n % 7) + 1} of 40 commits` : "stem")),
  ];
}

function tableRows(): ImpactQueryRowDto[] {
  return [
    row("link", "db", "migration", "db/migrations/001_orders.sql", 1, "create"),
    row("link", "db", "migration", "db/migrations/014_items.sql", 7, "foreign-key by db_table:order_items", "db_table:order_items"),
    row("link", "db", "code", "src/checkout/payment.ts", 88, "code-ref"),
    row("mention", "db", "migration", "db/migrations/020_report.sql", 3, "reads from db_table:orders to db_routine:monthly_report", "db_routine:monthly_report"),
  ];
}

/** One page of the synthetic map, the way the runner pages and groups it. */
export function sampleImpactQuery(projectId: string, req: ImpactQueryReq): ImpactQueryDto {
  const target = req.target.trim();
  const entity = /^db_(table|routine|grant):(.+)$/.exec(target);
  const name = entity ? `db_${entity[1]}:${entity[2]!.toLowerCase()}` : target;
  const known = name === "src/checkout/payment.ts" || name === "db_table:orders" || name === "db_table:order_items";
  const all = name === "db_table:orders" || name === "db_table:order_items" ? tableRows() : known ? fileRows() : [];
  const groups: Record<string, readonly ImpactBinding[]> = { confirmed: ["pin", "exec"], linked: ["link"], possible: ["mention"] };
  const wanted = req.group ? groups[req.group]! : null;
  const matched = wanted ? all.filter((item) => wanted.includes(item.binding)) : all;
  const offset = req.offset ?? 0;
  const counts = { pin: 0, exec: 0, link: 0, mention: 0 };
  const layers: Record<string, number> = {};
  for (const item of all) {
    counts[item.binding] += 1;
    layers[item.layer] = (layers[item.layer] ?? 0) + 1;
  }
  const kind = entity ? (`db-${entity[1]}` as "db-table" | "db-routine" | "db-grant") : "file";
  return {
    project_id: projectId,
    target: req.target,
    state: "fresh",
    refusal: null,
    head: "0123456789abcdef0123456789abcdef01234567",
    map_commit: "0123456789abcdef0123456789abcdef01234567",
    query: {
      target: name,
      kind,
      known,
      refusal: entity && !known ? "OAH_IMPACT_UNKNOWN_ENTITY" : null,
      file_kind: kind === "file" && known ? "code" : null,
      total: all.length,
      matched: matched.length,
      offset,
      page: 50,
      group: req.group,
      counts,
      layers,
      rows: matched.slice(offset, offset + 50),
      map_id: known ? "sha256:" + "ab".repeat(32) : null,
      coverage: {
        map: "fresh",
        map_reason: null,
        graph: "absent",
        gates: "available",
        gate_count: 9,
        db: "available",
        history: 400,
        ambiguous: kind === "file" && known ? [{ name: "payment", files: 34 }] : [],
        ambiguous_total: kind === "file" && known ? 1 : 0,
        excluded_total: 0,
        sql_unparsed: 2,
        complete: false,
      },
    },
  };
}
