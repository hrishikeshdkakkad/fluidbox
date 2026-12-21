"use client";

import { useId, useMemo, useState } from "react";

/* A schedule picker that speaks in days and times, not cron fields.
 *
 * The control plane still stores a cron expression — that is the scheduler's
 * contract and it does not change. This component just stops asking a person to
 * author one: it builds the expression from a frequency + time, prints the
 * schedule back as a sentence so intent is confirmable, and keeps a raw-cron
 * escape hatch for the shapes a preset cannot express. */

export type Frequency = "hourly" | "daily" | "weekdays" | "weekly" | "monthly" | "custom";

const DAYS = [
  { value: 1, short: "Mon", long: "Monday" },
  { value: 2, short: "Tue", long: "Tuesday" },
  { value: 3, short: "Wed", long: "Wednesday" },
  { value: 4, short: "Thu", long: "Thursday" },
  { value: 5, short: "Fri", long: "Friday" },
  { value: 6, short: "Sat", long: "Saturday" },
  { value: 0, short: "Sun", long: "Sunday" },
];

const FREQUENCIES: { id: Frequency; label: string }[] = [
  { id: "hourly", label: "Every hour" },
  { id: "daily", label: "Every day" },
  { id: "weekdays", label: "Weekdays" },
  { id: "weekly", label: "Every week" },
  { id: "monthly", label: "Every month" },
  { id: "custom", label: "Custom cron" },
];

interface BuilderState {
  frequency: Frequency;
  time: string; // "HH:MM"
  minute: string; // hourly only, "MM"
  days: number[]; // weekly only
  dayOfMonth: number; // monthly only
  raw: string; // custom only
}

const DEFAULT_STATE: BuilderState = {
  frequency: "daily",
  time: "07:00",
  minute: "00",
  days: [1],
  dayOfMonth: 1,
  raw: "",
};

// The control plane uses Rust cron, where SUN=1 through SAT=7. Emit
// names so a Monday in the picker is unambiguous on the wire.
const dayName = (value: number) => DAYS.find(day => day.value === value)!.short.toUpperCase();
function dayNumber(token: string) {
  if (/^[1-7]$/.test(token)) return Number(token) - 1;
  return DAYS.find(day => day.short.toUpperCase() === token.toUpperCase())?.value;
}

function scheduleIssue(state: BuilderState): string {
  if (state.frequency === "custom") return state.raw.trim() ? "" : "Enter a cron expression.";
  if (state.frequency === "hourly") {
    return /^\d{1,2}$/.test(state.minute) && Number(state.minute) <= 59 ? "" : "Choose a minute from 0 to 59.";
  }
  if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(state.time)) return "Choose a time.";
  if (state.frequency === "weekly" && !state.days.length) return "Pick at least one day.";
  if (state.frequency === "monthly" && (!Number.isInteger(state.dayOfMonth) || state.dayOfMonth < 1 || state.dayOfMonth > 28)) {
    return "Choose a day from 1 to 28.";
  }
  return "";
}

/** Build the cron expression a given builder state represents. */
export function buildCron(state: BuilderState): string {
  if (scheduleIssue(state)) return "";
  const [hh, mm] = state.time.split(":");
  const hour = String(Number(hh ?? 0));
  const minute = String(Number(mm ?? 0));
  switch (state.frequency) {
    case "hourly":
      return `${Number(state.minute || 0)} * * * *`;
    case "daily":
      return `${minute} ${hour} * * *`;
    case "weekdays":
      return `${minute} ${hour} * * MON-FRI`;
    case "weekly": {
      const days = [...state.days].sort((a, b) => a - b).map(dayName);
      return `${minute} ${hour} * * ${days.join(",")}`;
    }
    case "monthly":
      return `${minute} ${hour} ${state.dayOfMonth} * *`;
    case "custom":
      return state.raw;
  }
}

export const DEFAULT_CRON = buildCron(DEFAULT_STATE);

/** Recover a builder state from a cron string so an existing schedule opens in
 *  the picker rather than dumping the user into the raw field. Anything this
 *  does not recognise round-trips through `custom`, never silently rewritten. */
