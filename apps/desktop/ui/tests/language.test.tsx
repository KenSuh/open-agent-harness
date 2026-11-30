// 한국어: 화면 언어 테스트 — 시스템 언어 자동 선택, settings_set 저장과 재시작 뒤 유지, 저장 실패 시 세션 한정, 늦게 온 응답이 최신 선택을 덮지 못함, 사전 자리표시자 일치.
import { StrictMode } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ErrorDto, SettingsDto } from "../src/contract";
import { CoreText, I18nProvider, resolveLocale } from "../src/i18n";
import { ko } from "../src/i18n/ko";
import { click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleSettings, type Deferred, type FakeTransport } from "./support/fakeTransport";

const EN_RAIL = ["Explore", "Installed", "Team Workflow", "Project Tools", "Settings"];
const KO_RAIL = ["탐색", "설치됨", "팀 워크플로", "프로젝트 도구", "설정"];

/** What the system asks for, as the webview reports it. */
function systemAsks(...languages: string[]) {
  Object.defineProperty(window.navigator, "languages", { configurable: true, get: () => languages });
}

afterEach(async () => {
  await unmount();
  // Back to the test environment's own answer.
  delete (window.navigator as { languages?: readonly string[] }).languages;
});

const rail = () => Array.from(document.querySelectorAll("nav.rail button")).map((node) => node.textContent);
const openSettings = () => click(document.querySelector<HTMLButtonElement>('nav.rail [data-page="settings"]')!);
const languageSelect = () => document.getElementById("ui-language") as HTMLSelectElement;
const themeSelect = () => document.querySelector(".theme-control select") as HTMLSelectElement;
const saveNote = () => document.querySelector(".language-settings [role=status]")?.textContent ?? "";

