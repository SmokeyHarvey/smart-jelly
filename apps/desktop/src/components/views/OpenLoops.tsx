import type { NavView } from "../../types";
import { Tasks, type LoopsFilter } from "./Tasks";
import { MailDigest } from "./MailDigest";

export type OpenLoopView = "tasks" | "mail";
type Section = LoopsFilter | "mail";

/// Open Loops (2026-11-24): the state filters and the direction
/// row sit over the list (Tasks); Mail is in the tray's Mail tab,
/// and is still drawn here when something opens the mail view.
export function OpenLoops({
  activeView,
  openSection = null,
}: {
  activeView: OpenLoopView;
  onNavigate: (view: NavView) => void;
  /// A tab to open on arrival (the onboarding tour lands on Done).
  openSection?: Section | null;
}) {
  if (activeView === "mail" || openSection === "mail") {
    return (
      <section className="lp-page">
        <div className="lp-mail"><MailDigest /></div>
      </section>
    );
  }
  return (
    <section className="lp-page">
      {/* Only the reader's own loops here: Jelly's
          iMessage jobs and agents' routines are not loops. */}
      <Tasks key={openSection ?? "all"} section={openSection} />
    </section>
  );
}
