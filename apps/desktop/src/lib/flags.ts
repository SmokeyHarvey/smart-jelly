// Feature flags, compiled defaults. The consumer plan (§8) wants flags that
// fail safe offline: the app ships with these values baked in, and a remote
// override (PostHog, later) can only turn things on that the build already
// knows how to do. Until that exists, this file is the truth.
export const FLAGS = {
  // `hostedKey` was removed on 2026-09-21 along with bring-your-own-key.
  // Calls go through our proxy, the reader signs in, and there is no
  // second path to branch to -- a flag nothing reads is a claim that
  // something is optional when it is not.
  /// Track B -- the on-device model and personal adapter (plan §1, §4.5).
  /// Until true, onboarding shows it as "coming soon" and never downloads.
  localIntelligence: false,
} as const;
