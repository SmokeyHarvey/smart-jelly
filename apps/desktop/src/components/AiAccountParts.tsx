import { useEffect, useId, useState } from "react";
import { api } from "../lib/tauri";
import { checkedWords, usageWords, usedPercent } from "../lib/aiAccounts";
import { Icon } from "./Icon";
import type { AiAccountId, AiAccountOptions, AiUsage } from "../types";

/// The parts the top bar's menu and Settings share for an AI account, so
/// the two say the same thing.

/// An account's own mark, or a key for the person's own key.
export function AiMark({ id }: { id: AiAccountId | "key" }) {
  if (id === "key") return <span className="aa-icon aa-letter" aria-hidden="true"><Icon name="key" size={18} /></span>;
  return <img className="aa-icon" src={`/brand/agents/${id}.png`} alt="" width={36} height={36} />;
}

/// What is left of each limit, as the account's own app reported it, and
/// when that was read. Nothing when it has reported none yet.
export function AiUsageLines({ usage }: { usage: AiUsage | null }) {
  if (!usage || usage.windows.length === 0) return null;
  return (
    <div className="use-meters">
      {usage.windows.map((w) => {
        const used = usedPercent(w);
        return (
          <div key={`${w.kind}-${w.label}`} className="use-meter">
            <div className="use-meter-head">
              <strong>{w.label}</strong>
              <span className="use-meter-left">{usageWords(w)}</span>
            </div>
            {used !== null && <span className="use-bar"><span className="use-bar-fill" style={{ width: `${used}%` }} /></span>}
          </div>
        );
      })}
      <p className="use-meter-desc">{checkedWords(usage.checked_at)}</p>
    </div>
  );
}

/// The model and how hard Jelly thinks, for one account
/// (`ai_account_options`). A pick is saved as it is made.
export function AiAccountChoices({ id, menu = false }: { id: AiAccountId; menu?: boolean }) {
  const [o, setO] = useState<AiAccountOptions | null>(null);
  const [said, setSaid] = useState<string | null>(null);
  const group = useId();
  useEffect(() => {
    setO(null);
    void api.aiAccountOptions(id).then(setO).catch(() => {});
  }, [id]);
  const save = (model: string, effort: string) => {
    if (!o) return;
    const before = o;
    setSaid(null);
    setO({ ...o, model, effort });
    void api.setAiAccountOptions(id, model, effort).then(setO).catch((e) => { setO(before); setSaid(typeof e === "string" ? e : "That didn't save. Try again."); });
  };
  // Unset, the first one listed is what Jelly uses.
  const model = o && o.models.some((m) => m.value === o.model) ? o.model : o?.models[0]?.value ?? "";
  const efforts = o?.efforts ?? [];
  const label = menu ? "acct-sub-label" : "aa-label";
  // A choice the account's own app does not offer is not shown: one model
  // is no choice, and no efforts is no effort setting.
  const pickModel = !o || o.models.length > 1;
  const pickEffort = !o || efforts.length > 0;
  return (
    <>
      {pickModel && <div className={label}>Model</div>}
      {pickModel && <div className="set-rows aa-rows">
        {o?.models.map((m) => (
          <div key={m.value} className="set-row">
            <div className="set-row-text"><strong>{m.label}</strong>{m.note && <p>{m.note}</p>}</div>
            <div className="set-row-control">
              <input type="radio" name={group} className="set-radio" aria-label={m.label} checked={model === m.value} onChange={() => save(m.value, o.effort)} />
            </div>
          </div>
        ))}
      </div>}
      {pickEffort && !menu && <div className={label}>Effort</div>}
      {pickEffort && <div className="set-rows aa-rows">
        <div className="set-row">
          <div className="set-row-text"><strong>How hard Jelly thinks</strong><p>Higher is more careful and slower, and uses more of your plan.</p></div>
          <div className="set-row-control">
            <select className="set-select" aria-label="How hard Jelly thinks" disabled={!o} value={o?.effort ?? ""} onChange={(e) => o && save(o.model, e.target.value)}>
              {!efforts.some((c) => c.value === "") && <option value="">Default</option>}
              {efforts.map((c) => <option key={c.value} value={c.value}>{c.value === "" ? "Default" : c.label}</option>)}
            </select>
          </div>
        </div>
      </div>}
      {said && <div className="set-note is-error">{said}</div>}
    </>
  );
}