export function parseCron(cron: string): BuilderState {
  const trimmed = cron.trim();
  if (!trimmed) return { ...DEFAULT_STATE, frequency: "custom", raw: "" };
  const parts = trimmed.split(/\s+/);
  if (parts.length !== 5) return { ...DEFAULT_STATE, frequency: "custom", raw: trimmed };
  const [min, hour, dom, month, dow] = parts;
  const numeric = (v: string) => /^\d+$/.test(v);
  const pad = (v: string) => String(Number(v)).padStart(2, "0");

  if (Number(min) > 59 || Number(hour) > 23) return { ...DEFAULT_STATE, frequency: "custom", raw: trimmed };
  if (numeric(min) && hour === "*" && dom === "*" && month === "*" && dow === "*") {
    return { ...DEFAULT_STATE, frequency: "hourly", minute: pad(min) };
  }
  if (numeric(min) && numeric(hour) && month === "*") {
    const time = `${pad(hour)}:${pad(min)}`;
    if (dom === "*" && dow === "*") return { ...DEFAULT_STATE, frequency: "daily", time };
    if (dom === "*") {
      if (/^(2-6|mon-fri)$/i.test(dow)) return { ...DEFAULT_STATE, frequency: "weekdays", time };
      // The old dashboard wrote 1-5 for weekdays. Reflect what actually runs.
      const days = dow === "1-5" ? [0, 1, 2, 3, 4] : dow.split(",").map(dayNumber);
      if (days.every((d): d is number => d !== undefined)) {
        return { ...DEFAULT_STATE, frequency: "weekly", time, days };
      }
    }
    if (numeric(dom) && Number(dom) >= 1 && Number(dom) <= 28 && dow === "*") {
      return { ...DEFAULT_STATE, frequency: "monthly", time, dayOfMonth: Number(dom) };
    }
  }
  return { ...DEFAULT_STATE, frequency: "custom", raw: trimmed };
}

/** The schedule as a sentence. This is the part a person actually checks. */
export function describeSchedule(selection: BuilderState, timezone: string): string {
  const state = selection.frequency === "custom" ? parseCron(selection.raw) : selection;
  const issue = scheduleIssue(state);
  if (issue) return issue;
  const zone = timezone.trim() || "UTC";
  const at = (() => {
    const [hh, mm] = state.time.split(":");
    return `${hh ?? "00"}:${mm ?? "00"}`;
  })();
  switch (state.frequency) {
    case "hourly":
      return Number(state.minute) === 0
        ? `Every hour on the hour, ${zone}`
        : `${Number(state.minute)} minute${Number(state.minute) === 1 ? "" : "s"} past every hour, ${zone}`;
    case "daily":
      return `Every day at ${at}, ${zone}`;
    case "weekdays":
      return `Monday to Friday at ${at}, ${zone}`;
    case "weekly": {
      const names = [...state.days]
        .sort((a, b) => (a === 0 ? 7 : a) - (b === 0 ? 7 : b))
        .map((d) => DAYS.find((day) => day.value === d)?.long ?? "")
        .filter(Boolean);
      const list =
        names.length === 1
          ? names[0]
          : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
      return `Every ${list} at ${at}, ${zone}`;
    }
    case "monthly": {
      const n = state.dayOfMonth;
      const suffix = n % 10 === 1 && n !== 11 ? "st" : n % 10 === 2 && n !== 12 ? "nd" : n % 10 === 3 && n !== 13 ? "rd" : "th";
      return `The ${n}${suffix} of every month at ${at}, ${zone}`;
    }
    case "custom":
      return state.raw.trim() ? `Custom cron, ${zone}` : "Enter a cron expression";
  }
}

function timezones(): string[] {
  // Intl.supportedValuesOf is widely available; fall back to a short list so the
  // field is never empty on an older engine.
  const intl = Intl as typeof Intl & { supportedValuesOf?: (key: string) => string[] };
  try {
    const all = intl.supportedValuesOf?.("timeZone");
    if (all && all.length > 0) return all;
  } catch {
    /* fall through */
  }
  return ["UTC", "America/New_York", "America/Chicago", "America/Los_Angeles", "Europe/London", "Europe/Berlin", "Asia/Kolkata", "Asia/Singapore", "Asia/Tokyo", "Australia/Sydney"];
}

