import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { JevReply } from "../src/jevContract";
import { button, byText, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleJevReply, sampleProject } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const credentialFixture = "fake-key-0000";
const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };

async function openPage(t = createFakeTransport({ project: sampleProject })) {
  await mount(<App transport={t} />);
  await click(button("Project Settings"));
  return t;
}
async function manage(t = createFakeTransport({ project: sampleProject })) {
  await openPage(t);
  await click(button("Review Jev Approvals"));
  return t;
}
/** The project's Jev requests in order. Project Tools reads the status once for its approvals summary; opening the controls reads it again. */
const kinds = (t: { jevRequests: { input: { kind: string } }[] }) => t.jevRequests.map((r) => r.input.kind);
const panel = () => document.getElementById("project-tool-jev-controls");
const feedback = () => panel()?.querySelector(".tool-settings-feedback");
const has = (text: string | RegExp) => byText("button", text) !== null;
const box = (scope: string) => document.getElementById("jev-scope-" + scope) as HTMLInputElement;
const ticked = () => ["impact", "skills", "difficulty", "model"].filter((s) => box(s)?.checked);
const scopeState = (scope: string) => panel()?.querySelector(`[data-scope="${scope}"][data-state]`)?.getAttribute("data-state");
const withStatus = (t: ReturnType<typeof createFakeTransport>, change: Partial<JevReply>) => {
  t.override.projectJevAction = async (req) =>
    req.input.kind === "status"
      ? ({ ...sampleJevReply(req.project_id, "status"), ...change } as JevReply)
      : sampleJevReply(req.project_id, req.input.kind, req.input);
};

