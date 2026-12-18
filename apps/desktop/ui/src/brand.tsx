// 한국어: 제공자 표식·OAH 기능 그림·워드마크를 한곳에서 묶는다 — 화면은 이 컴포넌트로만 그림을 쓰고 출처는 assets/ATTRIBUTION.md 에 있다.
import type { AgentId } from "./contract";
import { isAgentId } from "./agentIdentity";
import claude from "./assets/agents/claude.png";
import codex from "./assets/agents/codex.png";
import gemini from "./assets/agents/gemini.png";
import copilot from "./assets/agents/copilot.svg";
import opencode from "./assets/agents/opencode.png";
import antigravity from "./assets/agents/antigravity.png";
import cursor from "./assets/agents/cursor.png";
import grok from "./assets/agents/grok.svg";
import folder from "./assets/function/folder.svg";
import wiki from "./assets/function/wiki.svg";
import impact from "./assets/function/impact.svg";
import lease from "./assets/function/lease.svg";
import gates from "./assets/function/gates.svg";
import jev from "./assets/function/jev.svg";
import { useId } from "react";

const AGENT_MARKS: Readonly<Record<AgentId, string>> = { claude, codex, gemini, copilot, opencode, antigravity, cursor, grok };

/** The OAH feature artwork, one per feature. */
export type Feature = "folder" | "wiki" | "impact" | "lease" | "gates" | "jev";
const FEATURE_ART: Readonly<Record<Feature, string>> = { folder, wiki, impact, lease, gates, jev };

/**
 * A provider's own mark beside its name. Decorative: the product name is always written next to it, so the image
 * has no text of its own. An agent name OAH does not know gets no picture rather than a wrong one.
 */
export function AgentMark({ agent, size = 18 }: { agent: string; size?: number }) {
  if (!isAgentId(agent)) return null;
  const fill = MARK_FILL[agent];
  return (
    <span className="agent-mark" data-agent={agent} style={{ width: size, height: size }}>
      <img src={AGENT_MARKS[agent]} alt="" width={size} height={size} draggable={false}
        style={fill ? { transform: `scale(${fill})` } : undefined} />
    </span>
  );
}

/**
 * These three files keep the provider's tile 9 px inside a 96 px canvas; scaled by 96 / 78 the tile fills the
 * mark's box, and the box's rounded clip trims the rest, so no empty ring shows around them.
 */
const MARK_FILL: Partial<Record<AgentId, number>> = { gemini: 96 / 78, opencode: 96 / 78, antigravity: 96 / 78 };

/** One feature's artwork, decorative beside a written heading. */
export function FeatureArt({ feature, size = 40 }: { feature: Feature; size?: number }) {
  return <img className="feature-art" src={FEATURE_ART[feature]} alt="" width={size} height={size} draggable={false} data-feature={feature} />;
}

/**
 * The OAH wordmark from the design workshop (`oah-wordmark.svg`), drawn inline so it takes the surrounding text colour;
 * the orange point stays orange. The product name is written beside it, so it is decorative.
 */
export function Wordmark({ height = 18 }: { height?: number }) {
  const id = useId().replace(/:/g, "");
  const ma = "wm-ma-" + id;
  const mo = "wm-mo-" + id;
  const box = { x: -114.5, y: -196, width: 607, height: 310.5 };
  return (
    <svg className="wordmark" viewBox="-114.5 -196 607 310.5" height={height} width={(height * 607) / 310.5} aria-hidden="true" focusable="false" fill="none" stroke="currentColor" strokeWidth={21}>
      <defs>
        <mask id={ma} maskUnits="userSpaceOnUse" {...box}>
          <rect {...box} fill="#fff" stroke="none" />
          <path d="M40.8 -91.3A100 100 0 0 1 94.9 -31.5" fill="none" stroke="#000" strokeWidth={35} />
        </mask>
        <mask id={mo} maskUnits="userSpaceOnUse" {...box}>
          <rect {...box} fill="#fff" stroke="none" />
          <path d="M53.1 31.5A100 100 0 0 0 107.2 91.3" fill="none" stroke="#000" strokeWidth={35} />
        </mask>
      </defs>
      <circle cx={0} cy={0} r={100} mask={`url(#${mo})`} />
      <g mask={`url(#${ma})`}>
        <circle cx={148} cy={0} r={100} />
      </g>
      <path d="M248 -110.5V110.5" />
      <path d="M310 -192V110.5" />
      <path d="M310 -16A84 84 0 0 1 478 -16V110.5" />
      <circle fill="#dc5634" stroke="none" cx={74} cy={0} r={10.1} />
    </svg>
  );
}
