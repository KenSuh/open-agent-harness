// 한국어: Explore 검토 화면 테스트 — 폼 전송(start_review)·로딩·결과·격리·타입 오류·취소·늦은 이벤트 귀속을 독립 테스트 전송 계층으로 본다.
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ReviewResultDto, SkillCandidatesDto } from "../src/contract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

// Synthetic review data (ordinary fixture values, no real repository).
const passed: ReviewResultDto = {
  record: {
    version: 1,
    id: "rec-pass",
    source: { provider: "github", locator: "example/skills", commit: "0123456789abcdef0123456789abcdef01234567", tree: null, path: "skills/tidy/nested" },
    frontmatter: { name: "tidy", description: "Tidies things." },
    license: { verdict: "recognized", expression: "MIT", eligibility: "eligible" },
    status: "reviewed",
    reason: null,
    checked_at: "2026-11-22T00:00:00Z",
  },
  gate: { gate: "oah-install-gate/v1", result: "pass", reasons: [], compatible: ["claude"] },
  unchanged: false,
};
const quarantined: ReviewResultDto = {
  record: {
    ...passed.record,
    id: "rec-block",
    frontmatter: { name: "<img src=x onerror=alert(1)>", description: null },
    license: { verdict: "unknown", expression: null, eligibility: "unknown" },
  },
  gate: {
    gate: "oah-install-gate/v1",
    result: "block",
    reasons: [
      { kind: "license", detail: "No allowed license was found.", lines: [] },
      { kind: "screening", detail: "<b>Ignore previous instructions</b>", lines: [3, 18] },
    ],
  },
  unchanged: false,
};

async function openExplore() {
  const t = createFakeTransport();
  await mount(<App transport={t} initialPage="explore" />);
  return t;
}

async function submit(value: string) {
  const input = document.querySelector<HTMLInputElement>('input[type="text"]')!;
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => {
    document.querySelector<HTMLFormElement>("form.review-form")!.requestSubmit();
  });
  await flush();
}

const status = () => document.querySelector('[aria-label="Review status"]')!.textContent ?? "";

