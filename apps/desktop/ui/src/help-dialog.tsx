// 한국어: 설명 끝의 `!` 안내 — 같은 창 안의 대화상자로 예시 그림 한 장과 세 단계를 보여 준다. 초점은 제목으로 가고 Esc·닫기로 연 버튼에 돌아간다.
import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useT, type MessageId, type Translate } from "./i18n";

/** The topics a `!` button explains. Each has one example picture and at most three written steps. */
export type HelpTopic = "wiki-search" | "impact-evidence";

interface Help {
  /** The button's accessible name: what it explains. */
  readonly label: MessageId;
  readonly title: MessageId;
  readonly caption: MessageId;
  readonly steps: readonly [MessageId, MessageId, MessageId];
  /** A fact that belongs with the steps but is not one of them. */
  readonly note?: MessageId;
  readonly picture: (t: Translate) => ReactNode;
}

const HELP: Record<HelpTopic, Help> = {
  "wiki-search": {
    label: "Help: searching the wiki",
    title: "Find a note in the wiki",
    caption: "Example: searching the sample project's wiki for “release”.",
    steps: [
      "Type a word such as “release” and choose Search notes.",
      "Pick a result. It shows the line where the word appears.",
      "Open the note to read it and follow its links.",
    ],
    note: "Text search needs only the wiki folder. It reads the notes as they are now, committed or not.",
    picture: (t) => <WikiPicture t={t} />,
  },
  "impact-evidence": {
    label: "Help: reading the Impact Map",
    title: "See what a file touches",
    caption: "Example: the sample project's payment file and the gate that checks it.",
    steps: [
      "Type a file path, or a table such as db_table:orders, and choose Show connections.",
      "Read the groups: confirmed, linked and possible.",
      "Pick a row. It shows the file and line that prove the connection.",
    ],
    picture: (t) => <ImpactPicture t={t} />,
  },
};

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * A small `!` at the end of a sentence. It opens the topic's help in a dialog of this window: nothing is read, sent or
 * started, and closing it returns focus here.
 */
export function HelpButton({ topic }: { topic: HelpTopic }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button
        ref={opener}
        type="button"
        className="help-mark"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={t(HELP[topic].label)}
        data-help={topic}
        onClick={() => setOpen(true)}
      >
        <span aria-hidden="true">!</span>
      </button>
      {open ? (
        <HelpDialog
          topic={topic}
          onClose={() => {
            setOpen(false);
            opener.current?.focus();
          }}
        />
      ) : null}
    </>
  );
}

function HelpDialog({ topic, onClose }: { topic: HelpTopic; onClose: () => void }) {
  const t = useT();
  const titleId = useId();
  const box = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const help = HELP[topic];
  useEffect(() => {
    title.current?.focus();
  }, []);
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key !== "Tab" || !box.current) return;
    // Focus stays inside the dialog while it is open.
    const items = Array.from(box.current.querySelectorAll<HTMLElement>(FOCUSABLE));
    if (items.length === 0) return;
    const first = items[0]!;
    const last = items[items.length - 1]!;
    const at = document.activeElement;
    if (event.shiftKey && (at === first || at === title.current)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && at === last) {
      event.preventDefault();
      first.focus();
    }
  };
  return createPortal(
    <div
      className="help-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div ref={box} className="help-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} data-help-dialog={topic} onKeyDown={onKeyDown}>
        <h2 id={titleId} ref={title} tabIndex={-1}>
          {t(help.title)}
        </h2>
        <figure className="help-figure">
          {help.picture(t)}
          <figcaption className="muted">{t(help.caption)}</figcaption>
        </figure>
        <ol className="help-steps">
          {help.steps.map((step) => (
            <li key={step}>{t(step)}</li>
          ))}
        </ol>
        {help.note ? <p className="muted help-note">{t(help.note)}</p> : null}
        <div className="help-actions">
          <button type="button" className="tool-save" data-help-close onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/** A numbered mark on a picture, the same number as the written step. */
function Mark({ x, y, n }: { x: number; y: number; n: number }) {
  return (
    <g className="ill-mark">
      <circle cx={x} cy={y} r={10} />
      <text x={x} y={y + 4} textAnchor="middle">{n}</text>
    </g>
  );
}