async function choose(select: HTMLSelectElement, value: string) {
  await emit(() => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await flush();
}

const settingsWith = (ui: Partial<SettingsDto["ui"]>): SettingsDto => ({
  ...sampleSettings,
  ui: { theme: "auto", quick_start_dismissed: true, ...ui },
});

/** Every settings_set waits for the test to answer it. */
function heldSaves(t: FakeTransport): Deferred<SettingsDto>[] {
  const saves: Deferred<SettingsDto>[] = [];
  t.override.settingsSet = () => {
    const save = deferred<SettingsDto>();
    saves.push(save);
    return save.promise;
  };
  return saves;
}

describe("the language the app starts in", () => {
  it("is Korean only when the system's first language is Korean, and an explicit choice always wins", () => {
    expect(resolveLocale("auto", ["ko-KR", "en-US"])).toBe("ko");
    expect(resolveLocale("auto", ["ko"])).toBe("ko");
    expect(resolveLocale("auto", ["KO_kr"])).toBe("ko");
    // Konkani starts with the same two letters and is not Korean.
    expect(resolveLocale("auto", ["kok-IN"])).toBe("en");
    // Only the first language counts: a later Korean entry does not turn an English system Korean.
    expect(resolveLocale("auto", ["en-US", "ko-KR"])).toBe("en");
    expect(resolveLocale("auto", ["ja-JP"])).toBe("en");
    expect(resolveLocale("auto", [])).toBe("en");
    expect(resolveLocale("en", ["ko-KR"])).toBe("en");
    expect(resolveLocale("ko", ["en-US"])).toBe("ko");
  });

  it("follows the system until a choice is saved, and tells the document which language it shows", async () => {
    systemAsks("ko-KR", "en-US");
    await mount(<App transport={createFakeTransport()} />);
    expect(rail()).toEqual(KO_RAIL);
    expect(document.documentElement.lang).toBe("ko");
    await unmount();

    systemAsks("kok-IN");
    await mount(<App transport={createFakeTransport()} />);
    expect(rail()).toEqual(EN_RAIL);
    expect(document.documentElement.lang).toBe("en");
  });
});

describe("the language choice in Settings", () => {
  it("is saved through settings_set alone and is still the language after a restart", async () => {
    systemAsks("ko-KR");
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    expect(rail()).toEqual(KO_RAIL);
    await openSettings();
    expect(languageSelect().value).toBe("auto");

    const before = t.calls.length;
    await choose(languageSelect(), "en");
    expect(rail()).toEqual(EN_RAIL);
    expect(document.documentElement.lang).toBe("en");
    expect(t.settingsEdits).toEqual([[{ key: "ui.language", value: "en" }]]);
    // The one command a language change sends: nothing is read from or written to the project or its rules files.
    expect(t.calls.slice(before)).toEqual(["settings_set"]);
    expect(saveNote()).toBe("");

    // A restart: a new window reads the saved settings. The saved choice wins over the Korean system.
    await unmount();
    await mount(<App transport={t} />);
    expect(rail()).toEqual(EN_RAIL);
    await openSettings();
    expect(languageSelect().value).toBe("en");

    // Korean stays selectable from English, and so does following the system again.
    await choose(languageSelect(), "ko");
    expect(rail()).toEqual(KO_RAIL);
    await choose(languageSelect(), "auto");
    expect(rail()).toEqual(KO_RAIL);
    expect(t.settingsEdits.map((edits) => edits[0]?.value)).toEqual(["en", "ko", "auto"]);
  });

  it("uses a choice the settings store did not keep until the app closes, and says that it was not saved", async () => {
    systemAsks("en-US");
    const older = createFakeTransport();
    // A core from before the language setting answers without it.
    older.override.settingsSet = async () => settingsWith({});
    await mount(<App transport={older} />);
    await openSettings();
    await choose(languageSelect(), "ko");
    expect(rail()).toEqual(KO_RAIL);
    expect(languageSelect().value).toBe("ko");
    expect(saveNote()).toContain("이 선택은 OAH를 닫을 때까지만 적용됩니다. 저장하지 못했습니다.");
    expect(saveNote()).toContain("UI_LANGUAGE_NOT_KEPT");
    // It was true: a new window is back in the system's language.
    await unmount();
    await mount(<App transport={older} />);
    expect(rail()).toEqual(EN_RAIL);
    await unmount();

    const refusing = createFakeTransport();
    refusing.override.settingsSet = async () => {
      throw { code: "OAH_SETTINGS_KEY", message: "Unknown settings key.", hint: null } satisfies ErrorDto;
    };
    await mount(<App transport={refusing} />);
    await openSettings();
    await choose(languageSelect(), "ko");
    expect(rail()).toEqual(KO_RAIL);
    expect(saveNote()).toContain("OAH_SETTINGS_KEY: Unknown settings key.");
    // Choosing again and being kept clears the note.
    delete refusing.override.settingsSet;
    await choose(languageSelect(), "en");
    expect(rail()).toEqual(EN_RAIL);
    expect(saveNote()).toBe("");
  });

  it("shows the newest choice while saves answer late, sends them one at a time, and reports only the newest", async () => {
    systemAsks("en-US");
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await openSettings();
    const saves = heldSaves(t);

    await choose(languageSelect(), "ko");
    expect(rail()).toEqual(KO_RAIL);
    await choose(languageSelect(), "en");
    await choose(themeSelect(), "dark");
    // The newest choice is on screen at once; the later writes wait for the first answer.
    expect(rail()).toEqual(EN_RAIL);
    expect(languageSelect().value).toBe("en");
    expect(saves).toHaveLength(1);

    // The first answer still says Korean. It is older than the choice on screen and must not replace it.
    await emit(() => saves[0]!.resolve(settingsWith({ language: "ko" })));
    expect(rail()).toEqual(EN_RAIL);
    expect(languageSelect().value).toBe("en");
    expect(saveNote()).toBe("");
    expect(saves).toHaveLength(2);

    await emit(() => saves[1]!.resolve(settingsWith({ language: "en" })));
    expect(rail()).toEqual(EN_RAIL);
    expect(saves).toHaveLength(3);
    expect(document.documentElement.dataset.theme).toBe("auto");

    await emit(() => saves[2]!.resolve(settingsWith({ language: "en", theme: "dark" })));
    expect(rail()).toEqual(EN_RAIL);
    expect(languageSelect().value).toBe("en");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(saveNote()).toBe("");
    expect(t.settingsEdits).toEqual([
      [{ key: "ui.language", value: "ko" }],
      [{ key: "ui.language", value: "en" }],
      [{ key: "ui.theme", value: "dark" }],
    ]);
  });

  it("does not blame the newest choice for an older save that failed, and does report its own failure", async () => {
    systemAsks("en-US");
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await openSettings();
    const saves = heldSaves(t);
    const busy: ErrorDto = { code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: null };

    await choose(languageSelect(), "ko");
    await choose(languageSelect(), "en");
    await emit(() => saves[0]!.reject(busy));
    // The save that failed was for Korean; English is still on its way.
    expect(rail()).toEqual(EN_RAIL);
    expect(saveNote()).toBe("");
    await emit(() => saves[1]!.resolve(settingsWith({ language: "en" })));
    expect(rail()).toEqual(EN_RAIL);
    expect(saveNote()).toBe("");

    await choose(languageSelect(), "ko");
    await emit(() => saves[2]!.reject(busy));
    expect(rail()).toEqual(KO_RAIL);
    expect(saveNote()).toContain("OAH_FILE_BUSY: settings.toml is busy.");
  });

  it("ignores a startup read that answers after a newer read or a save (the native window reads twice)", async () => {
    for (const late of ["answers", "fails"] as const) {
      systemAsks("en-US");
      const t = createFakeTransport();
      const reads: Deferred<SettingsDto>[] = [];
      t.override.settingsGet = () => {
        const read = deferred<SettingsDto>();
        reads.push(read);
        return read.promise;
      };
      // Like src/main.tsx: StrictMode runs the startup effect twice, so two reads are on their way.
      await mount(
        <StrictMode>
          <App transport={t} />
        </StrictMode>,
      );
      expect(reads, late).toHaveLength(2);
      await emit(() => reads[1]!.resolve(settingsWith({ language: "auto" })));
      expect(rail(), late).toEqual(EN_RAIL);
      await openSettings();
      await choose(languageSelect(), "ko");
      expect(rail(), late).toEqual(KO_RAIL);
      expect(t.settingsEdits, late).toEqual([[{ key: "ui.language", value: "ko" }]]);

      // The first read took its snapshot before the save. Its answer is older than what is on screen.
      await emit(() =>
        late === "answers"
          ? reads[0]!.resolve(settingsWith({ language: "auto" }))
          : reads[0]!.reject({ code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: null }),
      );
      expect(rail(), late).toEqual(KO_RAIL);
      expect(languageSelect().value, late).toBe("ko");
      expect(languageSelect().disabled, late).toBe(false);
      expect(document.documentElement.lang, late).toBe("ko");
      expect(document.querySelector('[role="alert"]'), late).toBeNull();
      await unmount();
    }
  });
});

describe("the Korean dictionary", () => {
  const names = (text: string) => [...text.matchAll(/\{(\w+)(?:\|[^{}]*)?\}/g)].map((found) => found[1]!).sort();

  it("keeps every value a sentence carries: the same placeholders in English and in Korean", () => {
    const wrong = Object.entries(ko).filter(([english, korean]) => names(english).join() !== names(korean).join());
    expect(wrong.map(([english]) => english)).toEqual([]);
    expect(Object.keys(ko).length).toBeGreaterThan(400);
  });

  it("shows a sentence core wrote in Korean only when it has that exact sentence, and otherwise as English", async () => {
    const known = "No Impact Map has been built for this checkout yet.";
    const host = await mount(
      <I18nProvider locale="ko">
        <p id="known">
          <CoreText text={known} />
        </p>
        <p id="unknown">
          <CoreText text="A sentence from a newer core." lead="Next step:" />
        </p>
      </I18nProvider>,
    );
    expect(host.querySelector("#known")?.textContent).toBe(ko[known]);
    expect(host.querySelector("#known [lang]")).toBeNull();
    // Nothing is guessed: the Korean lead, then core's own words marked as English for a screen reader.
    expect(host.querySelector("#unknown")?.textContent).toBe(ko["Next step:"] + " A sentence from a newer core.");
    expect(host.querySelector('#unknown [lang="en"]')?.textContent).toBe("A sentence from a newer core.");
    await unmount();

    const english = await mount(
      <p id="plain">
        <CoreText text={known} lead="Next step:" />
      </p>,
    );
    expect(english.querySelector("#plain")?.textContent).toBe(known);
  });
});
