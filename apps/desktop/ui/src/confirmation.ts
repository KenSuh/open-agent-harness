// 한국어: 스킬 쓰기 확인의 단일 정의 — 선택 프로젝트·세대·엔진·스킬·설치 영수증·후보 검토를 하나의 불변 키로 묶고(사용자 스킬 폴더는 프로젝트 선택과 무관하게 엔진·스킬·후보로), 보낼 요청과 응답 검증을 그 확인에서만 만든다.
import type {
  ApplyProjectSkillDto,
  ApplyProjectSkillReq,
  ApplyUserSkillReq,
  ErrorDto,
  InstalledSkillDto,
  ManagedSkillDto,
  ProjectSkillEngine,
  ReviewResultDto,
} from "./contract";
import type { MessageId, MessageParams } from "./i18n";

export type ApplyOperation = "install" | "update";

const GITHUB_LOCATOR_PREFIX = "https://github.com/";

/** The project selection a confirmation is built under; a new project ID (A to B to A included) is a new generation. */
export interface Selection {
  readonly project: string;
  readonly generation: number;
}

/** The managed receipt an update replaces, exactly as the inventory reported it. */
export interface Acquisition {
  readonly review_id: string;
  readonly snapshot_id: string;
  readonly repo: string;
  readonly path: string;
}

/** What the inventory last showed at one project folder; `revision` counts every change, so a replaced receipt never becomes current again. */
export interface Acquired {
  readonly acquisition: Acquisition | null;
  readonly revision: number;
}

/** The immutable reviewed candidate; its review ID is a digest of the whole record, pinned snapshot included. */
export interface Candidate {
  readonly review_id: string;
  readonly snapshot: string | null;
  readonly repo: string;
  readonly path: string;
  readonly commit: string | null;
  readonly tree: string | null;
}

/** Where a write goes: a folder of the selected project, or the agent's skills folder in the user's home. */
export type Place = { readonly scope: "project"; readonly project: string } | { readonly scope: "user"; readonly project: null };

interface Fields {
  /** Identity of everything below but the folder text; the acknowledgement belongs to this key. */
  readonly key: string;
  /** The folder slot (`writeKey`, `userWriteKey`): one write at a time and one outcome per slot. */
  readonly destination: string;
  /** The project selection it was built under; a user folder's identity does not depend on it. */
  readonly generation: number;
  readonly engine: ProjectSkillEngine;
  readonly name: string;
  readonly operation: ApplyOperation;
  /** On update, the receipt it replaces and the inventory revision that showed it; `null` on install. */
  readonly acquired: { readonly acquisition: Acquisition; readonly revision: number } | null;
  readonly candidate: Candidate;
  /** The candidate's warnings must be acknowledged before the request can be sent. */
  readonly warnings: boolean;
  /** The folder shown to the user. */
  readonly folder: string;
}

/** Everything one write needs, built once; nothing is re-read from live selections, rows or results afterwards. */
export type Confirmation = Place & Fields;

export function writeKey(project: string, engine: ProjectSkillEngine, name: string): string {
  return JSON.stringify([project, engine, name]);
}

/** The slot of an engine's user skills folder; no project handle is `null`, so it never equals a project's slot. */
export function userWriteKey(engine: ProjectSkillEngine, name: string): string {
  return JSON.stringify([null, engine, name]);
}

/** Warnings the user must acknowledge before an install or update can be confirmed. */
export function needsAcknowledgement(result: ReviewResultDto): boolean {
  return result.gate.result === "warn" || result.record.license.eligibility === "eligible-by-choice";
}

/** A result the gate did not block and the record accepted; only these can be written. */
export function isInstallable(result: ReviewResultDto): boolean {
  return result.gate.result !== "block" && result.record.status === "reviewed";
}

function compatible(result: ReviewResultDto, engine: ProjectSkillEngine): boolean {
  return result.gate.compatible === undefined || result.gate.compatible.includes(engine);
}

export function acquisitionOf(managed: ManagedSkillDto | undefined): Acquisition | null {
  return managed ? { review_id: managed.review_id, snapshot_id: managed.snapshot_id, repo: managed.repo, path: managed.path } : null;
}

export function sameAcquisition(a: Acquisition | null, b: Acquisition | null): boolean {
  if (a === null || b === null) return a === b;
  return a.review_id === b.review_id && a.snapshot_id === b.snapshot_id && a.repo === b.repo && a.path === b.path;
}

function candidateOf(result: ReviewResultDto): Candidate | null {
  const { id, source } = result.record;
  if (source.provider !== "github" || !source.locator.startsWith(GITHUB_LOCATOR_PREFIX)) return null;
  // The wire record carries its snapshot ID although the page's DTO type does not list it.
  const snapshot = "snapshot" in source && typeof source.snapshot === "string" ? source.snapshot : null;
  return {
    review_id: id,
    snapshot,
    repo: source.locator.slice(GITHUB_LOCATOR_PREFIX.length),
    path: source.path,
    commit: source.commit,
    tree: source.tree,
  };
}