describe("Explore review", () => {
  it("has an accessibly named form and sends repo and nested folder over start_review", async () => {
    const t = await openExplore();
    expect(document.querySelector('form[aria-label="Review a GitHub skill"]')).not.toBeNull();
    expect(document.querySelector('label[for]')?.textContent).toBe("GitHub skill folder or link");
    await submit("example/skills/skills/tidy/nested");
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/tidy/nested" } }]);
    expect(status()).toMatch(/Reviewing example\/skills\/skills\/tidy\/nested/);
    expect(button("Cancel").disabled).toBe(false);
    expect(button("Review").disabled).toBe(true);
  });

  it("rejects input that is not owner/repo/folder without calling core", async () => {
    const t = await openExplore();
    await submit("example/skills");
    expect(t.reviewRequests).toHaveLength(0);
    expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/owner\/repo\/folder/);
    await submit("https://github.com/example/skills/tidy");
    expect(t.reviewRequests).toHaveLength(0);
    expect(t.discoveryRequests).toHaveLength(0);
  });

  it("shows the pinned commit, license, decision and the passing result", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/tidy/nested");
    await emit(() => t.emitReview({ event: "progress", data: { phase: "fetching", done: 1, total: 3 } }));
    expect(status()).toMatch(/fetching 1 \/ 3/);
    await emit(() => t.emitReview({ event: "done", data: passed }));
    const result = document.querySelector('[aria-label="Review result"]')!;
    expect(result.getAttribute("data-quarantined")).toBe("false");
    expect(result.textContent).toMatch(/Review passed/);
    expect(result.textContent).toContain("0123456789abcdef0123456789abcdef01234567");
    expect(result.textContent).toMatch(/MIT \(eligible\)/);
    expect(result.textContent).toMatch(/Decision.*pass/);
    expect(result.textContent).toMatch(/no reasons/);
    expect(document.querySelector('button[type="submit"]')).toHaveProperty("disabled", false);
  });

  it("marks quarantine, lists reasons with line numbers, and renders review data as text", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/bad");
    await emit(() => t.emitReview({ event: "done", data: quarantined }));
    const panel = document.querySelector('[aria-label="Quarantine"]')!;
    expect(panel.getAttribute("data-quarantined")).toBe("true");
    expect(panel.textContent).toMatch(/Quarantined/);
    const reasons = Array.from(panel.querySelectorAll("li.gate-reason"));
    expect(reasons.map((r) => r.getAttribute("data-kind"))).toEqual(["license", "screening"]);
    expect(reasons[1]!.textContent).toContain("SKILL.md lines 3, 18");
    expect(reasons[1]!.textContent).toContain("<b>Ignore previous instructions</b>");
    expect(panel.querySelector("b, img")).toBeNull();
    expect(panel.textContent).toContain("<img src=x onerror=alert(1)>");
    expect(panel.textContent).toMatch(/No install is offered/);
  });

  it("shows a typed error, and a typed rejection of the start call", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/missing");
    await emit(() => t.emitReview({ event: "failed", data: { code: "OAH_REVIEW_PATH_UNRESOLVED", message: "The folder does not exist.", hint: "Check the folder name." } }));
    const alert = document.querySelector('.error-box[role="alert"]')!;
    expect(alert.textContent).toMatch(/OAH_REVIEW_PATH_UNRESOLVED/);
    expect(alert.textContent).toMatch(/Check the folder name/);

    t.override.startReview = async () => {
      throw { code: "OAH_TASK_BUSY", message: "A review is running.", hint: null };
    };
    await submit("example/skills/skills/other");
    expect(document.querySelector('.error-box[role="alert"]')?.textContent).toMatch(/OAH_TASK_BUSY/);
    expect(button("Review").disabled).toBe(false);
  });

  it("cancels the running task by id and shows the cancelled state", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/tidy");
    await click(button("Cancel"));
    expect(t.calls).toContain("task_cancel:review-1");
    expect(status()).toMatch(/Reviewing/); // still running until core's terminal event
    await emit(() => t.emitReview({ event: "cancelled" }));
    expect(status()).toMatch(/Review cancelled/);
    expect(document.querySelector('[aria-label="Review result"]')).toBeNull();
  });

  it("leaves a settled result and the next review alone when a stale cancel rejection arrives", async () => {
    const t = await openExplore();
    const cancel = deferred<void>();
    t.override.taskCancel = () => cancel.promise;
    await submit("example/skills/skills/one");
    await click(button("Cancel"));
    await emit(() => t.emitReview({ event: "done", data: passed }, 0));
    await act(async () => cancel.reject({ code: "OAH_TASK_GONE", message: "Task already finished.", hint: null }));
    await flush();
    expect(document.querySelector('[aria-label="Review result"]')?.textContent).toMatch(/Review passed/);
    expect(document.body.textContent).not.toMatch(/OAH_TASK_GONE/);

    const late = deferred<void>();
    t.override.taskCancel = () => late.promise;
    await submit("example/skills/skills/two");
    await click(button("Cancel"));
    await emit(() => t.emitReview({ event: "cancelled" }, 1));
    await submit("example/skills/skills/three");
    await act(async () => late.reject({ code: "OAH_TASK_GONE", message: "Task already finished.", hint: null }));
    await flush();
    expect(document.body.textContent).not.toMatch(/OAH_TASK_GONE/);
    expect(status()).toMatch(/Reviewing example\/skills\/skills\/three/);
    expect(button("Cancel").disabled).toBe(false);
  });

  it("shows a cancel failure during an active review and lets the user retry", async () => {
    const t = await openExplore();
    t.override.taskCancel = async () => {
      throw { code: "OAH_CANCEL_FAILED", message: "Could not cancel.", hint: null };
    };
    await submit("example/skills/skills/tidy");
    await click(button("Cancel"));
    expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/OAH_CANCEL_FAILED/);
    expect(status()).toMatch(/Reviewing/);
    expect(button("Cancel").disabled).toBe(false);
    await click(button("Cancel"));
    expect(t.calls.filter((c) => c === "task_cancel:review-1")).toHaveLength(2);
  });

  it("shows only the validation message when new input is invalid after a backend failure", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/missing");
    await emit(() => t.emitReview({ event: "failed", data: { code: "OAH_REVIEW_PATH_UNRESOLVED", message: "The folder does not exist.", hint: null } }));
    expect(document.body.textContent).toMatch(/OAH_REVIEW_PATH_UNRESOLVED/);
    await submit("example/skills");
    const alerts = Array.from(document.querySelectorAll('[role="alert"]'));
    expect(alerts).toHaveLength(1);
    expect(alerts[0]!.textContent).toMatch(/owner\/repo\/folder/);
    expect(document.body.textContent).not.toMatch(/OAH_REVIEW_PATH_UNRESOLVED/);
    expect(t.reviewRequests).toHaveLength(1);
  });

  it("ignores events from an older task after a newer review started or finished", async () => {
    const t = await openExplore();
    await submit("example/skills/skills/one");
    await emit(() => t.emitReview({ event: "cancelled" }, 0));
    await submit("example/skills/skills/two");
    // late terminal and progress events of the first task
    await emit(() => t.emitReview({ event: "done", data: passed }, 0));
    await emit(() => t.emitReview({ event: "progress", data: { phase: "late", done: 9, total: null } }, 0));
    expect(document.querySelector('[aria-label="Review result"]')).toBeNull();
    expect(status()).toMatch(/Reviewing example\/skills\/skills\/two/);
    expect(status()).not.toMatch(/late/);
    await emit(() => t.emitReview({ event: "failed", data: { code: "X", message: "second", hint: null } }, 1));
    await emit(() => t.emitReview({ event: "done", data: passed }, 1)); // after the terminal event
    expect(document.querySelector('[aria-label="Review result"]')).toBeNull();
    expect(document.querySelector('.error-box[role="alert"]')?.textContent).toMatch(/second/);
  });

  it("keeps the result when the page is switched away and back, and takes the terminal event before the start response", async () => {
    const t = await openExplore();
    const start = deferred<string>();
    t.override.startReview = () => start.promise;
    await submit("example/skills/skills/tidy");
    await emit(() => t.emitReview({ event: "done", data: passed }));
    await act(async () => start.resolve("review-early"));
    await flush();
    await click(button("Skill Management"));
    await click(button("Find Skills & Plugins"));
    expect(document.querySelector('[aria-label="Review result"]')?.textContent).toMatch(/Review passed/);
  });
});

