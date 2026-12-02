import { useEffect, useState } from "react";
import { api } from "./tauri";
import { OS } from "./os";

/// The Ask Jelly key shown on buttons: one key per feature. Empty when
/// holding it is switched off in Settings › Ask Jelly: then there is no key to show.
export function useAskKey(): string {
  const [hold, setHold] = useState(true);
  useEffect(() => {
    void api.getTapChord().then(setHold).catch(() => {});
  }, []);
  return hold ? OS.askKey : "";
}
