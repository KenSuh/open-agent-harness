// 한국어: 화면 언어 계층 — 영어 원문을 메시지 ID 로 쓰고 한국어 사전(ko.ts)에서 찾는다. 오프라인 전용이며 프로젝트 데이터를 어디에도 보내지 않는다.
import { Fragment, createContext, useContext, type ReactNode } from "react";
import { ko, koAround } from "./ko";

/** An English sentence of the app's own UI. Only sentences that have a Korean entry can be shown. */
export type MessageId = keyof typeof ko;

export type Locale = "en" | "ko";

/** What the person chose: follow the system, or one language. Core keeps it as `ui.language`. */
export type LanguageChoice = "auto" | Locale;

export type MessageParams = Readonly<Record<string, string | number>>;

/** The text of a message in the current language; `{name}` in it becomes `params.name`. */
export type Translate = (id: MessageId, params?: MessageParams) => string;

export interface I18n {
  readonly locale: Locale;
  readonly t: Translate;
  /**
   * For a sentence another program wrote (core's status text, for one): its Korean text when the dictionary has
   * exactly that sentence, or that sentence written around a value such as a folder; otherwise the sentence as it
   * came. Nothing is guessed and nothing is sent anywhere.
   */
  readonly loose: (text: string) => string;
}

const PLACEHOLDER = /\{(\w+)\}/g;

function fill(text: string, params?: MessageParams): string {
  if (!params) return text;
  return text.replace(PLACEHOLDER, (whole, name: string) => (Object.hasOwn(params, name) ? String(params[name]) : whole));
}

const ENGLISH: I18n = { locale: "en", t: (id, params) => fill(id, params), loose: (text) => text };

/** A sentence another program writes around values: how to recognise it, and its Korean text. */
interface Around {
  readonly match: RegExp;
  /** The names of the values, in the order the English sentence has them. */
  readonly names: readonly string[];
  readonly korean: string;
}

const AROUND: readonly Around[] = Object.entries(koAround).map(([english, korean]) => {
  // Split on the places: the odd pieces are their names, the even ones must be there word for word.
  const pieces = english.split(/\{(\w+)\}/);
  const names = pieces.filter((_, index) => index % 2 === 1);
  const source = pieces
    .map((piece, index) => (index % 2 === 1 ? "(.+?)" : piece.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")))
    .join("");
  return { match: new RegExp(`^${source}$`, "s"), names, korean };
});

/** The Korean sentence for one written around values, with the values found in it; `null` for any other sentence. */
function around(text: string): { korean: string; values: Record<string, string> } | null {
  for (const entry of AROUND) {
    const found = entry.match.exec(text);
    if (found) {
      return {
        korean: entry.korean,
        values: Object.fromEntries(entry.names.map((name, index) => [name, found[index + 1] ?? ""])),
      };
    }
  }
  return null;
}

const KOREAN: I18n = {
  locale: "ko",
  t: (id, params) => fill(ko[id], params),
  loose: (text) => {
    if (Object.hasOwn(ko, text)) return ko[text as MessageId];
    const found = around(text);
    return found ? fill(found.korean, found.values) : text;
  },
};

export function i18nFor(locale: Locale): I18n {
  return locale === "ko" ? KOREAN : ENGLISH;
}

export function languageChoiceOf(value: unknown): LanguageChoice {
  return value === "en" || value === "ko" ? value : "auto";
}

/** The languages the system asks for, most wanted first. */
export function systemLanguages(): readonly string[] {
  if (typeof navigator === "undefined") return [];
  if (navigator.languages && navigator.languages.length > 0) return navigator.languages;
  return navigator.language ? [navigator.language] : [];
}

/**
 * Auto follows the system's first language: Korean when its primary subtag is exactly `ko` (ko, ko-KR), English
 * for every other one. A tag that only starts with those letters, such as kok-IN (Konkani), is not Korean.
 */
export function resolveLocale(choice: LanguageChoice, system: readonly string[]): Locale {
  if (choice !== "auto") return choice;
  const primary = (system[0] ?? "").trim().toLowerCase().split(/[-_]/)[0];
  return primary === "ko" ? "ko" : "en";
}

const I18nContext = createContext<I18n>(ENGLISH);

export function I18nProvider({ locale, children }: { locale: Locale; children: ReactNode }) {
  return <I18nContext value={i18nFor(locale)}>{children}</I18nContext>;
}

export function useI18n(): I18n {
  return useContext(I18nContext);
}

export function useT(): Translate {
  return useContext(I18nContext).t;
}

/**
 * A sentence core wrote in English. English shows it as it is. Korean shows the dictionary's sentence when core's
 * sentence is in it word for word, or is one the dictionary knows around a value: the value is then shown as it
 * came. Otherwise `lead` (what the machine code beside it means) and then core's own sentence, marked as English so
 * that a screen reader reads it as English.
 */
export function CoreText({ text, lead }: { text: string; lead?: MessageId }): ReactNode {
  const { locale, t } = useContext(I18nContext);
  if (locale === "en") return text;
  if (Object.hasOwn(ko, text)) return ko[text as MessageId];
  const found = around(text);
  if (found) {
    return rich(
      found.korean,
      Object.fromEntries(
        Object.entries(found.values).map(([name, value]) => [name, <span translate="no">{value}</span>]),
      ),
    );
  }
  return (
    <>
      {lead ? `${t(lead)} ` : null}
      <span className="core-text" lang="en">
        {text}
      </span>
    </>
  );
}

/**
 * Puts nodes into a translated sentence. `{name}` becomes `parts.name`, for a command or a path inside a sentence.
 * `{name|words}` hands the sentence's own words to `parts.name`, so each language marks the words it stresses.
 */
export function rich(
  text: string,
  parts: Readonly<Record<string, ReactNode | ((words: string) => ReactNode)>>,
): ReactNode[] {
  return text.split(/(\{\w+(?:\|[^{}]*)?\})/).map((piece, index) => {
    const found = /^\{(\w+)(?:\|([^{}]*))?\}$/.exec(piece);
    if (!found || !Object.hasOwn(parts, found[1]!)) return piece;
    const part = parts[found[1]!];
    return <Fragment key={index}>{typeof part === "function" ? part(found[2] ?? "") : part}</Fragment>;
  });
}
