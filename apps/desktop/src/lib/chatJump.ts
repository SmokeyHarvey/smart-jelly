import { api } from "./tauri";

/// "See what X made": the agent's
/// chat opens on the reply where it showed that work. A jump asked before
/// the chat is open waits here until it has loaded.
let pending: { agentId: string; at: number } | null = null;

export function showAgentWork(agentId: string, at: number) {
  pending = { agentId, at };
  window.dispatchEvent(new CustomEvent("agent-chat-jump", { detail: pending }));
  void api.openAgentInMain(agentId).catch(() => {});
}

/// The jump waiting for this agent's chat, taken once.
export function takeAgentJump(agentId: string): number | null {
  if (!pending || pending.agentId !== agentId) return null;
  const at = pending.at;
  pending = null;
  return at;
}
