import { useState, type ReactNode } from "react";
import { api } from "../../lib/tauri";

/// The primitive every Settings screen is built from: a label and its
/// explanation on the left, one control on the right, a hairline between
/// siblings. Written once so a permission grant, a toggle and a link all
/// sit on the same grid -- the previous screens each invented their own
/// layout, which is why nothing lined up.
export function SettingCard({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <section className="set-card">
      {title && <h3 className="set-card-title">{title}</h3>}
      <div className="set-rows">{children}</div>
    </section>
  );
}

export function SettingRow({
  label,
  desc,
  control,
}: {
  label: string;
  desc?: ReactNode;
  control: ReactNode;
}) {
  return (
    <div className="set-row">
      <div className="set-row-text">
        <strong>{label}</strong>
        {desc && <p>{desc}</p>}
      </div>
      <div className="set-row-control">{control}</div>
    </div>
  );
}

export function Toggle({
  on,
  onChange,
  label,
  disabled,
}: {
  on: boolean;
  onChange: (v: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <label className="switch" aria-label={label}>
      <input type="checkbox" checked={on} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span className="switch-track" />
    </label>
  );
}

/// A state, not an action. Kept only for things that genuinely have no
/// switch -- "Local storage", "Protected" -- never for a permission,
/// which now uses `PermissionToggle` so every row in Settings reads the
/// same way.
export function StatusPill({
  tone,
  children,
  onClick,
}: {
  tone: "good" | "warn" | "neutral";
  children: ReactNode;
  onClick?: () => void;
}) {
  const cls = `set-pill is-${tone}`;
  return onClick ? (
    <button type="button" className={cls} onClick={onClick}>{children}</button>
  ) : (
    <span className={cls}>{children}</span>
  );
}

/// A macOS permission, as a toggle.
///
/// Every other row in Settings is a switch, and permissions were three
/// different controls -- a green "Granted" pill, a red "Grant" pill, a
/// grey "Not granted" -- so the one thing a reader could act on looked
/// different depending on its answer.
///
/// A toggle has to do something in both directions or it is a lie, and an
/// app cannot revoke a macOS permission: it can only ask. So off-to-on
/// requests it, and on-to-off opens the System Settings pane where
/// revoking is actually possible. Both directions move the reader toward
/// what they wanted; neither pretends we hold a switch we do not.
///
/// macOS also prompts exactly once. After a denial `requestAccess`
/// returns the stored answer without showing anything, which is why a
/// refused permission opens System Settings too rather than silently
/// doing nothing -- see `permissions::open_privacy_settings`.
export function PermissionToggle({
  granted,
  label,
  pane,
  onRequest,
  onChanged,
}: {
  granted: boolean;
  label: string;
  /// The System Settings anchor, e.g. "accessibility".
  pane: string;
  /// Only called when not yet granted; returns the new state.
  onRequest: () => Promise<boolean>;
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const flip = () => {
    if (granted) {
      void api.openPrivacySettings(pane);
      return;
    }
    setBusy(true);
    void onRequest()
      .then((ok) => {
        // Already denied once: the prompt will not appear again, so send
        // them where the answer can actually be changed.
        if (!ok) void api.openPrivacySettings(pane);
      })
      .catch(() => void api.openPrivacySettings(pane))
      .finally(() => {
        setBusy(false);
        onChanged();
      });
  };
  return (
    <label className={`switch${busy ? " is-busy" : ""}`} aria-label={label}>
      <input type="checkbox" checked={granted} disabled={busy} onChange={flip} />
      <span className="switch-track" />
    </label>
  );
}

export function RowAction({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button type="button" className="set-row-action" onClick={onClick}>
      {children}
    </button>
  );
}

export function RowButton({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button type="button" className="set-row-button" onClick={onClick}>
      {children}
    </button>
  );
}
