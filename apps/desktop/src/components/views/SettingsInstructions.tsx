import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import type { Instruction } from "../../types";

/// Standing instructions: what Jelly should pay extra attention to, and
/// what it must never remember or act on. Lifted out of the old
/// Permissions screen unchanged -- these are chip editors, not rows, and
/// they already work.
export function SettingsInstructions() {
  const [emphasize, setEmphasize] = useState<Instruction[]>([]);
  const [ignore, setIgnore] = useState<Instruction[]>([]);
  const [emphasizeInput, setEmphasizeInput] = useState("");
  const [ignoreInput, setIgnoreInput] = useState("");

  useEffect(() => {
    void api.listInstructions("emphasize").then(setEmphasize).catch(() => {});
    void api.listInstructions("ignore").then(setIgnore).catch(() => {});
  }, []);

  const add = (kind: "emphasize" | "ignore") => {
    const text = kind === "emphasize" ? emphasizeInput.trim() : ignoreInput.trim();
    if (!text) return;
    void api.addInstruction(kind, text).then((created) => {
      if (kind === "emphasize") {
        setEmphasize((v) => [...v, created]);
        setEmphasizeInput("");
      } else {
        setIgnore((v) => [...v, created]);
        setIgnoreInput("");
      }
    });
  };
  const remove = (kind: "emphasize" | "ignore", id: string) => {
    void api.removeInstruction(id).then(() => {
      if (kind === "emphasize") setEmphasize((v) => v.filter((i) => i.id !== id));
      else setIgnore((v) => v.filter((i) => i.id !== id));
    });
  };

  return (
    <div className="instructions-grid">
      <InstructionPanel
        title="Things to emphasize"
        kind="emphasize"
        items={emphasize}
        input={emphasizeInput}
        onInputChange={setEmphasizeInput}
        onAdd={() => add("emphasize")}
        onRemove={(id) => remove("emphasize", id)}
      />
      <InstructionPanel
        title="Things to ignore"
        kind="ignore"
        items={ignore}
        input={ignoreInput}
        onInputChange={setIgnoreInput}
        onAdd={() => add("ignore")}
        onRemove={(id) => remove("ignore", id)}
      />
    </div>
  );
}

function InstructionPanel({
  title,
  kind,
  items,
  input,
  onInputChange,
  onAdd,
  onRemove,
}: {
  title: string;
  kind: "emphasize" | "ignore";
  items: Instruction[];
  input: string;
  onInputChange: (v: string) => void;
  onAdd: () => void;
  onRemove: (id: string) => void;
}) {
  return (
    <div className="instruction-panel">
      <div className="instruction-head">
        <span className="instruction-title">{title}</span>
      </div>
      <div className="chip-input-box">
        {items.map((item) => (
          <span className={`chip ${kind}`} key={item.id}>
            {item.text}
            <button onClick={() => onRemove(item.id)}>✕</button>
          </span>
        ))}
        <input
          className="chip-add-input"
          placeholder="Add and press Enter"
          value={input}
          onChange={(e) => onInputChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              onAdd();
            }
          }}
        />
      </div>
    </div>
  );
}
