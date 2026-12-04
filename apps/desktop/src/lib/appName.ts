/**
 * The app's own name, where it names itself. The hosted app is "Smart
 * Jelly" and the open build "Open Smart Jelly"; inside, both say "Smart
 * Jelly", and the open build says "Open Smart Jelly" only where it sets
 * itself apart from the hosted app.
 *
 * Fixed when the app is built, like the engine's own `JELLY_ENV`, so no
 * screen shows the wrong name while it asks. Any build other than
 * production and staging is an open one (own_ai.rs `open_flavour`).
 */
declare const __JELLY_ENV__: string | undefined;

const env = typeof __JELLY_ENV__ === "string" ? __JELLY_ENV__ : "";

export const OPEN_BUILD = env !== "" && env !== "production" && env !== "staging";

export const APP_NAME = "Smart Jelly";

/** What only the hosted service adds needs an account in either build. */
export const PRO_ACCOUNT = "a Smart Jelly account";

/** The line after it. */
export const PRO_LATER = OPEN_BUILD ? "You can switch to Smart Jelly any time." : "You can add one in Settings.";