function acquiredKey(acquired: Confirmation["acquired"]) {
  return acquired && [acquired.acquisition.review_id, acquired.acquisition.snapshot_id, acquired.acquisition.repo, acquired.acquisition.path, acquired.revision];
}

function confirmation(place: Place, parts: Omit<Fields, "key" | "destination">): Confirmation {
  const { generation, engine, name, operation, acquired, candidate, warnings } = parts;
  const { review_id, snapshot, repo, path, commit, tree } = candidate;
  const reviewed = [review_id, snapshot, repo, path, commit, tree];
  if (place.scope === "user") {
    // A folder in the home folder belongs to no project selection, so the selection is not part of its identity.
    return {
      ...place,
      ...parts,
      destination: userWriteKey(engine, name),
      key: JSON.stringify(["user", engine, name, operation, acquiredKey(acquired), reviewed, warnings]),
    };
  }
  return {
    ...place,
    ...parts,
    destination: writeKey(place.project, engine, name),
    key: JSON.stringify([place.project, generation, engine, name, operation, acquiredKey(acquired), reviewed, warnings]),
  };
}

/** An install of the reviewed candidate for `engine` in the selected project; `null` when this review cannot be written there. */
export function confirmInstall(selection: Selection, engine: ProjectSkillEngine, folder: string, result: ReviewResultDto): Confirmation | null {
  const name = result.record.frontmatter.name;
  const candidate = candidateOf(result);
  if (!name || candidate === null || !isInstallable(result) || !compatible(result, engine)) return null;
  return confirmation(
    { scope: "project", project: selection.project },
    {
      generation: selection.generation,
      engine,
      name,
      operation: "install",
      acquired: null,
      candidate,
      warnings: needsAcknowledgement(result),
      folder,
    },
  );
}

/**
 * An install of the reviewed candidate in `engine`'s user skills folder, or with `replaces` (the review the
 * destinations probe found there) an update of it; `null` when this review cannot be written there.
 */
export function confirmUserInstall(
  generation: number,
  engine: ProjectSkillEngine,
  folder: string,
  result: ReviewResultDto,
  replaces: string | null,
): Confirmation | null {
  const name = result.record.frontmatter.name;
  const candidate = candidateOf(result);
  if (!name || candidate === null || !isInstallable(result) || !compatible(result, engine)) return null;
  return confirmation(
    { scope: "user", project: null },
    {
      generation,
      engine,
      name,
      operation: replaces === null ? "install" : "update",
      // Core checks the expected review against its own receipt; the snapshot is not part of that request.
      acquired:
        replaces === null
          ? null
          : { acquisition: { review_id: replaces, snapshot_id: "", repo: candidate.repo, path: candidate.path }, revision: 0 },
      candidate,
      warnings: needsAcknowledgement(result),
      folder,
    },
  );
}

/**
 * Where an update check starts: the owning place (the selected project, or the engine's user skills folder) and the exact
 * receipt it showed: for a project folder the one the newest inventory read observed there, for a user folder the row's own.
 */
export interface UpdateBasis {
  readonly key: string;
  readonly destination: string;
  readonly place: Place;
  /** The project selection the check started under; a user folder's identity does not depend on it. */
  readonly generation: number;
  readonly engine: ProjectSkillEngine;
  readonly name: string;
  readonly folder: string;
  readonly acquired: { readonly acquisition: Acquisition; readonly revision: number };
}

export type ManagedProjectSkill = InstalledSkillDto & {
  readonly scope: "project";
  readonly engine: ProjectSkillEngine;
  readonly managed: ManagedSkillDto;
};

export function isManagedProjectSkill(row: InstalledSkillDto): row is ManagedProjectSkill {
  return row.scope === "project" && (row.engine === "claude" || row.engine === "codex") && row.managed !== undefined;
}

/** A copy in an engine's user skills folder that core reported with a verified OAH receipt. */
export type ManagedUserSkill = InstalledSkillDto & {
  readonly scope: "user";
  readonly engine: ProjectSkillEngine;
  readonly managed: ManagedSkillDto;
};

export type ManagedSkill = ManagedProjectSkill | ManagedUserSkill;

/** A managed copy in either place; a row without a receipt (a plugin's or a hand-made copy) is never one. */
export function isManagedSkill(row: InstalledSkillDto): row is ManagedSkill {
  return (row.scope === "project" || row.scope === "user") && (row.engine === "claude" || row.engine === "codex") && row.managed !== undefined;
}

/**
 * `null` unless the row is a managed copy: a project copy whose receipt is the one last observed at its folder of the
 * open project, or a user copy, whose receipt is the row's own (core checks it again as the expected review).
 */
