// 한국어: `!` 안내 대화상자 테스트 — 제목으로 초점이 가고 Tab 이 대화상자 안에 머물며, Esc·닫기·바깥 누르기로 닫혀 연 버튼에 초점이 돌아온다. 그림과 같은 번호의 세 단계가 한국어·영어로 같은 뜻을 가진다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import { click, emit, mount, unmount } from "./support/dom";
import { createSyntheticTransport } from "./support/syntheticTransport";

afterEach(async () => {
  await unmount();
});

const rail = (page: string) => click(document.querySelector<HTMLElement>(`.rail-item[data-page="${page}"]`)!);
const dialog = () => document.querySelector<HTMLElement>("[data-help-dialog]");
const mark = (topic: string) => document.querySelector<HTMLButtonElement>(`.help-mark[data-help="${topic}"]`)!;
const steps = () => Array.from(dialog()?.querySelectorAll(".help-steps li") ?? []).map((node) => node.textContent);
const marks = () => Array.from(dialog()?.querySelectorAll(".ill-mark text") ?? []).map((node) => node.textContent);

async function key(name: string, shiftKey = false) {
  const target = (document.activeElement as HTMLElement | null) ?? document.body;
  await emit(() => target.dispatchEvent(new KeyboardEvent("keydown", { key: name, shiftKey, bubbles: true, cancelable: true })));
}

describe("help dialogs", () => {
  it("opens the wiki help in this window with its title focused, and Escape returns to the button", async () => {
    const t = createSyntheticTransport({ opened: true, language: "en" });
    await mount(<App transport={t} />);
    await rail("wiki");
    expect(mark("wiki-search").getAttribute("aria-label")).toBe("Help: searching the wiki");
    expect(mark("wiki-search").getAttribute("aria-haspopup")).toBe("dialog");
    expect(mark("wiki-search").textContent).toBe("!");
    await click(mark("wiki-search"));
    expect(dialog()?.getAttribute("role")).toBe("dialog");
    expect(dialog()?.getAttribute("aria-modal")).toBe("true");
    const title = dialog()!.querySelector("h2")!;
    expect(dialog()?.getAttribute("aria-labelledby")).toBe(title.id);
    expect(document.activeElement).toBe(title);
    expect(title.textContent).toBe("Find a note in the wiki");
    expect(steps()).toEqual([
      "Type a word such as “release” and choose Search notes.",
      "Pick a result. It shows the line where the word appears.",
      "Open the note to read it and follow its links.",
    ]);
    // The picture's numbers are the steps' numbers.
    expect(marks()).toEqual(["1", "2", "3"]);
    expect(dialog()?.querySelector(".help-note")?.textContent).toContain("Text search needs only the wiki folder.");
    await key("Escape");
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(mark("wiki-search"));
  });

  it("keeps Tab inside the dialog and closes on Close or a press outside it", async () => {
    await mount(<App transport={createSyntheticTransport({ opened: true, language: "en" })} />);
    await rail("impact");
    await click(mark("impact-evidence"));
    const close = dialog()!.querySelector<HTMLButtonElement>("[data-help-close]")!;
    await key("Tab");
    close.focus();
    await key("Tab");
    expect(dialog()?.contains(document.activeElement)).toBe(true);
    await click(close);
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(mark("impact-evidence"));
    await click(mark("impact-evidence"));
    const backdrop = document.querySelector<HTMLElement>(".help-backdrop")!;
    await emit(() => backdrop.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })));
    expect(dialog()).toBeNull();
  });

  it("says the same steps in Korean", async () => {
    await mount(<App transport={createSyntheticTransport({ opened: true, language: "ko" })} />);
    await rail("impact");
    expect(mark("impact-evidence").getAttribute("aria-label")).not.toMatch(/[A-Za-z]{4}/);
    await click(mark("impact-evidence"));
    expect(dialog()?.querySelector("h2")?.textContent).toBe("파일이 닿는 곳 보기");
    expect(steps()).toEqual([
      "파일 경로나 db_table:orders 같은 테이블을 입력하고 연결 보기를 누르세요.",
      "확인됨, 연결됨, 가능성 묶음을 차례로 읽으세요.",
      "줄을 고르면 연결의 근거인 파일과 줄 번호가 보입니다.",
    ]);
    expect(dialog()?.querySelector("[data-help-close]")?.textContent).toBe("닫기");
  });
});

describe("page summaries", () => {
  it("say a map that may be out of date in a word, beside the one action", async () => {
    await mount(<App transport={createSyntheticTransport({ opened: true, language: "en" })} />);
    await rail("impact");
    const summary = document.querySelector<HTMLElement>('[data-summary="impact-map"]')!;
    expect(summary.querySelector("[data-chip]")?.textContent).toBe("Out of date");
    expect(summary.querySelector("[data-chip]")?.getAttribute("data-tone")).toBe("warn");
    expect(Array.from(summary.querySelectorAll(".tool-summary-actions button")).map((node) => node.textContent)).toEqual(["Show connections"]);
    await rail("wiki");
    const wiki = document.querySelector<HTMLElement>('[data-summary="wiki"]')!;
    expect(wiki.querySelector("[data-chip]")?.textContent).toBe("Ready to use");
    expect(Array.from(wiki.querySelectorAll(".tool-summary-actions button")).map((node) => node.textContent)).toEqual(["Search notes", "Open index"]);
    // Core's notes are one press away on the page, not gone.
    const notes = document.querySelector<HTMLDetailsElement>('[data-tool="wiki"] details[data-more="notes"]')!;
    expect(notes.open).toBe(false);
    expect(notes.querySelector(".tool-notes")?.textContent).toContain("wiki-guide.md");
  });
});
