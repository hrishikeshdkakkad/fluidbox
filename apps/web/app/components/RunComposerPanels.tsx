"use client";

import { useEffect, useState } from "react";
import Link from "next/link";
import { type Schedule, type TriggerSubscription, apiGetCached } from "../lib/api";
import { buildCurl, classifyVariables } from "../lib/automation-contract";
import { CopyBlock } from "./AutomationContract";
import { describeSchedule, parseCron } from "./ScheduleBuilder";
import { ModalShell } from "./bits";

export interface MintedAutomation {
  schedule?: Schedule | null;
  subscription: TriggerSubscription;
  token: string;
  callback_secret: string | null;
  ingress_path?: string | null;
  rotated?: boolean;
  /** Absolute, caller-facing URLs resolved by the control plane from
   *  FLUIDBOX_PUBLIC_URL. The dashboard cannot derive these — it reaches the
   *  API through a same-origin proxy — so the server hands them over. */
  base_url?: string | null;
  invoke_url?: string | null;
  poll_url_template?: string | null;
  ingress_url?: string | null;
}

/** One numbered block of the composer. Sections are always visible — the
 *  progressive part is the content inside them reacting to earlier choices. */
export function ComposerSection({
  index,
  title,
  hint,
  children,
}: {
  index: number;
  title: string;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <section className="rc-section">
      <header className="rc-section-head">
        <span className="rc-section-index">{index}</span>
        <div>
          <h3>{title}</h3>
          {hint && <p>{hint}</p>}
        </div>
      </header>
      <div className="rc-section-body">{children}</div>
    </section>
  );
}

/** A single line of the live spec panel. `pending` renders it as not-yet-set so
 *  the panel reads as a checklist of what is still missing. */
export function SpecRow({
  label,
  value,
  sub,
  pending,
  clamp,
}: {
  label: string;
  value: string;
  sub?: string;
  pending?: boolean;
  clamp?: boolean;
}) {
  return (
    <div className={`rc-row ${pending ? "pending" : ""}`}>
      <span className="rc-row-label">{label}</span>
      <span className={`rc-row-value ${clamp ? "rc-clamp" : ""}`}>{value}</span>
      {sub && <span className="rc-row-sub">{sub}</span>}
    </div>
  );
}

/** Pre-save preview of the integration contract. Deliberately labeled a
 *  preview: the id and token exist only after save, so those two are
 *  placeholders — but the base URL is the server's real answer. */
export function ApiPreview({ task, allowTask }: { task: string; allowTask: boolean }) {
  const [copied, setCopied] = useState(false);
  const [baseUrl, setBaseUrl] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    apiGetCached<{ base_url?: string }>("/triggers", { maxAgeMs: 60_000 })
      .then((response) => {
        if (!cancelled && response.base_url) setBaseUrl(response.base_url);
      })
      .catch(() => {
        /* preview keeps the {base_url} placeholder */
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const { caller } = classifyVariables("api", task || null);
  const hasTemplate = task.trim().length > 0;
  const curl = buildCurl({
    invokeUrl: `${baseUrl ?? "{base_url}"}/v1/triggers/{id-assigned-on-save}/invoke`,
    token: "<minted-on-save>",
    caller,
    hasTemplate: hasTemplate || !allowTask,
  });
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(curl);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      /* clipboard unavailable — the text is selectable either way */
    }
  };
  return (
    <div className="rc-api-preview">
      <div className="contract-head">
        <span className="rc-row-label">API preview</span>
        <button type="button" className="btn ghost sm" onClick={copy}>
          {copied ? "Copied" : "Copy preview"}
        </button>
      </div>
      <pre className="token rc-api-preview-curl">{curl}</pre>
      <span className="field-hint">
        The id and one-time token are minted when you save; the full contract then lives on
        the automation&apos;s page.
      </span>
    </div>
  );
}

/* ─── One-time secrets modal ───────────────────────────────────────────────
   Shown once after minting or rotating an automation's credentials. The token
   and signing secret are stored hashed/sealed and can never be re-displayed,
   so this panel exists solely to hand them over. Everything else about the
   automation (endpoint, request shape, variables, responses) lives on the
   durable /automations/{id} page via <AutomationContract>. */

export function ShowAutomationSecrets({
  minted,
  onClose,
}: {
  minted: MintedAutomation;
  onClose: () => void;
}) {
  const sub = minted.subscription;
  const [showToken, setShowToken] = useState(false);
  const clock = minted.schedule;
  if (clock && !minted.rotated && !minted.callback_secret) {
    return (
      <ModalShell title={sub.enabled ? "Schedule enabled" : "Schedule saved"} onClose={onClose}
        maxWidth="min(520px, 96vw)" dirty={showToken}
        discardTitle="Close the one-time token?" discardMessage="You can rotate it later in the automation’s API tab.">
        <div className="simple-agent schedule-confirmation">
          <div>
            <h3>{sub.name}</h3>
            <p>{describeSchedule(parseCron(clock.cron), clock.timezone)}</p>
            {sub.enabled && clock.next_fire_at && (
              <p>Next run <strong><time dateTime={clock.next_fire_at}>{new Date(clock.next_fire_at).toLocaleString(undefined, {
                dateStyle: "medium", timeStyle: "short",
              })}</time></strong> in your local time.</p>
            )}
          </div>
          <p>Open the schedule to run it now, review results or disable future runs.</p>
          <details onToggle={e => setShowToken(e.currentTarget.open)}>
            <summary>One-time API token (optional)</summary>
            {showToken && <>
              <p>The schedule works without this token. Copy it now if you need API access. You can rotate it later.</p>
              <CopyBlock label="Trigger token" value={minted.token} />
            </>}
          </details>
          <div className="quick-footer">
            <button className="btn primary" type="button" onClick={onClose}>View schedule</button>
          </div>
        </div>
      </ModalShell>
    );
  }

  return (
    <ModalShell
      title={minted.rotated ? "Token rotated" : `“${sub.name}” is live`}
      sub={minted.callback_secret ? "Copy the token and signing secret now. They are only shown once." : "Copy the token now. It is only shown once."}
      onClose={onClose}
      maxWidth="min(760px, 96vw)"
      dirty
      discardTitle="Close without copying the secrets?"
      discardMessage="They cannot be shown again after this panel closes."
    >
      <div className="contract">
        <section className="contract-section">
          <h4>Secrets — copy these now</h4>
          <CopyBlock
            label="Trigger token"
            value={minted.token}
            hint="Scoped to this automation only: it can invoke this one subscription and poll the runs it created. It can never reach the rest of the API."
          />
          {minted.callback_secret && (
            <CopyBlock
              label="Callback signing secret"
              value={minted.callback_secret}
              hint="Verify every delivery before trusting it."
            />
          )}
        </section>

        <section className="contract-section">
          <h4>Where everything else lives</h4>
          <p className="contract-note">
            The endpoint, request shape, variables, and response contract are always
            available at{" "}
            <Link className="link" href={`/app/automations/${sub.id}`} onClick={onClose}>
              Automations → {sub.name} → API
            </Link>
            {" "}— only the secrets above are shown once. Lost token? Rotate it there.
          </p>
        </section>
      </div>

      <div className="modal-footer secret-footer">
        <span className="helper">Store the token and secret in your secret manager.</span>
        <button className="btn primary" type="button" onClick={onClose}>
          {minted.callback_secret ? "I copied them" : "I copied the token"}
        </button>
      </div>
    </ModalShell>
  );
}