export function updateBasis(
  selection: { readonly project: string | null; readonly generation: number },
  row: InstalledSkillDto,
  observed: Acquired | undefined,
): UpdateBasis | null {
  if (!isManagedSkill(row)) return null;
  if (row.scope === "user") {
    const acquisition = acquisitionOf(row.managed)!;
    const acquired = { acquisition, revision: 0 };
    return {
      key: JSON.stringify(["user", row.engine, row.name, acquiredKey(acquired)]),
      destination: userWriteKey(row.engine, row.name),
      place: { scope: "user", project: null },
      generation: selection.generation,
      engine: row.engine,
      name: row.name,
      folder: row.location,
      acquired,
    };
  }
  const { project } = selection;
  if (project === null || !observed?.acquisition || !sameAcquisition(observed.acquisition, row.managed)) {
    return null;
  }
  const { acquisition } = observed;
  const acquired = { acquisition, revision: observed.revision };
  return {
    key: JSON.stringify([project, selection.generation, row.engine, row.name, acquiredKey(acquired)]),
    destination: writeKey(project, row.engine, row.name),
    place: { scope: "project", project },
    generation: selection.generation,
    engine: row.engine,
    name: row.name,
    folder: row.location,
    acquired,
  };
}

export type UpdateVerdict =
  | { readonly kind: "current" }
  | { readonly kind: "mismatch" }
  | { readonly kind: "blocked" }
  | { readonly kind: "incompatible" }
  | { readonly kind: "reviewed"; readonly confirmation: Confirmation };

/** What a finished check means for the receipt it started from; only an eligible new review of the same skill and source becomes a confirmation. */
export function judgeUpdate(basis: UpdateBasis, result: ReviewResultDto): UpdateVerdict {
  const { acquisition } = basis.acquired;
  // A review of another skill name, repository or folder cannot replace this receipt; the writer refuses it as well.
  const candidate = candidateOf(result);
  if (
    candidate === null ||
    result.record.frontmatter.name !== basis.name ||
    candidate.repo !== acquisition.repo ||
    candidate.path !== acquisition.path
  ) {
    return { kind: "mismatch" };
  }
  if (candidate.review_id === acquisition.review_id) return { kind: "current" };
  if (!isInstallable(result)) return { kind: "blocked" };
  if (!compatible(result, basis.engine)) return { kind: "incompatible" };
  return {
    kind: "reviewed",
    confirmation: confirmation(
      basis.place,
      {
        generation: basis.generation,
        engine: basis.engine,
        name: basis.name,
        operation: "update",
        acquired: basis.acquired,
        candidate,
        warnings: needsAcknowledgement(result),
        folder: basis.folder,
      },
    ),
  };
}

/** The native request, built from the confirmation alone: the project's handle for a project folder, none for a user folder. */
export function requestFor(confirmation: Confirmation, acknowledged: boolean): ApplyProjectSkillReq | ApplyUserSkillReq {
  const request = {
    engine: confirmation.engine,
    review_id: confirmation.candidate.review_id,
    expected_review_id: confirmation.acquired?.acquisition.review_id ?? null,
    acknowledge_warnings: acknowledged,
  };
  return confirmation.scope === "user" ? request : { project: confirmation.project, ...request };
}

function mismatch(message: string): ErrorDto {
  return { code: "UI_APPLY_RESPONSE_MISMATCH", message, hint: "Refresh the inventory to see what is installed before trying again." };
}

/** Success is claimed only for a status the operation can produce, reporting the exact receipt that status allows. */
export function checkResponse(confirmation: Confirmation, result: ApplyProjectSkillDto): ErrorDto | null {
  const status = (result as { status?: unknown } | null)?.status;
  const reviewId = (result as { review_id?: unknown } | null)?.review_id;
  const requested = confirmation.candidate.review_id;
  switch (status) {
    case "installed":
      if (confirmation.operation !== "install") return mismatch("The core reported an install for an update request.");
      return reviewId === requested ? null : mismatch("The core reported a different review than the one confirmed.");
    case "updated":
      if (confirmation.operation !== "update") return mismatch("The core reported an update for an install request.");
      return reviewId === requested ? null : mismatch("The core reported a different review than the one confirmed.");
    case "unchanged":
      // An unchanged install keeps the requested review. An unchanged update keeps the replaced receipt when the new
      // review has identical files, or reports the requested review when a retry finds it already published.
      if (reviewId === requested) return null;
      if (confirmation.operation === "update" && reviewId === confirmation.acquired?.acquisition.review_id) return null;
      return mismatch("The core reported an unexpected review for an unchanged skill.");
    default:
      return mismatch("The core returned an unknown result.");
  }
}

/** The message of a finished write, as one of the app's own sentences and its values. */
export function successMessage(confirmation: Confirmation, result: ApplyProjectSkillDto): [MessageId, MessageParams?] {
  if (confirmation.operation === "install") {
    if (result.status === "unchanged") return ["Skill already installed; nothing changed."];
    return [confirmation.scope === "user" ? "Skill installed in your user skills." : "Skill installed in the project."];
  }
  const values = { name: confirmation.name };
  return result.status === "unchanged" ? ["{name} is already current.", values] : ["Updated {name}.", values];
}
