// 한국어: 시작 화면의 시작 스킬 설치 — Claude Code·Codex 별로 상태를 보이고 명시적 설치·다시 시도만 한다(기존 복사본은 그대로 둔다).
import { useCallback, useEffect, useRef, useState } from "react";
import type { ErrorDto } from "./contract";
import { Icon } from "./icons";
import { CoreText, useT, type MessageId } from "./i18n";
import { Seal, type SealTone } from "./page-head";
import { STARTER_ENGINES, type StarterEngine, type StarterSkillGroupDto, type StarterSkillStatus } from "./starterSkills";
import { toErrorDto, type Transport } from "./transport/types";

const ENGINE_NAME: Record<StarterEngine, string> = { claude: "Claude Code", codex: "Codex" };
const STATUS_TEXT: Record<StarterSkillStatus, MessageId> = {
  present: "Installed",
  missing: "Not installed",
  occupied: "Name in use, kept as it is",
};
const STATUS_TONE: Record<StarterSkillStatus, SealTone> = { present: "ok", missing: "idle", occupied: "warn" };

type Groups = { phase: "loading" } | { phase: "ready"; groups: StarterSkillGroupDto[] } | { phase: "error"; error: ErrorDto };
/** Per engine: the install running, and the error of the last try (cleared when the next try starts). */
type Attempt = { busy: boolean; error: ErrorDto | null };

const IDLE: Attempt = { busy: false, error: null };

/** Installs nothing by itself: the status is only read, and each install is one press for one engine. */
export function StarterSkills({ transport }: { transport: Transport }) {
  const t = useT();
  const [read, setRead] = useState<Groups>({ phase: "loading" });
  const [attempts, setAttempts] = useState<Partial<Record<StarterEngine, Attempt>>>({});
  const ticket = useRef(0);
  const live = useRef(true);

  const load = useCallback(() => {
    const mine = ++ticket.current;
    setRead({ phase: "loading" });
    transport.starterSkillsStatus().then(
      (groups) => { if (live.current && mine === ticket.current) setRead({ phase: "ready", groups }); },
      (raw: unknown) => { if (live.current && mine === ticket.current) setRead({ phase: "error", error: toErrorDto(raw) }); },
    );
  }, [transport]);

  useEffect(() => {
    live.current = true;
    load();
    return () => { live.current = false; ticket.current += 1; };
  }, [load]);

  const install = (engine: StarterEngine) => {
    if (attempts[engine]?.busy) return;
    setAttempts((now) => ({ ...now, [engine]: { busy: true, error: null } }));
    transport.installStarterSkills({ engine }).then(
      (group) => {
        if (!live.current) return;
        setRead((now) => (now.phase === "ready"
          ? { phase: "ready", groups: [...now.groups.filter((item) => item.engine !== engine), group] }
          : { phase: "ready", groups: [group] }));
        setAttempts((now) => ({ ...now, [engine]: IDLE }));
      },
      (raw: unknown) => { if (live.current) setAttempts((now) => ({ ...now, [engine]: { busy: false, error: toErrorDto(raw) } })); },
    );
  };

  return (
    <section className="sect starter-skills" id="starter-skills" aria-labelledby="starter-skills-title">
      <h2 id="starter-skills-title">{t("Starter skills")}</h2>
      <p>{t("Four starter skills for Claude Code and Codex, copied from this app without any download. A skill you already have is kept as it is.")}</p>
      {read.phase === "loading" ? <p className="muted" role="status">{t("Reading the starter skills…")}</p> : null}
      {read.phase === "error" ? (
        <div className="status-error" role="alert" data-starter="error">
          <p><span translate="no">{read.error.code}</span>: <CoreText text={read.error.message} /></p>
          <button type="button" className="btn" onClick={load}>{t("Retry")}</button>
        </div>
      ) : null}
      {read.phase === "ready" ? (
        <ul className="ledger starter-groups">
          {STARTER_ENGINES.map((engine) => {
            const group = read.groups.find((item) => item.engine === engine);
            return group ? (
              <GroupRow key={engine} group={group} attempt={attempts[engine] ?? IDLE} onInstall={() => install(engine)} />
            ) : null;
          })}
        </ul>
      ) : null}
    </section>
  );
}

function GroupRow({ group, attempt, onInstall }: { group: StarterSkillGroupDto; attempt: Attempt; onInstall: () => void }) {
  const t = useT();
  const missing = group.skills.filter((skill) => skill.status === "missing").length;
  const occupied = group.skills.some((skill) => skill.status === "occupied");
  // Retry only after a try that did not finish; an untouched missing skill offers Install.
  const retry = attempt.error !== null;
  return (
    <li data-starter-engine={group.engine}>
      <span className="glyph"><Icon name="bot" /></span>
      <div className="what">
        <strong translate="no">{ENGINE_NAME[group.engine]}</strong>
        <ul className="starter-skills-list">
          {group.skills.map((skill) => (
            <li key={skill.name} data-starter-skill={skill.name} data-status={skill.status}>
              <code translate="no">{skill.name}</code>{" "}
              <Seal tone={STATUS_TONE[skill.status]}>{t(STATUS_TEXT[skill.status])}</Seal>
            </li>
          ))}
        </ul>
        {occupied ? <p className="muted">{t("A name in use is left untouched. Move or rename that folder yourself, then read again.")}</p> : null}
        {attempt.error ? (
          <p className="status-error" role="alert">
            <span translate="no">{attempt.error.code}</span>: <CoreText text={attempt.error.message} />
          </p>
        ) : null}
      </div>
      <div className="side">
        {missing > 0 ? (
          <button type="button" className="btn" data-starter-install={group.engine} disabled={attempt.busy} onClick={onInstall}>
            {attempt.busy ? t("Installing…") : retry ? t("Retry") : t("Install")}
          </button>
        ) : null}
      </div>
    </li>
  );
}
