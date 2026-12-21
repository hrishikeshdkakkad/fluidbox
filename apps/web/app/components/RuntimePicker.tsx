import type { HarnessInfo } from "../lib/api";

type Choice = { harnesses: HarnessInfo[]; harness: string; model: string };

export function ModelPicker({ harnesses, harness, model, busy, harnessesLoading, onChange }: Choice & {
  busy: boolean;
  harnessesLoading: boolean;
  onChange: (harness: string, model: string) => void;
}) {
  const modelOptions = harnesses.flatMap(runtime => runtime.models.map(option => ({ runtime, option })));
  const selected = modelOptions.findIndex(({ runtime, option }) =>
    runtime.available && runtime.id === harness && option.id === model);
  return (
    <label className="field">
      <span className="lab">Model</span>
      <select className="inp" value={selected} disabled={busy || harnessesLoading}
        onChange={e => {
          const chosen = modelOptions[Number(e.target.value)];
          onChange(chosen.runtime.id, chosen.option.id);
        }}>
        <option value={-1} disabled>{harnessesLoading ? "Loading models…" : "Select a model"}</option>
        {modelOptions.map(({ runtime, option }, index) =>
          <option value={index} key={runtime.id + option.id} disabled={!runtime.available}>
            {option.display_name} · {runtime.display_name}{runtime.available ? "" : " (unavailable)"}
          </option>
        )}
      </select>
    </label>
  );
}

export function EffortPicker({ harnesses, harness, model, value, onChange, disabled }: Choice & {
  value: string;
  onChange: (level: string) => void;
  disabled?: boolean;
}) {
  const runtime = harnesses.find(h => h.id === harness);
  const selected = runtime?.models.find(m => m.id === model);
  const levels = selected?.effort_levels ?? [];
  const stale = !!value && !levels.includes(value);
  return <>
    {runtime?.model_source === "fallback" && <span className="helper">Using configured models. The provider’s model list is unavailable.</span>}
    {(levels.length > 0 || stale) && <label className="field">
      <span className="lab">Reasoning effort</span>
      <select className="inp" disabled={disabled} value={value} onChange={e => onChange(e.target.value)}>
        <option value="">{selected?.default_effort ? `Default (${selected.default_effort})` : "Runtime default"}</option>
        {stale && <option disabled value={value}>{value} (unavailable)</option>}
        {levels.map(level => <option key={level} value={level}>
          {level === "xhigh" ? "Extra high" : level[0].toUpperCase() + level.slice(1)}
        </option>)}
      </select>
    </label>}
  </>;
}
