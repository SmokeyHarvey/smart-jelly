import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { MouseEvent } from "react";

// Moving a floating panel by its grip (2026-10-06): mouse down
// on the grip hands the drag to AppKit (`start_window_drag`); once the
// window stops moving, where it ended up is saved (`remember_window_spot`)
// and it opens there from then on. Double-click puts it back.
//
// Only moves that follow a grab are saved: the backend also moves these
// windows itself (a card growing upward, the panel following the notch),
// and those must not be mistaken for the reader's choice.

let armedUntil = 0;
let settle: number | undefined;
let listening = false;

function listenForMoves() {
  if (listening) return;
  listening = true;
  void getCurrentWindow().onMoved(() => {
    if (Date.now() > armedUntil) return;
    // Still being dragged: keep the arm alive until it stops.
    armedUntil = Date.now() + 1500;
    window.clearTimeout(settle);
    settle = window.setTimeout(() => {
      armedUntil = 0;
      void invoke("remember_window_spot").catch(() => {});
    }, 350);
  });
}

/// Props for the element you drag a panel by.
export function gripProps() {
  return {
    onMouseDown: (e: MouseEvent) => {
      if (e.button !== 0 || (e.target as HTMLElement).closest("button, a, input, textarea")) return;
      listenForMoves();
      armedUntil = Date.now() + 1500;
      void invoke("start_window_drag").catch(() => {});
    },
    onDoubleClick: (e: MouseEvent) => {
      if ((e.target as HTMLElement).closest("button, a, input, textarea")) return;
      armedUntil = 0;
      void invoke("reset_window_spot").catch(() => {});
    },
    title: "Drag to move. Double-click to put it back.",
  };
}

