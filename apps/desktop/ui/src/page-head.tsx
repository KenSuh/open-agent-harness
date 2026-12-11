// 한국어: Fable 시안의 화면 머리(상징 그림·경로·문장 제목·설명)와 다음 할 일 표(어두운 표 모양 카드)·상태 도장을 한곳에 둔다.
import { createContext, useContext, type ReactNode } from "react";
import { FeatureArt, type Feature } from "./brand";
import { Icon, type IconName } from "./icons";

/** The current place, written above each page title: the open project's name, then the page. */
export const CrumbContext = createContext<readonly string[]>([]);

export function Crumb() {
  const parts = useContext(CrumbContext);
  if (parts.length === 0) return null;
  return (
    <p className="crumb" aria-hidden="true">
      {parts.map((part, index) => (
        <span key={index} translate={index === 0 && parts.length > 1 ? "no" : undefined}>
          {index > 0 ? <span className="crumb-dot"> · </span> : null}
          {part}
        </span>
      ))}
    </p>
  );
}

/**
 * A page's head: its feature art, where it is, one sentence that says what the page answers, and a short lede.
 * The shell's own page title stays the page's level-one heading for assistive technology.
 */
export function PageHead({ feature, title, lede, actions }: { feature?: Feature; title: ReactNode; lede?: ReactNode; actions?: ReactNode }) {
  return (
    <header className="page-head">
      {feature ? (
        <span className="emblem">
          <FeatureArt feature={feature} size={46} />
        </span>
      ) : null}
      <div>
        <Crumb />
        <h2 className="headline">{title}</h2>
        {lede ? <p className="lede">{lede}</p> : null}
      </div>
      {actions ? <div className="page-head-actions">{actions}</div> : null}
    </header>
  );
}

export type LeadTone = "plain" | "warn" | "fail";

/** The page's one next thing, as the dark ticket: what it is, why, then its actions under the perforation. */
export function LeadCard({ feature, icon, title, text, tone = "plain", label, children, note, data }: {
  feature?: Feature;
  icon?: IconName;
  title: ReactNode;
  text?: ReactNode;
  tone?: LeadTone;
  label: string;
  children?: ReactNode;
  note?: ReactNode;
  data?: Record<string, string>;
}) {
  return (
    <section className={"next next-" + tone} aria-label={label} {...data}>
      {feature ? <FeatureArt feature={feature} size={44} /> : icon ? <Icon name={icon} size={44} /> : null}
      <h2>{title}</h2>
      {text ? <p>{text}</p> : null}
      {children || note ? (
        <div className="actions">
          {children}
          {note ? <span className="next-note">{note}</span> : null}
        </div>
      ) : null}
    </section>
  );
}

export type SealTone = "ok" | "warn" | "fail" | "run" | "later" | "idle";
const SEAL_ICON: Record<SealTone, IconName> = { ok: "check", warn: "alert", fail: "x", run: "dots", later: "clock", idle: "ring" };

/** A status stamp: colour, sign and words together, so no one of them carries the meaning alone. */
export function Seal({ tone, children }: { tone: SealTone; children: ReactNode }) {
  return (
    <span className={"seal seal-" + tone} data-seal={tone}>
      <Icon name={SEAL_ICON[tone]} size={13} />
      {children}
    </span>
  );
}

export interface TrackStep {
  readonly key: string;
  readonly label: ReactNode;
  readonly state: "done" | "current" | "blocked" | "todo";
  /** A short line under the step's name, as the design's setup strip shows. */
  readonly detail?: ReactNode;
}

/** The numbered progression of first setup: pick a folder, check agents and rules, then the preparation result. */
export function Track({ steps, label }: { steps: readonly TrackStep[]; label: string }) {
  return (
    <ol className="track" aria-label={label}>
      {steps.map((step) => (
        <li
          key={step.key}
          data-track={step.key}
          className={step.state === "done" ? "done" : step.state === "blocked" ? "blocked" : undefined}
          aria-current={step.state === "current" ? "step" : undefined}
        >
          <strong>{step.label}</strong>
          {step.detail ?? null}
        </li>
      ))}
    </ol>
  );
}