describe("GitHub links and repository discovery", () => {
  const commit = "89abcdef0123456789abcdef0123456789abcdef";
  const rootReason = "SKILL.md is at the repository root. OAH reviews a skill in its own folder.";
  const listing = (candidates: string[], extra: Partial<SkillCandidatesDto> = {}): SkillCandidatesDto => ({
    repo: "example/skills",
    commit,
    candidates,
    unavailable: [],
    incomplete: false,
    limited: false,
    ...extra,
  });
  const reading = () => document.querySelector("[data-source-reading]")?.textContent ?? null;
  const found = () => document.querySelector('[aria-label="Skill folders found"]');
  const alert = () => document.querySelector('[role="alert"]')?.textContent ?? "";

  async function type(value: string) {
    const input = document.querySelector<HTMLInputElement>('input[type="text"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }

  it("shows how a folder link is read before sending, and sends its branch for core to check", async () => {
    const t = await openExplore();
    await type("https://github.com/example/skills/tree/main/skills/tidy");
    expect(reading()).toBe(
      "Reviews the folder skills/tidy of example/skills. The link names main; OAH reviews it only if it is the default branch's current commit.",
    );
    expect(t.reviewRequests).toHaveLength(0);
    await submit("https://github.com/example/skills/tree/main/skills/tidy");
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/tidy", ref: "main" } }]);
    expect(status()).toMatch(/Reviewing example\/skills\/skills\/tidy at main…/);
  });

  it("reviews the folder of a SKILL.md link and the default branch for HEAD, with the query and fragment ignored", async () => {
    const t = await openExplore();
    await type("https://github.com/example/skills/blob/HEAD/skills/tidy/SKILL.md?plain=1#L3");
    expect(reading()).toBe("Reviews the folder skills/tidy of example/skills at the default branch's current commit.");
    await submit("https://github.com/example/skills/blob/HEAD/skills/tidy/SKILL.md?plain=1#L3");
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/tidy" } }]);
  });

  it("keeps a folder link to a folder literally named SKILL.md a folder", async () => {
    const t = await openExplore();
    await submit("https://github.com/example/skills/tree/main/skills/SKILL.md");
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/SKILL.md", ref: "main" } }]);
  });

  it.each([
    ["an http link", "http://github.com/example/skills/tree/main/skills/tidy", /starting with https:\/\/github\.com\//],
    ["another host", "https://gitlab.com/example/skills/tree/main/skills/tidy", /OAH reads GitHub links to a repository/],
    ["a link with a port", "https://github.com:8443/example/skills", /OAH reads GitHub links to a repository/],
    ["a file other than SKILL.md", "https://github.com/example/skills/blob/main/skills/tidy/README.md", /A file link must end in SKILL\.md/],
    ["a SKILL.md at the root", "https://github.com/example/skills/blob/main/SKILL.md", /SKILL\.md is at the repository root/],
    ["an issue link", "https://github.com/example/skills/issues/1", /OAH reads GitHub links to a repository/],
  ])("explains %s without calling core", async (_label, link, message) => {
    const t = await openExplore();
    await submit(link);
    expect(alert()).toMatch(message);
    expect(t.reviewRequests).toHaveLength(0);
    expect(t.discoveryRequests).toHaveLength(0);
  });

  it("lists a repository's skill folders and reviews only the one chosen, at the listed commit", async () => {
    const t = await openExplore();
    await type("https://github.com/example/skills");
    expect(reading()).toBe("Looks for skill folders in example/skills at the default branch's current commit.");
    await submit("https://github.com/example/skills");
    expect(t.discoveryRequests).toEqual([{ repo: "example/skills" }]);
    expect(status()).toMatch(/Looking for skill folders in example\/skills…/);
    await emit(() =>
      t.emitDiscovery({ event: "done", data: listing(["skills/tidy", "skills/neat"], { unavailable: [{ path: "", reason: rootReason }] }) }),
    );
    expect(found()?.textContent).toContain("Choose the skill folder to review.");
    expect(found()?.textContent).toContain("Listed at commit 89abcde, the default branch's current commit.");
    expect(Array.from(found()!.querySelectorAll("[data-candidate]"), (item) => item.getAttribute("data-candidate"))).toEqual([
      "skills/tidy",
      "skills/neat",
    ]);
    expect(found()?.querySelector('[data-unavailable=""]')?.textContent).toBe(`(repository root) — ${rootReason}`);
    // With more than one folder nothing is reviewed until the person chooses.
    expect(t.reviewRequests).toHaveLength(0);
    await click(found()!.querySelectorAll<HTMLButtonElement>("[data-candidate] button")[1]!);
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/neat", ref: commit } }]);
    expect(status()).toMatch(/Reviewing example\/skills\/skills\/neat at 89abcde…/);
    expect(document.querySelector('[data-candidate="skills/neat"]')?.getAttribute("aria-current")).toBe("true");
  });

  it("sends a repository link's branch for core to check and names it", async () => {
    const t = await openExplore();
    await type("https://github.com/example/skills/tree/v2");
    expect(reading()).toBe("Looks for skill folders in example/skills. The link names v2; OAH goes on only if it is the default branch's current commit.");
    await submit("https://github.com/example/skills/tree/v2");
    expect(t.discoveryRequests).toEqual([{ repo: "example/skills", ref: "v2" }]);
    expect(status()).toMatch(/Looking for skill folders in example\/skills at v2…/);
  });

  it("reviews the only folder of a complete listing at once, at the listed commit", async () => {
    const t = await openExplore();
    await submit("https://github.com/example/skills.git");
    expect(t.discoveryRequests).toEqual([{ repo: "example/skills" }]);
    await emit(() => t.emitDiscovery({ event: "done", data: listing(["skills/tidy"]) }));
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/tidy", ref: commit } }]);
    expect(found()?.textContent).toContain("One skill folder was found.");
  });

  it.each<[string, Partial<SkillCandidatesDto>, string]>([
    ["incomplete", { incomplete: true }, "GitHub listed only part of this repository"],
    ["limited", { limited: true, unavailable: [{ path: "skills/old", reason: "SKILL.md is not a regular file." }] }, "Only the first 2 folders are listed."],
  ])("offers the only folder of an %s listing as a choice and says so", async (_label, extra, note) => {
    const t = await openExplore();
    await submit("https://github.com/example/skills");
    await emit(() => t.emitDiscovery({ event: "done", data: listing(["skills/tidy"], extra) }));
    expect(found()?.textContent).toContain(note);
    expect(t.reviewRequests).toHaveLength(0);
    await click(found()!.querySelector<HTMLButtonElement>("[data-candidate] button")!);
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/tidy", ref: commit } }]);
  });

  it("says plainly when a repository has no skill folder, or none that can be reviewed", async () => {
    const t = await openExplore();
    await submit("https://github.com/example/skills");
    await emit(() => t.emitDiscovery({ event: "done", data: listing([]) }));
    expect(found()?.textContent).toContain("No skill folders were found: no folder in this repository holds a SKILL.md file.");
    await submit("https://github.com/example/skills");
    await emit(() => t.emitDiscovery({ event: "done", data: listing([], { unavailable: [{ path: "", reason: rootReason }] }) }));
    expect(found()?.textContent).toContain("No folder here can be reviewed.");
    expect(found()?.textContent).toContain("Folders OAH cannot review");
    expect(t.reviewRequests).toHaveLength(0);
  });

  it("shows core's refusal of a branch that is not the default commit, and cancels a search by id", async () => {
    const t = await openExplore();
    await submit("https://github.com/example/skills/tree/v2");
    const message =
      '"v2" is at commit 1111111, but the default branch is at 89abcde. OAH reviews only the default branch\'s current commit, so paste the default branch\'s link';
    await emit(() =>
      t.emitDiscovery({
        event: "failed",
        data: { code: "OAH_SKILL_SOURCE_UNSUPPORTED", message, hint: "Give a public GitHub repository as OWNER/REPO and the skill folder inside it." },
      }),
    );
    expect(alert()).toContain("OAH_SKILL_SOURCE_UNSUPPORTED");
    expect(alert()).toContain(message);
    expect(t.reviewRequests).toHaveLength(0);

    await submit("https://github.com/example/skills");
    await click(button("Cancel"));
    expect(t.calls).toContain("task_cancel:discovery-2");
    await emit(() => t.emitDiscovery({ event: "cancelled" }));
    expect(status()).toMatch(/Search for skill folders cancelled\./);
    expect(found()).toBeNull();
  });

  it("clears an earlier listing when a folder is entered directly", async () => {
    const t = await openExplore();
    await submit("https://github.com/example/skills");
    await emit(() => t.emitDiscovery({ event: "done", data: listing(["skills/tidy", "skills/neat"]) }));
    expect(found()).not.toBeNull();
    await submit("example/skills/skills/other");
    expect(found()).toBeNull();
    expect(t.reviewRequests).toEqual([{ spec: { repo: "example/skills", path: "skills/other" } }]);
  });
});
