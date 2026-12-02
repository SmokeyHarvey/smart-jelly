/**
 * The app's own name, where it names itself: the hosted app is "Smart
 * Jelly Pro" and the open build "Smart Jelly" (owner, 2026-12-02). The
 * company, its servers and its logo stay "Smart Jelly".
 *
 * Fixed when the app is built, like the engine's own `JELLY_ENV`, so no
 * screen shows the wrong name while it asks. Any build other than
 * production and staging is an open one (own_ai.rs `open_flavour`).
 */
declare const __JELLY_ENV__: string | undefined;

const env = typeof __JELLY_ENV__ === "string" ? __JELLY_ENV__ : "";

export const OPEN_BUILD = env !== "" && env !== "production" && env !== "staging";

export const APP_NAME = OPEN_BUILD ? "Smart Jelly" : "Smart Jelly Pro";

/** What only the hosted service adds, said for this build: the open build
 * points to Smart Jelly Pro, the hosted app to its own account. */
export const PRO_ACCOUNT = OPEN_BUILD ? "Smart Jelly Pro" : "a Smart Jelly Pro account";

/** The line after it. */
export const PRO_LATER = OPEN_BUILD ? "You can switch any time." : "You can add one in Settings.";
