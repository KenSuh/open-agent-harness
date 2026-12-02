// 한국어: 스킬/플러그인 찾기 화면 — 먼저 찾을 종류(스킬·플러그인)를 고르고 그 종류의 검색 경로를 쓰며, 검색 아래에 본문 전체 너비로 GitHub 오늘의 인기 저장소 순위를 둔다. 종류를 바꿔도 다른 쪽의 입력과 결과는 남는다.
import { useEffect, useId, useRef, useState } from "react";
import type { AgentId, AgentStatusDto, ProjectDto } from "./contract";
import { ExploreView } from "./explore";
import { GithubRanking } from "./githubRanking";
import { useT, type MessageId } from "./i18n";
import { PluginDiscovery } from "./plugins";
import type { Transport } from "./transport/types";
import type { SkillConfirmations } from "./useApply";
import type { useReview } from "./useReview";

export type DiscoverKind = "skill" | "plugin";

/** One explicit click on an agent of a plugin repository; `id` tells a second click on the same agent from the first. */
export interface PluginScope {
  readonly agent: AgentId;
  readonly repository: string;
  readonly id: number;
}

const KINDS: ReadonlyArray<{ id: DiscoverKind; label: MessageId; about: MessageId }> = [
  {
    id: "skill",
    label: "Skills",
    about: "Skills are SKILL.md folders on GitHub. OAH reviews a folder first and installs it for Claude Code or Codex only after you confirm.",
  },
  {
    id: "plugin",
    label: "Plugins",
    about: "Plugins are packages an agent manages itself. OAH searches the agent's own catalog and asks the agent to install one only after you confirm.",
  },
];

export function DiscoveryView({
  transport,
  review,
  project,
  agents,
  confirmations,
  initialKind,
  initialAgent,
  onOpenPluginManagement,
}: {
  transport: Transport;
  review: ReturnType<typeof useReview>;
  project: ProjectDto | null;
  agents: readonly AgentStatusDto[] | null;
  confirmations: SkillConfirmations;
  initialKind?: DiscoverKind;
  initialAgent?: AgentId;
  onOpenPluginManagement: (agent: AgentId) => void;
}) {
  const t = useT();
  const [kind, setKind] = useState<DiscoverKind>(initialKind ?? "skill");
  const [scope, setScope] = useState<PluginScope | null>(null);
  const clicks = useRef(0);
  const skillPanel = useRef<HTMLDivElement>(null);
  const [returned, setReturned] = useState<{ agent: AgentId; n: number } | null>(null);
  const aboutId = useId();
  const openPlugin = (agent: AgentId, repository: string) => {
    clicks.current += 1;
    setScope({ agent, repository, id: clicks.current });
    setKind("plugin");
  };
  const backToSkills = () => {
    const opener = scope?.agent;
    setScope(null);
    setKind("skill");
    if (opener) setReturned((previous) => ({ agent: opener, n: (previous?.n ?? 0) + 1 }));
  };
  // Back from a scoped result, focus lands on the very agent button that opened it instead of falling to the page.
  useEffect(() => {
    if (returned === null) return;
    skillPanel.current?.querySelector<HTMLElement>(`[data-plugin-agent="${returned.agent}"]`)?.focus();
  }, [returned]);
  const current = KINDS.find((item) => item.id === kind) ?? KINDS[0]!;
  return (
    <div className="discovery">
      <div className="discovery-main">
        <div className="discovery-kind">
          <div className="installed-filters" role="group" aria-label={t("What to find")} aria-describedby={aboutId}>
            {KINDS.map((item) => (
              <button key={item.id} type="button" data-kind={item.id} aria-pressed={kind === item.id} onClick={() => setKind(item.id)}>
                {t(item.label)}
              </button>
            ))}
          </div>
          <p id={aboutId} className="muted">
            {t(current.about)}
          </p>
        </div>
        <div className="discovery-panel" data-panel="skill" hidden={kind !== "skill"} ref={skillPanel}>
          <ExploreView transport={transport} review={review} project={project} agents={agents} confirmations={confirmations} onOpenPlugin={openPlugin} />
        </div>
        <div className="discovery-panel" data-panel="plugin" hidden={kind !== "plugin"}>
          <PluginDiscovery transport={transport} agents={agents ?? []} projectId={project?.id ?? null} initialAgent={initialAgent} onOpenManagement={onOpenPluginManagement} scope={scope} onClearScope={() => setScope(null)} onBackToSkills={backToSkills} />
        </div>
      </div>
      <aside className="discovery-ranking" aria-label={t("Today on GitHub")}>
        <GithubRanking transport={transport} />
      </aside>
    </div>
  );
}
