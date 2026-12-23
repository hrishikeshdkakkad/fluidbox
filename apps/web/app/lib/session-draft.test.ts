import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { seedRunComposer } from "./run-composer-draft";
import {
  clearDepartingComposerDrafts, composerDraftKey, composerDraftScope, composerLogoutSignal,
  draftGeneration, purgeComposerDrafts, readSessionDraft, storeSessionDraft, syncComposerLogout,
  workspaceDrafts,
} from "./session-draft";

function storage(): Storage {
  const records = new Map<string, string>();
  return {
    get length() { return records.size; },
    key: (index) => Array.from(records.keys())[index] ?? null,
    getItem: (key) => records.get(key) ?? null,
    setItem: (key, value) => { records.set(key, value); },
    removeItem: (key) => { records.delete(key); },
    clear: () => records.clear(),
  };
}

const auth = (org: string, user_id: string) => ({ user_id, org: { slug: org, display_name: org } });
const owner = composerDraftScope(auth("north", "owner"), "sso")!;
const colleague = composerDraftScope(auth("north", "member"), "sso")!;
const otherOrg = composerDraftScope(auth("south", "owner"), "sso")!;

function openTab(sessionStorage = storage()) {
  vi.stubGlobal("sessionStorage", sessionStorage);
  vi.stubGlobal("window", Object.assign(new EventTarget(), { sessionStorage }));
  return sessionStorage;
}

beforeEach(() => {
  openTab();
  vi.stubGlobal("localStorage", storage());
});
afterEach(() => vi.unstubAllGlobals());

describe("per-tab composer drafts", () => {
  it("requires a resolved account and separates both organizations and users", () => {
    expect(composerDraftScope({}, "sso")).toBeNull();
    expect(composerDraftScope({ operator: true }, "sso")).toBeNull();
    expect(composerDraftScope({ operator: true }, "admin")).not.toBeNull();
    storeSessionDraft(composerDraftKey(owner, "workspace"), { task: "owner draft" }, draftGeneration());
    expect(readSessionDraft(composerDraftKey(colleague, "workspace"))).toBeNull();
    expect(readSessionDraft(composerDraftKey(otherOrg, "workspace"))).toBeNull();
  });

  it("uses the human identity under WorkOS even though the API sees a shared operator", () => {
    const account = (organization_id: string, user_id: string) => composerDraftScope({
      operator: true,
      workos_draft_identity: { organization_id, user_id },
    }, "admin");
    expect(account("one", "user")).not.toBe(account("one", "colleague"));
    expect(account("one", "user")).not.toBe(account("two", "user"));
    expect(account("one", "user")).not.toBe(composerDraftScope({ operator: true }, "admin"));
  });

  it("purges legacy values and rejects writes scheduled before logout", () => {
    const ownerKey = composerDraftKey(owner, "workspace");
    const memberKey = composerDraftKey(colleague, "workspace");
    sessionStorage.setItem("fluidbox:draft:workspace", "legacy draft");
    const oldEpoch = draftGeneration();
    storeSessionDraft(ownerKey, "before logout", oldEpoch);
    purgeComposerDrafts(sessionStorage, "scoped");
    expect(sessionStorage.getItem("fluidbox:draft:workspace")).toBeNull();
    expect(readSessionDraft(ownerKey)).toBe("before logout");

    clearDepartingComposerDrafts();
    storeSessionDraft(ownerKey, "debounced owner draft", oldEpoch);
    storeSessionDraft(memberKey, "member draft", draftGeneration());
    expect(readSessionDraft(ownerKey)).toBeNull();
    expect(readSessionDraft(memberKey)).toBe("member draft");

    clearDepartingComposerDrafts();
    expect(readSessionDraft(memberKey)).toBeNull();
  });

  it("removes foreign-account drafts when the login callback bypasses dashboard logout", () => {
    const ownerKey = composerDraftKey(owner, "workspace");
    const memberKey = composerDraftKey(colleague, "workspace");
    storeSessionDraft(ownerKey, "departing owner", draftGeneration());
    storeSessionDraft(memberKey, "returning member", draftGeneration());
    purgeComposerDrafts(sessionStorage, { scope: colleague });
    expect(readSessionDraft(ownerKey)).toBeNull();
    expect(readSessionDraft(memberKey)).toBe("returning member");
  });

  it("observes a logout from another tab even if the composer was closed there", () => {
    const first = sessionStorage;
    const second = openTab();
    const key = composerDraftKey(owner, "workspace");
    storeSessionDraft(key, "second tab draft", draftGeneration());

    openTab(first);
    storeSessionDraft(key, "first tab draft", draftGeneration());
    clearDepartingComposerDrafts();
    localStorage.setItem(composerLogoutSignal, "logout-1");
    expect(first.getItem(key)).toBeNull();
    expect(second.getItem(key)).not.toBeNull();

    openTab(second);
    syncComposerLogout();
    expect(second.getItem(key)).toBeNull();
  });

  it("restores the first task and agent together while retaining the workspace draft", () => {
    const first = workspaceDrafts(owner, "new-agent-id");
    const epoch = draftGeneration();
    const options = { mode: "once", agentOnly: false } as const;
    const workspace = seedRunComposer({ ...options, task: "earlier task", agent: "Earlier agent" }, null, {}).initial;
    const handoff = seedRunComposer({ ...options, task: "first task", agent: "New agent" }, null, {}).initial;
    storeSessionDraft(first.workspaceKey, workspace, epoch);
    storeSessionDraft(first.handoffKey!, handoff, epoch);
    storeSessionDraft(first.activeKey, first.handoffId, epoch);

    const reloaded = workspaceDrafts(owner);
    expect(seedRunComposer(options, reloaded.handoffDraft, {}).initial).toMatchObject({
      task: "first task", selectedAgentName: "New agent",
    });
    expect(seedRunComposer(options, reloaded.workspaceDraft, {}).initial).toMatchObject({
      task: "earlier task", selectedAgentName: "Earlier agent",
    });
    expect(workspaceDrafts(colleague).handoffDraft).toBeNull();
  });
});
