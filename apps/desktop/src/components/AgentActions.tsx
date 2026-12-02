import { useState, type ReactNode } from "react";
import { api } from "../lib/tauri";
import type { Agent } from "../types";

/// Renaming and deleting an agent, the way a chat is renamed and deleted
/// (people can rename and delete their agents at any time). The
/// sidebar row and the agent's name in its chat's top bar share it.
export function useAgentActions(agent: Agent | null, onChanged: (deletedId?: string) => void) {
  const [menu, setMenu] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [draft, setDraft] = useState(agent?.name ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const close = () => {
    setMenu(false);
    setConfirming(false);
    setError(null);
  };
  return {
    menu,
    renaming,
    confirming,
    draft,
    busy,
    error,
    setDraft,
    close,
    toggle: () => (menu ? close() : setMenu(true)),
    startRename: () => {
      close();
      setDraft(agent?.name ?? "");
      setRenaming(true);
    },
    cancelRename: () => { setRenaming(false); setError(null); },
    saveRename: () => {
      setRenaming(false);
      const name = draft.trim().slice(0, 40);
      if (!agent || !name || name === agent.name) return;
      // A rename that did not save comes back open with their words in it
      // (2026-11-18: it failed without a word and the old name returned).
      setError(null);
      void api
        .agentUpdate(agent.id, { name })
        .then(() => onChanged())
        .catch((e) => {
          setError(typeof e === "string" && e ? e : "That name didn’t save. Press Return to try again.");
          setDraft(name);
          setRenaming(true);
        });
    },
    askDelete: () => setConfirming(true),
    /// The default agent, "Jelly", can be renamed but not removed.
    kept: Boolean(agent?.is_default),
    remove: () => {
      if (!agent || busy) return;
      setBusy(true);
      setError(null);
      void api
        .agentForget(agent.id)
        .then(() => {
          setBusy(false);
          close();
          onChanged(agent.id);
        })
        .catch((e) => {
          setBusy(false);
          setError(typeof e === "string" && e ? e : "Couldn’t delete it just now. Try again in a moment.");
        });
    },
  };
}

export type AgentActions = ReturnType<typeof useAgentActions>;

/// Rename and Delete, Delete asking once: an agent's chat, notes, library
/// and logins go with it, which a chat's delete has none of.
/// `before`: the agent header's own items, above Rename.
export function AgentMenu({ actions, name, before }: { actions: AgentActions; name: string; before?: ReactNode }) {
  if (actions.confirming) {
    return (
      <div className="cg-chat-menu ag-delete-confirm" role="menu">
        <p className="ag-delete-text">Delete {name}? Its chat, notes, library and logins go too.</p>
        {actions.error && <p className="ag-delete-error">{actions.error}</p>}
        <button type="button" role="menuitem" className="is-danger" disabled={actions.busy} onClick={actions.remove}>{actions.busy ? "Deleting…" : "Delete"}</button>
        <button type="button" role="menuitem" onClick={actions.close}>Cancel</button>
      </div>
    );
  }
  return (
    <div className={`cg-chat-menu${before ? " ag-head-menu" : ""}`} role="menu">
      {before}
      {before && <span className="ag-head-menu-line" />}
      <button type="button" role="menuitem" onClick={actions.startRename}>Rename</button>
      {!actions.kept && <button type="button" role="menuitem" className="is-danger" onClick={actions.askDelete}>Delete</button>}
    </div>
  );
}

export function AgentRenameInput({ actions, className }: { actions: AgentActions; className: string }) {
  return (
    <input
      className={className}
      aria-label="Agent name"
      aria-invalid={actions.error ? true : undefined}
      title={actions.error ?? undefined}
      value={actions.draft}
      maxLength={40}
      autoFocus
      onChange={(e) => actions.setDraft(e.target.value)}
      onBlur={actions.saveRename}
      onKeyDown={(e) => {
        if (e.key === "Enter") actions.saveRename();
        if (e.key === "Escape") actions.cancelRename();
      }}
    />
  );
}