export function ScheduleBuilder({
  cron,
  timezone,
  onCron,
  onTimezone,
}: {
  cron: string;
  timezone: string;
  onCron: (cron: string) => void;
  onTimezone: (timezone: string) => void;
}) {
  // Only explicit edits publish a cron. Restoring a draft or opening an
  // existing clock must never replace its value with the daily default.
  const [picker, setPicker] = useState<{ cron: string; state: BuilderState } | null>(null);
  const state = picker?.cron === cron ? picker.state : parseCron(cron);
  const zones = useMemo(() => timezones(), []);
  const cronHintId = useId();

  const patch = (next: Partial<BuilderState>) => {
    const updated = { ...state, ...next };
    const expression = buildCron(updated);
    setPicker({ cron: expression, state: updated });
    onCron(expression);
  };
  const toggleDay = (day: number) => patch({
    days: state.days.includes(day) ? state.days.filter(d => d !== day) : [...state.days, day],
  });
  const generated = buildCron(state);

  return (
    <div className="sched">
      <div className="field">
        <span className="lab">How often</span>
        <div className="sched-freq" role="group" aria-label="Frequency">
          {FREQUENCIES.map((option) => (
            <button
              key={option.id}
              type="button"
              className={`sched-freq-option ${state.frequency === option.id ? "on" : ""}`}
              aria-pressed={state.frequency === option.id}
              onClick={() => {
                if (option.id === state.frequency) return;
                if (option.id === "custom") {
                  setPicker({ cron, state: { ...state, frequency: "custom", raw: cron } });
                } else {
                  patch({ frequency: option.id });
                }
              }}
            >
              {option.label}
            </button>
          ))}
        </div>
      </div>

      <div className="sched-detail">
        {state.frequency === "hourly" && (
          <label className="field sched-narrow">
            <span className="lab">At minute</span>
            <input
              className="inp mono"
              type="number"
              min={0}
              max={59}
              value={state.minute}
              onChange={(event) => patch({ minute: event.target.value })}
            />
          </label>
        )}

        {state.frequency !== "hourly" && state.frequency !== "custom" && (
          <label className="field sched-narrow">
            <span className="lab">At</span>
            <input
              className="inp"
              type="time"
              value={state.time}
              onChange={(event) => patch({ time: event.target.value })}
            />
          </label>
        )}

        {state.frequency === "weekly" && (
          <div className="field">
            <span className="lab">On these days</span>
            <div className="sched-days">
              {DAYS.map((day) => (
                <button
                  key={day.value}
                  type="button"
                  className={`sched-day ${state.days.includes(day.value) ? "on" : ""}`}
                  aria-pressed={state.days.includes(day.value)}
                  onClick={() => toggleDay(day.value)}
                >
                  {day.short}
                </button>
              ))}
            </div>
          </div>
        )}

        {state.frequency === "monthly" && (
          <label className="field sched-narrow">
            <span className="lab">Day of month</span>
            <input
              className="inp mono"
              type="number"
              min={1}
              max={28}
              value={state.dayOfMonth || ""}
              onChange={(event) => patch({ dayOfMonth: Number(event.target.value) })}
            />
            <span className="field-hint">1–28, so every month fires.</span>
          </label>
        )}

        {state.frequency === "custom" && (
          <label className="field">
            <span className="lab">Cron expression</span>
            <input
              className="inp mono"
              value={state.raw}
              onChange={(event) => patch({ raw: event.target.value })}
              placeholder="0 7 * * MON-FRI"
              aria-describedby={cronHintId}
            />
            <span className="field-hint" id={cronHintId}>
              Use weekday names such as MON when importing cron. FluidBox counts SUN as 1
              through SAT as 7. When you specify both day of month and weekday, both must match.
            </span>
          </label>
        )}

        <label className="field sched-zone">
          <span className="lab">Timezone</span>
          <input
            className="inp"
            list="fbx-timezones"
            value={timezone}
            onChange={(event) => onTimezone(event.target.value)}
            placeholder="UTC"
          />
          <datalist id="fbx-timezones">
            {zones.map((zone) => (
              <option key={zone} value={zone} />
            ))}
          </datalist>
        </label>
      </div>

      <p className="sched-summary" role="status">
        <span>{describeSchedule(state, timezone)}</span>
        {state.frequency === "custom" && generated.trim() && <code className="sched-cron">{generated}</code>}
      </p>
    </div>
  );
}

/** The browser's timezone, so the default matches where the person lives
 *  instead of silently meaning UTC. */
export function localTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}
