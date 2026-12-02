/// Which computer this is, for the words and keys people see. One codebase
/// builds the Mac and the Windows app, so anything a person reads that
/// differs between them is chosen here, never written twice.
export const isWindows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

/// The wording for this computer: `onOs("this Mac", "this PC")`.
export function onOs<T>(mac: T, windows: T): T {
  return isWindows ? windows : mac;
}

/// The words that come up again and again.
export const OS = {
  /// "Mac" or "PC", as in "on this Mac".
  computer: onOs("Mac", "PC"),
  /// The Ask Jelly key.
  askKey: onOs("⌘⌥", "Ctrl+Alt"),
  /// Where passwords are kept.
  vault: onOs("Keychain", "Windows Credential Manager"),
  /// The system's settings app.
  settings: onOs("System Settings", "Windows Settings"),
  /// Where the small icon lives.
  tray: onOs("menu bar", "system tray"),
  /// The file browser.
  files: onOs("Finder", "File Explorer"),
} as const;