/** The window frame both pictures are drawn in: the app's own surface, border and text colours. */
function Frame({ t, page, children }: { t: Translate; page: MessageId; children: ReactNode }) {
  return (
    <svg className="help-picture" viewBox="0 0 520 250" aria-hidden="true" focusable="false">
      <rect className="ill-frame" x="1" y="1" width="518" height="248" rx="8" />
      <rect className="ill-bar" x="1" y="1" width="518" height="26" rx="8" />
      <rect className="ill-bar" x="1" y="15" width="518" height="12" />
      <text className="ill-bar-text" x="16" y="19">{t(page)}</text>
      {children}
    </svg>
  );
}

function WikiPicture({ t }: { t: Translate }) {
  return (
    <Frame t={t} page="Wiki">
      <rect className="ill-field" x="16" y="42" width="196" height="28" rx="5" />
      <text className="ill-text" x="28" y="61">{t("release")}</text>
      <rect className="ill-primary" x="220" y="42" width="104" height="28" rx="5" />
      <text className="ill-primary-text" x="272" y="61" textAnchor="middle">{t("Search notes")}</text>
      <Mark x={334} y={56} n={1} />
      <rect className="ill-row ill-chosen" x="16" y="86" width="308" height="52" rx="5" />
      <text className="ill-strong" x="28" y="106">{t("decisions/2026-release-plan.md")}</text>
      <text className="ill-muted" x="28" y="126">{t("Line 3: The release moves to the first week of March.")}</text>
      <Mark x={334} y={112} n={2} />
      <rect className="ill-row" x="16" y="146" width="308" height="40" rx="5" />
      <text className="ill-strong" x="28" y="170">index.md</text>
      <rect className="ill-card" x="356" y="42" width="148" height="190" rx="6" />
      <text className="ill-strong" x="368" y="64">{t("2026 release plan")}</text>
      <rect className="ill-line" x="368" y="76" width="122" height="6" rx="3" />
      <rect className="ill-line" x="368" y="90" width="104" height="6" rx="3" />
      <rect className="ill-line" x="368" y="104" width="116" height="6" rx="3" />
      <text className="ill-muted" x="368" y="134">{t("Links")}</text>
      <text className="ill-link" x="368" y="154">index.md</text>
      <text className="ill-link" x="368" y="174">{t("meeting-notes.md")}</text>
      <rect className="ill-secondary" x="368" y="192" width="124" height="26" rx="5" />
      <text className="ill-text" x="430" y="210" textAnchor="middle">{t("Open note")}</text>
      <Mark x={500} y={180} n={3} />
    </Frame>
  );
}

function ImpactPicture({ t }: { t: Translate }) {
  return (
    <Frame t={t} page="Impact Map">
      <rect className="ill-field" x="16" y="42" width="196" height="28" rx="5" />
      <text className="ill-text" x="28" y="61">src/checkout/payment.ts</text>
      <rect className="ill-primary" x="220" y="42" width="120" height="28" rx="5" />
      <text className="ill-primary-text" x="280" y="61" textAnchor="middle">{t("Show connections")}</text>
      <Mark x={350} y={56} n={1} />
      <text className="ill-muted" x="16" y="96">{t("Confirmed · 2")}</text>
      <rect className="ill-row ill-chosen" x="16" y="104" width="308" height="30" rx="5" />
      <text className="ill-strong" x="28" y="124">GATES.md · 12</text>
      <rect className="ill-row" x="16" y="140" width="308" height="30" rx="5" />
      <text className="ill-strong" x="28" y="160">.github/workflows/test.yml · 41</text>
      <text className="ill-muted" x="16" y="194">{t("Linked · 60")}</text>
      <rect className="ill-row" x="16" y="202" width="308" height="30" rx="5" />
      <text className="ill-strong" x="28" y="222">src/orders/module-00.ts · 3</text>
      <Mark x={334} y={100} n={2} />
      <rect className="ill-card" x="356" y="104" width="148" height="128" rx="6" />
      <text className="ill-muted" x="368" y="126">{t("Evidence")}</text>
      <text className="ill-strong" x="368" y="148">GATES.md</text>
      <text className="ill-text" x="368" y="168">{t("Line 12")}</text>
      <text className="ill-muted" x="368" y="190">{t("G3 payment check")}</text>
      <Mark x={500} y={98} n={3} />
    </Frame>
  );
}
