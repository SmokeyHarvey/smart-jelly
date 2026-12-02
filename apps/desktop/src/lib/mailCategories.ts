// Shared between the menu-bar popover (`Popover.tsx`) and the main-app
// Mail Digest (`views/MailDigest.tsx`) so the five categories
// `MAIL_CLASSIFY_INSTRUCTIONS` (deliberation.rs) recognizes read the same
// way in both surfaces, rather than two independently-drifting copies.

import type { MailCategory } from "../types";

export const CATEGORY_LABEL: Record<string, string> = {
  security: "Security",
  billing: "Billing",
  delivery: "Delivery",
  event: "Event",
  work: "Work",
};

// Security first -- it's the one category that never auto-expires (see
// `Storage::sweep_mail_item_retention`), so it belongs at the top of any
// grouped view regardless of how many items are actually in it.
export const CATEGORY_ORDER: MailCategory[] = ["security", "billing", "delivery", "event", "work"];

// The design-token accent each category borrows, matching the popover's
// own fixed mapping (`app.css`'s `.mail-category-*`) so the same category
// reads as the same color in both surfaces.
export const CATEGORY_COLOR_VAR: Record<string, string> = {
  security: "--critical",
  billing: "--series-4",
  delivery: "--series-3",
  event: "--series-2",
  work: "--series-1",
};
