"use client";

import { useState } from "react";
import { apiPost, ownerOptions, type AuthMe, type OwnerChoice } from "../../lib/api";
import { ModalShell } from "../../components/bits";
import { OwnerPicker } from "../../components/OwnerPicker";

/** Manual credential entry — the fallback path. The seamless GitHub App
 *  flow above replaces this for the common case. */
export function NewConnection({
  me,
  onClose,
  onCreated,
}: {
  me: AuthMe | null;
  onClose: () => void;
  onCreated: () => void;
}) {
  const [flavor, setFlavor] = useState<"github" | "github_app">("github");
  const [token, setToken] = useState("");
  const [appId, setAppId] = useState("");
  const [installationId, setInstallationId] = useState("");
  const [privateKey, setPrivateKey] = useState("");
  const [webhookSecret, setWebhookSecret] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [ownerChoice, setOwnerChoice] = useState<OwnerChoice | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  // A PAT may be personal or organization; a github_app is organization custody
  // by construction (the server refuses personal for it).
  const allowPersonal = flavor === "github";
  const ownership = ownerOptions(me, allowPersonal);
  const canAddGitHubApp = me !== null && ownership.canOrganization;
  const owner = ownerChoice === "organization" && !ownership.canOrganization
    ? ownership.default
    : ownerChoice ?? ownership.default;
  const dirty =
    flavor !== "github" ||
    token.length > 0 ||
    appId.length > 0 ||
    installationId.length > 0 ||
    privateKey.length > 0 ||
    webhookSecret.length > 0 ||
    displayName.length > 0 ||
    ownerChoice !== null;

  const submit = async () => {
    setErr("");
    if (flavor === "github_app" && !canAddGitHubApp) return;
    if (flavor === "github" && !token.trim()) {
      setErr("A token is required.");
      return;
    }
    if (
      flavor === "github_app" &&
      (!appId.trim() || !installationId.trim() || !privateKey.trim() || !webhookSecret.trim())
    ) {
      setErr("App id, installation id, private key, and webhook secret are all required.");
      return;
    }
    setBusy(true);
    try {
      await apiPost(
        "/connections",
        flavor === "github"
          ? {
              provider: "github",
              token: token.trim(),
              display_name: displayName.trim() || null,
              owner,
            }
          : {
              provider: "github_app",
              app_id: appId.trim(),
              installation_id: installationId.trim(),
              private_key: privateKey,
              webhook_secret: webhookSecret.trim(),
              display_name: displayName.trim() || null,
              owner: "organization",
            }
      );
      onCreated();
    } catch (e) {
      setErr(String(e));
      setBusy(false);
    }
  };

  return (
    <ModalShell
      title="Add GitHub credentials manually"
      sub="Advanced fallback — Set up GitHub App above creates and custodies all of this automatically."
      onClose={onClose}
      dirty={dirty}
    >
      <label className="field">
        <span className="lab">Connection flavor</span>
        <select
          className="inp"
          value={flavor}
          onChange={(e) => setFlavor(e.target.value as "github" | "github_app")}
        >
          <option value="github">Personal access token — fetch repositories only</option>
          <option value="github_app" disabled={!canAddGitHubApp}>
            GitHub App installation — receives PR events, publishes reviews
          </option>
        </select>
        {!canAddGitHubApp && (
          <span className="field-hint">A GitHub App connection requires an organization admin or owner.</span>
        )}
      </label>
      <OwnerPicker me={me} value={owner} onChange={setOwnerChoice} allowPersonal={allowPersonal} />
      {flavor === "github" ? (
        <>
          <p className="helper" style={{ marginTop: 0 }}>
            Paste a fine-grained personal access token scoped to the repositories agents may work
            in (Contents: read is enough for checkouts). It is validated against GitHub, sealed at
            rest, and only ever used by the control plane — never by a sandbox.
          </p>
          <label className="field">
            <span className="lab">Personal access token</span>
            <input
              className="inp mono"
              type="password"
              placeholder="github_pat_…"
              value={token}
              onChange={(e) => setToken(e.target.value)}
            />
          </label>
        </>
      ) : (
        <>
          <p className="helper" style={{ marginTop: 0 }}>
            Paste the identity of an app you registered yourself. The private key and webhook
            secret are validated, sealed at rest, and never leave the control plane. After
            connecting, point the app&apos;s webhook at the ingress URL shown on the connection.
          </p>
          <label className="field">
            <span className="lab">App ID</span>
            <input className="inp mono" value={appId} onChange={(e) => setAppId(e.target.value)} placeholder="1234567" />
          </label>
          <label className="field">
            <span className="lab">Installation ID</span>
            <input
              className="inp mono"
              value={installationId}
              onChange={(e) => setInstallationId(e.target.value)}
              placeholder="87654321"
            />
          </label>
          <label className="field">
            <span className="lab">Private key (PEM, downloaded from the app settings)</span>
            <textarea
              className="inp mono"
              rows={4}
              value={privateKey}
              onChange={(e) => setPrivateKey(e.target.value)}
              placeholder="-----BEGIN RSA PRIVATE KEY-----"
            />
          </label>
          <label className="field">
            <span className="lab">Webhook secret (the one set on the app&apos;s webhook)</span>
            <input
              className="inp mono"
              type="password"
              value={webhookSecret}
              onChange={(e) => setWebhookSecret(e.target.value)}
            />
          </label>
        </>
      )}
      <label className="field">
        <span className="lab">Display name (optional)</span>
        <input className="inp" value={displayName} onChange={(e) => setDisplayName(e.target.value)} />
      </label>
      {err && <div className="err">{err}</div>}
      <div className="spread" style={{ marginTop: 16 }}>
        <span className="helper">Credentials are verified before they are stored.</span>
        <button className="btn primary" onClick={submit} disabled={busy || (flavor === "github_app" && !canAddGitHubApp)}>
          {busy ? "Verifying…" : "Connect"}
        </button>
      </div>
    </ModalShell>
  );
}
