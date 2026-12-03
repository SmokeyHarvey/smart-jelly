import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import { fileName } from "../../lib/fileName";
import { ImportDialog, type ImportKind } from "./SettingsImport";

/// Memory, editable: every Memory tab and its data can be edited.
/// The pieces every Memory tab shares: one edit form, one person form, and
/// Import and Export beside the tabs.

/// Reloads on an edit, a forget, or a learning pass.
export function useMemoryReload(load: () => void) {
  useEffect(() => {
    const uns = [listen("memory-edited", load), listen("memory-forgot", load)];
    return () => { for (const un of uns) void un.then((f) => f()).catch(() => {}); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}

export interface EditField {
  key: string;
  label?: string;
  value: string;
  multiline?: boolean;
  placeholder?: string;
}

/// Edit in place: the fields, then Save and Cancel. Enter saves a
/// one-line field; Escape cancels.
export function EditForm({ fields, onSave, onCancel, note, saveLabel = "Save" }: {
  fields: EditField[];
  onSave: (values: Record<string, string>) => Promise<unknown>;
  onCancel: () => void;
  note?: string;
  saveLabel?: string;
}) {
  const [values, setValues] = useState<Record<string, string>>(() => Object.fromEntries(fields.map((f) => [f.key, f.value])));
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<string | null>(null);
  const save = () => {
    if (busy) return;
    setBusy(true);
    setTrouble(null);
    onSave(values)
      .catch((e) => setTrouble(typeof e === "string" ? e : "Jelly could not save that. Try again."))
      .finally(() => setBusy(false));
  };
  const key = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") { e.stopPropagation(); onCancel(); }
  };
  return (
    <form className="hyw-form mv-edit" onSubmit={(e) => { e.preventDefault(); save(); }} onKeyDown={key} onClick={(e) => e.stopPropagation()}>
      {fields.map((f, i) => {
        const input = f.multiline ? (
          <textarea rows={3} value={values[f.key]} placeholder={f.placeholder} autoFocus={i === 0} disabled={busy} onChange={(e) => setValues({ ...values, [f.key]: e.target.value })} />
        ) : (
          <input value={values[f.key]} placeholder={f.placeholder} autoFocus={i === 0} disabled={busy} onChange={(e) => setValues({ ...values, [f.key]: e.target.value })} />
        );
        return f.label ? <label key={f.key}>{f.label}{input}</label> : <div key={f.key} className="mv-edit-field">{input}</div>;
      })}
      <div className="hyw-form-actions">
        <button type="submit" className="hyw-save" disabled={busy}>{saveLabel}</button>
        <button type="button" className="hyw-quiet" onClick={onCancel}>Cancel</button>
        {(trouble || note) && <span className={`hyw-note${trouble ? " is-error" : ""}`} role={trouble ? "alert" : undefined}>{trouble ?? note}</span>}
      </div>
    </form>
  );
}

/// A person, as the reader says it: name, what they are to them, a note.
export function PersonForm({ personId, name = "", relation = "", note = "", onDone }: {
  personId?: string;
  name?: string;
  relation?: string;
  note?: string;
  onDone: () => void;
}) {
  return (
    <EditForm
      fields={[
        { key: "name", label: "Name", value: name, placeholder: "Their name" },
        { key: "relation", label: "What they are to you", value: relation, placeholder: "brother, client, manager…" },
        { key: "note", label: "A note", value: note, multiline: true, placeholder: "Anything Jelly should keep in mind about them" },
      ]}
      saveLabel={personId ? "Save" : "Add"}
      note="Your words. Jelly will not write over them."
      onCancel={onDone}
      onSave={(v) => (personId
        ? api.editMemoryPerson(personId, v.name, v.relation, v.note)
        : api.addMemoryPerson(v.name, v.relation, v.note)).then(onDone)}
    />
  );
}

/// The reader's own note about someone, as the ledger keeps it.
export function personNote(p: { other_facts: [string, { value: string; confidence: string }[]][] }): string {
  const notes = p.other_facts.find(([t]) => t === "note")?.[1] ?? [];
  return notes.filter((n) => n.confidence === "user_confirmed").map((n) => n.value).join(" ");
}

// ------------------------------------------------------- import and export

type Choice = "ai" | "supermemory" | "files" | "file";
const FILE_APPS: { kind: ImportKind; label: string }[] = [
  { kind: "meetings_csv", label: "Meeting notes (CSV)" },
  { kind: "dictation_zip", label: "Dictation history (ZIP)" },
  { kind: "agent_memory", label: "Another agent's memory" },
];

/// Import and Export beside the tabs. Import offers the
/// same sources as Settings; Export writes one Markdown file of everything
/// Jelly knows and says where it went.
export function ImportExport({ onOpenSupermemory }: { onOpenSupermemory: () => void }) {
  const [open, setOpen] = useState(false);
  const [choice, setChoice] = useState<Choice>("ai");
  const [app, setApp] = useState<ImportKind>("meetings_csv");
  const [dialog, setDialog] = useState<ImportKind | null>(null);
  const [exporting, setExporting] = useState(false);
  const [saved, setSaved] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => { if (box.current && !box.current.contains(e.target as Node)) setOpen(false); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); setOpen(false); } };
    window.addEventListener("mousedown", away);
    window.addEventListener("keydown", esc, true);
    return () => { window.removeEventListener("mousedown", away); window.removeEventListener("keydown", esc, true); };
  }, [open]);

  const next = () => {
    setOpen(false);
    if (choice === "supermemory") onOpenSupermemory();
    else setDialog(choice === "files" ? app : choice);
  };
  const exportAll = () => {
    if (exporting) return;
    setExporting(true);
    setSaved(null);
    void api.exportMemory()
      .then((r) => { if (r) setSaved(`Saved to ${r.folder}: ${fileName(r.path)}`); })
      .catch((e) => setSaved(typeof e === "string" ? e : "Jelly could not write the file. Try again."))
      .finally(() => setExporting(false));
  };

  const radio = (value: Choice, label: string) => (
    <label className={`mv-io-choice${choice === value ? " is-on" : ""}`}>
      <input type="radio" name="mv-import" className="set-radio" checked={choice === value} onChange={() => setChoice(value)} />
      <span>{label}</span>
    </label>
  );

  return (
    <div className="mv-io" ref={box}>
      <button type="button" className={`mv-ghost mv-io-btn${open ? " is-on" : ""}`} aria-expanded={open} onClick={() => setOpen((v) => !v)}>Import</button>
      <button type="button" className="mv-ghost mv-io-btn" disabled={exporting} onClick={exportAll}>{exporting ? "Exporting…" : "Export"}</button>
      {saved && <span className="mv-io-saved" role="status">{saved}</span>}
      {open && (
        <div className="mv-io-pop" role="dialog" aria-label="Import into memory">
          <h3>Import into memory</h3>
          <p>Pick where it comes from. The same as in onboarding and Settings.</p>
          <div className="mv-io-choices">
            {radio("ai", "ChatGPT, Claude or another AI app")}
            {radio("supermemory", "Supermemory")}
            {radio("files", "An export file from another app")}
            {choice === "files" && (
              <div className="mv-io-apps">
                {FILE_APPS.map((a) => (
                  <button key={a.kind} type="button" className={`hyw-chip${app === a.kind ? " is-on" : ""}`} aria-pressed={app === a.kind} onClick={() => setApp(a.kind)}>{a.label}</button>
                ))}
              </div>
            )}
            {radio("file", "A file or pasted text")}
          </div>
          <div className="mv-io-foot">
            <button type="button" className="cg-small-btn" onClick={() => setOpen(false)}>Cancel</button>
            <button type="button" className="cg-small-btn is-primary" onClick={next}>Next</button>
          </div>
          <h3>Export</h3>
          <p>One Markdown file of everything Jelly knows, to keep or move. Export asks where to save it, starting in Downloads.</p>
        </div>
      )}
      {dialog && <ImportDialog kind={dialog} onClose={() => setDialog(null)} />}
    </div>
  );
}
