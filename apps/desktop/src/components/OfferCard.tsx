import { useEffect, useState } from "react";
import { api } from "../lib/tauri";
import type { Offer, OfferChoice } from "../types";

/// What Jelly knows, the offer, and the choices. A tap asks
/// Jelly that choice (or opens the draft it already made); nothing is made
/// or sent until its own button after that.
export function OfferCard({ offer, onChoose }: { offer: Offer; onChoose: (c: OfferChoice) => void }) {
  return (
    <div className="cg-offer" role="group" aria-label="Jelly offers">
      <div className="cg-offer-head">
        <span className="cg-offer-mark"><img src="/jelly-icon.png" alt="" width={15} height={15} /></span>
        <span className="cg-offer-text">
          {offer.why && <span className="cg-offer-why">{offer.why}</span>}
          <span className="cg-offer-q">{offer.question}</span>
        </span>
      </div>
      <div className="cg-offer-choices">
        {offer.choices.map((c, i) => (
          <button key={c.label} type="button" className={`cg-offer-choice${i === 0 && (c.ask || c.open_chat) ? " is-primary" : ""}`} onClick={() => onChoose(c)}>
            {c.label}
          </button>
        ))}
      </div>
    </div>
  );
}

/// Whether a choice does something ("Not now" doesn't).
export function choiceActs(c: OfferChoice): boolean {
  return Boolean(c.ask || c.open_chat || c.ready_later);
}

/// A choice tapped outside a chat: opens the draft, puts it off, or asks
/// Jelly in a new chat in the main window; and tells Jelly what the reader
/// did, which shapes its next offers.
export function runOfferChoice(offer: Offer, c: OfferChoice) {
  if (offer.id) void api.offerDecided(offer.id, choiceActs(c) ? "taken" : "dismissed").catch(() => {});
  if (c.open_chat) void api.openChatInMain(c.open_chat).catch(() => {});
  else if (c.ready_later && c.later_until) void api.readyLaterUntil(c.ready_later, c.later_until).catch(() => {});
  else if (c.ask) void api.askInMain(c.ask).catch(() => {});
}

/// The offer for a page (a call's notes, a call's prep), weighed once by
/// Jelly and gone once the reader chooses.
export function PageOffer({ load, deps }: { load: () => Promise<Offer | null>; deps: unknown[] }) {
  const [offer, setOffer] = useState<Offer | null>(null);
  useEffect(() => {
    let live = true;
    setOffer(null);
    void load().then((o) => live && setOffer(o)).catch(() => {});
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
  if (!offer) return null;
  return (
    <div className="pg-offer">
      <OfferCard
        offer={offer}
        onChoose={(c) => {
          setOffer(null);
          runOfferChoice(offer, c);
        }}
      />
    </div>
  );
}