describe("Jev device controls (fake transport, no real key or network)", () => {
  it("reads project approval and shared key state when opened", async () => {
    const t = await openPage();
    // The page's approvals summary only reads: the project's status and whether this device has a key.
    expect(t.jevRequests).toEqual([{ project_id: sampleProject.id, input: { kind: "status" } }]);
    expect(t.deviceJevRequests).toEqual([{ kind: "key-state" }]);
    expect(has("Review Jev Approvals")).toBe(true);
    await click(button("Review Jev Approvals"));
    expect(t.jevRequests).toEqual([
      { project_id: sampleProject.id, input: { kind: "status" } },
      { project_id: sampleProject.id, input: { kind: "status" } },
    ]);
    expect(t.deviceJevRequests).toEqual([{ kind: "key-state" }, { kind: "key-state" }]);
    expect(document.activeElement).toBe(panel());
    expect(panel()?.textContent).toContain("Not approved on this device.");
    expect(panel()?.textContent).toContain("https://api.typesafe.ai/v1/systemone");
    expect(panel()?.textContent).toContain("No key is stored on this device.");
    expect(has("Disable on this device")).toBe(false);
  });

  it("shows the four features with no box ticked for a project that approved none, and opening approves nothing", async () => {
    const t = await manage();
    const labels = Array.from(panel()!.querySelectorAll(".jev-scopes label")).map((l) => l.textContent);
    expect(labels).toEqual(["Impact Map ordering", "Skill ordering", "Difficulty advice", "Model choice"]);
    expect(ticked()).toEqual([]);
    expect(["impact", "skills", "difficulty", "model"].map(scopeState)).toEqual(["none", "none", "none", "none"]);
    expect(button("Review Selected Features").getAttribute("aria-disabled")).toBe("true");
    await click(button("Review Selected Features"));
    expect(kinds(t)).toEqual(["status", "status"]);
  });

  it("an Impact-only grant from before the upgrade stays approved and ticks only Impact; a stale one is not ticked", async () => {
    const t = createFakeTransport({ project: sampleProject });
    withStatus(t, { consent: "enabled", scopes: [{ scope: "impact", state: "granted" }, { scope: "model", state: "consent-stale" }] });
    await manage(t);
    expect(ticked()).toEqual(["impact"]);
    expect(scopeState("impact")).toBe("granted");
    expect(scopeState("skills")).toBe("none");
    expect(scopeState("difficulty")).toBe("none");
    expect(scopeState("model")).toBe("consent-stale");
    expect(panel()?.querySelector('[data-scope="model"] [data-scope-state]')?.textContent).toMatch(/Approve again/);
    expect(has("Disable on this device")).toBe(true);
  });

  it("reviews exactly the ticked features, shows the preview, and confirms only that preview", async () => {
    const t = await manage();
    await click(box("skills"));
    await click(box("difficulty"));
    expect(kinds(t)).toEqual(["status", "status"]);
    await click(button("Review Selected Features"));
    expect(t.jevRequests.at(-1)).toEqual({ project_id: sampleProject.id, input: { kind: "prepare", scopes: ["skills", "difficulty"] } });
    expect(JSON.stringify(t.jevRequests)).not.toMatch(/key/i);
    const region = document.querySelector<HTMLElement>(".jev-preview")!;
    expect(document.activeElement).toBe(region);
    expect(region.textContent).toContain("https://api.typesafe.ai/v1/systemone");
    expect(region.textContent).toContain("example-model");
    expect(Array.from(region.querySelectorAll("[data-scope] strong")).map((s) => s.textContent)).toEqual(["Skill ordering", "Difficulty advice"]);
    expect(region.textContent).toContain("The Intent and request text, cut to 4000 characters.");
    expect(region.textContent).toContain("Limit characters: 4000");
    expect(region.textContent).toContain("may cost money");
    expect(region.textContent).not.toMatch(/one request per (run|workflow)/i);
    expect(region.querySelector("a")).toBeNull();
    await click(button("Approve on This Device"));
    expect(t.jevRequests.at(-1)).toEqual({ project_id: sampleProject.id, input: { kind: "enable", token: "v1:skills,difficulty:fake-token" } });
    expect(feedback()?.getAttribute("data-state")).toBe("saved");
    expect(feedback()?.textContent).toContain("Skill ordering, Difficulty advice");
    expect(document.activeElement).toBe(feedback());
    expect(["impact", "skills", "difficulty", "model"].map(scopeState)).toEqual(["none", "granted", "granted", "none"]);
    expect(ticked()).toEqual(["skills", "difficulty"]);
    expect(has("Disable on this device")).toBe(true);
  });

  it("does not confirm an enable reply that differs from the reviewed features", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectJevAction = async (req) =>
      req.input.kind === "enable"
        ? ({ ...sampleJevReply(req.project_id, "enable"), scopes: [{ scope: "impact", state: "granted" }] } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind, req.input);
    await manage(t);
    await click(box("impact"));
    await click(box("model"));
    await click(button("Review Selected Features"));
    await click(button("Approve on This Device"));
    expect(feedback()?.getAttribute("data-state")).toBe("refusal");
    expect(panel()?.querySelector(".jev-scopes")).toBeNull();
    expect(has("Read Jev Settings Again")).toBe(true);
  });

  it("changing the ticked features drops a pending preview, so it cannot be confirmed", async () => {
    const t = await manage();
    await click(box("impact"));
    await click(button("Review Selected Features"));
    expect(document.querySelector(".jev-preview")).not.toBeNull();
    await click(box("model"));
    expect(document.querySelector(".jev-preview")).toBeNull();
    expect(has("Approve on This Device")).toBe(false);
    expect(feedback()?.textContent).toMatch(/preview was discarded/);
    expect(kinds(t)).toEqual(["status", "status", "prepare"]);
    await click(button("Review Selected Features"));
    expect(t.jevRequests.at(-1)?.input).toEqual({ kind: "prepare", scopes: ["impact", "model"] });
  });

  it("refuses a preview that does not cover exactly the ticked features", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectJevAction = async (req) => sampleJevReply(req.project_id, req.input.kind);
    await manage(t);
    await click(box("impact"));
    await click(box("skills"));
    await click(button("Review Selected Features"));
    expect(document.querySelector(".jev-preview")).toBeNull();
    expect(feedback()?.getAttribute("data-state")).toBe("refusal");
    expect(kinds(t)).toEqual(["status", "status", "prepare"]);
  });

  it("a refused confirm grants nothing and leaves review available", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectJevAction = async (req) =>
      req.input.kind === "enable"
        ? ({ project_id: req.project_id, action: "enable", ok: false, status: "preview-changed" } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind, req.input);
    await manage(t);
    await click(box("difficulty"));
    await click(button("Review Selected Features"));
    await click(button("Approve on This Device"));
    expect(feedback()?.getAttribute("data-state")).toBe("refusal");
    expect(feedback()?.textContent).toMatch(/Review again/);
    expect(["impact", "skills", "difficulty", "model"].map(scopeState)).toEqual(["none", "none", "none", "none"]);
    expect(has("Disable on this device")).toBe(false);
    expect(has("Review Selected Features")).toBe(true);
  });

  it("a project change drops a pending preview, and the new project starts with nothing ticked", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectOpenDialog = async () => secondProject;
    await manage(t);
    await click(box("skills"));
    await click(button("Review Selected Features"));
    await click(projectButton());
    expect(document.querySelector(".jev-preview")).toBeNull();
    await click(button("Review Jev Approvals"));
    expect(t.jevRequests.at(-1)).toEqual({ project_id: secondProject.id, input: { kind: "status" } });
    expect(ticked()).toEqual([]);
    expect(kinds(t)).not.toContain("enable");
  });

  it("an unavailable answer offers reading the settings again", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let fail = false;
    t.override.projectJevAction = async (req) => {
      if (fail) { fail = false; throw { code: "FAKE_DOWN", message: "The core did not answer.", hint: null }; }
      return sampleJevReply(req.project_id, req.input.kind, req.input);
    };
    await openPage(t);
    // The controls' own read fails; the page's summary had read the status before.
    fail = true;
    await click(button("Review Jev Approvals"));
    expect(feedback()?.getAttribute("data-state")).toBe("unavailable");
    await click(button("Read Jev Settings Again"));
    expect(kinds(t)).toEqual(["status", "status", "status"]);
    expect(panel()?.querySelector(".jev-scopes")).not.toBeNull();
  });

  it("Disable on this device is available for an active approval and sends only disable", async () => {
    const t = createFakeTransport({ project: sampleProject });
    withStatus(t, { consent: "enabled", scopes: [{ scope: "impact", state: "granted" }, { scope: "skills", state: "granted" }] });
    await manage(t);
    await click(button("Disable on this device"));
    expect(kinds(t)).toEqual(["status", "status", "disable"]);
    expect(feedback()?.getAttribute("data-state")).toBe("disabled");
    expect(has("Disable on this device")).toBe(false);
    expect(["impact", "skills", "difficulty", "model"].map(scopeState)).toEqual(["none", "none", "none", "none"]);
    expect(ticked()).toEqual([]);
  });

  it("opens the single app Settings page from project controls", async () => {
    const t = await manage();
    expect(kinds(t)).toEqual(["status", "status"]);
    await click(button("Manage Jev API key in Settings"));
    expect(document.getElementById("jev-key-title")?.textContent).toBe("Jev API key");
    // Settings reads only this device's key and automatic preference: no project read, and never an approval.
    expect(kinds(t)).toEqual(["status", "status"]);
    expect(t.deviceJevRequests.map((request) => request.kind).sort()).toEqual(["auto-status", "key-state", "key-state", "key-state"]);
  });

  it("blocks a custom destination from the device key and from approval", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectJevAction = async (req) =>
      req.input.kind === "status"
        ? ({ ...(sampleJevReply(req.project_id, "status") as JevReply), destination: { kind: "custom", url: "https://example.test/v1", model: "m" } } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind);
    await manage(t);
    expect(panel()?.querySelector("[role=note]")?.textContent).toMatch(/never sent there/);
    expect(panel()?.querySelector("a")).toBeNull();
    expect(has("Review Selected Features")).toBe(false);
    expect(box("impact").disabled).toBe(true);
    expect(has("Manage Jev API key in Settings")).toBe(true);
    expect(has("Review Connection Test")).toBe(false);
  });

  it("drops an answer for another project or another action, and an unknown field such as a key", async () => {
    for (const bad of [
      (req: { project_id: string }) => ({ ...sampleJevReply("other-project", "status") }),
      (req: { project_id: string }) => ({ ...sampleJevReply(req.project_id, "disable") }),
      (req: { project_id: string }) => ({ ...sampleJevReply(req.project_id, "status"), key: credentialFixture }),
    ]) {
      const t = createFakeTransport({ project: sampleProject });
      t.override.projectJevAction = async (req) => (req.input.kind === "status" ? (bad(req) as unknown as JevReply) : sampleJevReply(req.project_id, req.input.kind));
      await manage(t);
      expect(feedback()?.getAttribute("data-state")).toBe("unavailable");
      expect(panel()?.textContent).not.toContain("Approval on this device");
      expect(document.body.innerHTML).not.toContain(credentialFixture);
      await unmount();
    }
  });

  it("a transport failure is its own unavailable state", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectJevAction = async () => { throw { code: "FAKE_DOWN", message: "The core did not answer.", hint: null }; };
    await manage(t);
    expect(feedback()?.getAttribute("data-state")).toBe("unavailable");
    expect(feedback()?.textContent).toBe("The core did not answer.");
  });

  it("an answer that arrives after the project changed is dropped", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectOpenDialog = async () => secondProject;
    const late = deferred<JevReply>();
    t.override.projectJevAction = (req) => (req.input.kind === "status" ? late.promise : Promise.resolve(sampleJevReply(req.project_id, req.input.kind)));
    await manage(t);
    expect(feedback()?.getAttribute("data-state")).toBe("loading");
    await click(projectButton());
    expect(panel()).toBeNull();
    await emit(() => late.resolve(sampleJevReply(sampleProject.id, "status")));
    expect(panel()).toBeNull();
    expect(has("Review Jev Approvals")).toBe(true);
    expect(kinds(t)).not.toContain("enable");
  });

  it("Close Jev Controls returns focus to Manage and stops a late answer from reopening it", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const late = deferred<JevReply>();
    t.override.projectJevAction = (req) => (req.input.kind === "status" ? late.promise : Promise.resolve(sampleJevReply(req.project_id, req.input.kind)));
    await manage(t);
    await click(button("Close Jev Controls"));
    expect(document.activeElement).toBe(button("Review Jev Approvals"));
    await emit(() => late.resolve(sampleJevReply(sampleProject.id, "status")));
    expect(panel()).toBeNull();
  });
});
