// How any view asks for something to be forgotten.
//
// The request goes to one sheet mounted at the app root (`ForgetSheet`),
// which shows the manifest and holds the only confirm button. Views never
// call `forgetApply` themselves: forgetting is irreversible, and a review
// the reader actually reads is the whole point.

export type ForgetKind = "person" | "entity" | "workstream" | "episode" | "meeting" | "procedure";

export interface ForgetTarget {
  kind: ForgetKind;
  /// The record's key. An entity's is `kind:name` (see `entityId`).
  id: string;
}

const EVENT = "jelly:forget-request";

export function requestForget(target: ForgetTarget) {
  window.dispatchEvent(new CustomEvent<ForgetTarget>(EVENT, { detail: target }));
}

export function onForgetRequest(fn: (target: ForgetTarget) => void): () => void {
  const handler = (e: Event) => fn((e as CustomEvent<ForgetTarget>).detail);
  window.addEventListener(EVENT, handler);
  return () => window.removeEventListener(EVENT, handler);
}

/// The world model keys entities by name and kind, not by an id.
export function entityId(kind: string, name: string): string {
  return `${kind}:${name}`;
}
