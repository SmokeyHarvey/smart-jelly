import { createContext, useContext, useEffect, useRef, useState } from "react";
import { APP_NAME, OPEN_BUILD, PRO_ACCOUNT, PRO_LATER } from "../../lib/appName";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type AboutYou, type Redeemed, type InviteError, type MyInvite, type CalendlyStatus, type SupermemoryStatus } from "../../lib/tauri";
import { useFeatures } from "../../lib/features";
import type { ReadingChoice } from "../../types";
import { ReadingChooser, saveReadingChoice } from "../ReadingChooser";
import { track } from "../../lib/analytics";
import { planNow, onPlan, refreshPlan } from "../../lib/plan";
import { PlanStep, hasAWay, OwnKeysStep } from "./PlanStep";
import { ThinksStep } from "./ThinksStep";
import { ImportFlow, type ImportKind } from "../views/SettingsImport";
import type { MicrophoneStatus } from "../../types";
import { AppMark } from "../AppMark";
import { OS, isWindows, onOs } from "../../lib/os";
import { Icon } from "../Icon";
import { AccountSteps } from "../CodingSetup";
import { accountInUse, accountReady, accountStatus, useAiAccounts, useAiThinking } from "../../lib/aiAccounts";
import { CarryOnDialog, CarriedDialog } from "../CarryOn";
import type { CarryOnCheck } from "../../lib/tauri";

// First run (2026-10-11): five screens in one frosted
// card, in its own 820x560 window (`set_onboarding_window`).
//
//   connect      sign in with Google (the invite code follows only while
//                invite-only is on and this account is not in yet)
//   choose       "Connect your AI", with no account: the AI account or
//                key Jelly thinks with. A build that starts with no
//                account opens here, with no sign-in screen before it
//   about        name, what you do, what to help with (required); how to
//                talk and where you heard (optional)
//   apps         what Jelly reads: Read everything, or choose
//   google       Google apps, only while the admin's switch is on
//   permissions  Accessibility, System Audio, Microphone
//   thinks       the relay or your own keys
//   plan         free credits or a plan, after the relay
//   connectapps  Supermemory, Calendly, Apple Notes
//   knowyou      import from another app; Finish ends onboarding and the
//                tour plays
//
// Plans and keys live in Settings; the memory and privacy explainers are
// one line on the screen they explain. Every step reached is a usage
// event; nothing here sends content.

type Step = "connect" | "invite" | "choose" | "about" | "apps" | "google" | "permissions" | "thinks" | "plan" | "connectapps";

const STEPS: Step[] = ["connect", "invite", "choose", "about", "apps", "google", "permissions", "thinks", "plan", "connectapps"];

interface Props {
  /// `carried` is true when the open app's data came over (CarryOn.tsx).
  onComplete: (carried?: boolean) => void;
  /// Walks the real screens without committing anything. Permission
  /// grants and signing in inside a preview ARE real: those are the
  /// reader's own and individually reversible.
  preview?: boolean;
}

const StepCount = createContext(1);
const GoBack = createContext<(() => void) | null>(null);

const OLD_RESUME_KEY = "jelly-onboarding-step";

/// Where a first run got to (`get_onboarding_step`), so quitting mid-way
/// resumes there. Names from the old fourteen-step flow land on the nearest
/// screen that still exists; anything before about goes back to sign-in,
/// which passes itself when the account is still signed in.
function resumeTarget(saved: string): Step {
  const map: Record<string, Step> = {
    welcome: "connect", story: "connect", connect: "connect", invite: "connect", choose: "choose",
    google: "google", about: "about", heard: "about", memory: "about",
    privacy: "apps", apps: "apps", keys: "plan", plans: "plan", ask: "permissions",
    accessibility: "permissions", permissions: "permissions", thinks: "thinks", plan: "plan",
    connectapps: "connectapps", knowyou: "connectapps", ready: "connectapps",
  };
  return map[saved] ?? "connect";
}

export function Onboarding({ onComplete, preview = false }: Props) {
  const [step, setStep] = useState<Step>("connect");
  // Nothing is drawn until the saved step is known, so a resume never
  // flashes sign-in first.
  const [resumed, setResumed] = useState(preview);
  // On the person's own AI (own_ai.rs) there is no account: sign-in, the
  // invite and the plan are not asked, and the first screen is Connect
  // your AI, the one place to pick what thinks.
  const [ownAi, setOwnAi] = useState(false);
  // A build that starts with no account: Connect your AI is its first
  // screen. Nothing is agreed to there: with no account there is no
  // service to agree to.
  const [openBuild, setOpenBuild] = useState(false);
  // Connect your AI is showing its keys screen.
  const [addingKey, setAddingKey] = useState(false);
  // Signed in, "Your own AI" on Pick how Jelly thinks opens Connect your
  // AI in its place (owner, 2026-12-03).
  const [thinksOwn, setThinksOwn] = useState(false);
  useEffect(() => {
    try { localStorage.removeItem(OLD_RESUME_KEY); } catch {}
    const mode = api.accountMode()
      .then((m) => {
        // Signed in, an open build is an account like any other.
        setOpenBuild(m.open_build && m.mode !== "cloud");
        // The same decision as every other screen (own_ai.rs `no_account`).
        return m.no_account;
      })
      .catch(() => false);
    if (preview) {
      void mode.then((own) => { setOwnAi(own); if (own) setStep("choose"); });
      return;
    }
    void Promise.all([api.getOnboardingStep().catch(() => null), mode])
      .then(([saved, own]) => {
        const target = resumeTarget(saved ?? "");
        setOwnAi(own);
        // Turning the mode on may have restarted the app into a new data
        // folder with no step saved: that lands on Connect your AI too.
        const chooses = target === "connect" || target === "invite" || target === "choose" || target === "thinks" || target === "plan";
        setStep(own ? (chooses ? "choose" : target) : target === "choose" ? "connect" : target);
      })
      .catch(() => {})
      .finally(() => setResumed(true));
  }, [preview]);
  const [accessibility, setAccessibility] = useState(false);
  // System Audio Recording only -- the narrow grant meeting notes use
  // (system_audio.rs), never Screen Recording.
  const [systemAudio, setSystemAudio] = useState<"unknown" | "asking" | "granted" | "denied">("unknown");
  const [mic, setMic] = useState<MicrophoneStatus>("unknown");
  const [name, setName] = useState("");
  const [finishing, setFinishing] = useState(false);
  // Launch at login starts on; the morning brief starts off. Meeting
  // notes start off too, a switch in Settings › Features.
  const [prefs, setPrefs] = useState({ login: true, notes: false, brief: false, hour: 8 });
  const [needInvite, setNeedInvite] = useState(false);

  useEffect(() => {
    if (preview) return;
    if (!resumed) return;
    track("onboarding_step", { step });
    void api.setOnboardingStep(step).catch(() => {});
  }, [step, preview, resumed]);

  // Onboarding's own window size on a first run, put back exactly when it
  // ends. The preview draws the same frame as a card inside the window.
  const [framed, setFramed] = useState(preview);
  useEffect(() => {
    if (preview) return;
    let resized = false;
    void api
      .setOnboardingWindow(true)
      .then((r) => {
        resized = r;
        setFramed(!r);
      })
      .catch(() => setFramed(true));
    return () => {
      if (resized) void api.setOnboardingWindow(false).catch(() => {});
    };
  }, [preview]);

  // Live permission status: the reader grants things in System Settings
  // while this screen is open, so poll rather than check once.
  useEffect(() => {
    const refresh = () => {
      void api.checkAccessibility().then(setAccessibility).catch(() => {});
      void api.checkMicrophone().then(setMic).catch(() => {});
    };
    refresh();
    const t = window.setInterval(refresh, 2000);
    return () => window.clearInterval(t);
  }, []);
  useEffect(() => {
    void api.getMeetingAudio().then((m) => { if (m?.system_audio_granted) setSystemAudio("granted"); }).catch(() => {});
  }, []);
  const askSystemAudio = () => {
    if (systemAudio === "denied") {
      void api.openPrivacySettings("audio").catch(() => {});
      return;
    }
    setSystemAudio("asking");
    const started = Date.now();
    const attempt = () => {
      void api.probeSystemAudio()
        .then((ok) => {
          if (ok) setSystemAudio("granted");
          else if (Date.now() - started < 60_000) window.setTimeout(attempt, 3000);
          else setSystemAudio("denied");
        })
        .catch(() => setSystemAudio("denied"));
    };
    attempt();
  };

  useEffect(() => {
    void api.getLaunchAtLogin().then((login) => setPrefs((p) => ({ ...p, login }))).catch(() => {});
    void api
      .getBriefingSchedule()
      .then((b) => setPrefs((p) => ({ ...p, brief: b.enabled, hour: b.hour })))
      .catch(() => {});
  }, []);

  const on = useFeatures();
  // Google apps: only when this build can connect them, they aren't
  // connected already, and the admin's "google_apps" switch is on.
  const [googleOffer, setGoogleOffer] = useState(false);
  useEffect(() => {
    void api.googleStatus().then((g) => setGoogleOffer(g.available && !g.connected)).catch(() => {});
  }, []);
  const googleOn = on("google_apps") && googleOffer;
  // The paid start (2026-11-10): asked while the admin's
  // switch is on and the account has no plan, trial or own keys yet.
  const [ownKeys, setOwnKeys] = useState(false);
  useEffect(() => {
    void api.ownKeysStatus().then((k) => setOwnKeys(!!k.openai)).catch(() => {});
  }, []);
  const [planState, setPlanState] = useState(planNow);
  useEffect(() => onPlan(setPlanState), []);
  const planOn = on("paywall") && !preview && !ownAi && !hasAWay(planState, ownKeys);
  // Connect your apps has a row for Supermemory in every build (it connects
  // straight to the person's own account, owner 2026-12-03), for Apple
  // Notes (Mac, admin's switch) and for Calendly where this build can
  // connect it. With no row it would be an empty screen, so it is left
  // out. Unknown until asked: kept.
  const supermemoryRow = true;
  const notesRow = !isWindows && on("apple_notes");
  const [calendlyRow, setCalendlyRow] = useState<boolean | null>(null);
  useEffect(() => {
    void api.calendlyStatus().then((c) => setCalendlyRow(c.available || c.connected)).catch(() => setCalendlyRow(false));
  }, []);
  const appsOn = supermemoryRow || notesRow || calendlyRow !== false;
  // A preview shows the plan screen too; its button opens Stripe
  // for real, where nothing is charged until the card is confirmed.
  const steps = STEPS.filter((s) => (ownAi ? s !== "connect" && s !== "invite" && s !== "plan" && s !== "thinks" : s !== "choose") && (s !== "invite" || needInvite) && (s !== "google" || googleOn) && (s !== "plan" || planOn || !!preview || step === "plan") && (s !== "connectapps" || appsOn || step === "connectapps"));
  // Only Accessibility is needed to go on; System Audio is optional like
  // the Microphone (meeting notes start
  // off, and macOS before 14.2 cannot grant it). Both on still moves on
  // by itself.
  const granted = accessibility;
  const bothOn = accessibility && systemAudio === "granted";
  const index = steps.indexOf(step);
  const last = index === steps.length - 1;
  // Past the last screen is the end of onboarding.
  const next = () => (last ? finish() : setStep(steps[index + 1]));
  // The plan and own keys go to Connect your apps, or end onboarding when
  // it is left out.
  const toApps = () => (steps.includes("connectapps") ? setStep("connectapps") : finish());
  const prev = index > 0 ? steps[index - 1] : null;
  // From Connect your AI, Back is the first screen again (or the list,
  // from its keys screen). Where it is the first screen, there is none.
  // Going back undoes the no-account choice, so the sign-in works as it
  // always did.
  const back = step === "thinks" && thinksOwn
    ? () => (addingKey ? setAddingKey(false) : setThinksOwn(false))
    : step === "choose"
    ? addingKey
      ? () => setAddingKey(false)
      : openBuild ? null : () => {
        setOwnAi(false);
        setStep("connect");
        if (!preview) void api.leaveOwnAi().then(() => window.dispatchEvent(new Event("session-changed"))).catch(() => {});
      }
    : prev ? () => setStep(prev) : null;
  // Refused Accessibility: a way on, said plainly.
  const [withoutAx, setWithoutAx] = useState(false);

  const grantedOnArrival = useRef(false);
  useEffect(() => {
    if (step === "permissions") grantedOnArrival.current = bothOn;
  }, [step]);
  // Never on the last screen: that would end onboarding by itself.
  useEffect(() => {
    if (step !== "permissions" || !bothOn || grantedOnArrival.current || last) return;
    const t = window.setTimeout(next, 900);
    return () => window.clearTimeout(t);
  }, [step, bothOn]);

  // The open app's data, offered after sign-in (board 343), and what
  // came over, said once onboarding ends.
  const [carryOn, setCarryOn] = useState<CarryOnCheck | null>(null);
  const [carried, setCarried] = useState<{ text: string; pick_ai: boolean } | null>(null);
  // "Pick your AI" from "You're on Smart Jelly" (board 344): Connect your AI,
  // then the app, since everything else is known.
  const [pickThenOpen, setPickThenOpen] = useState(false);
  const toAbout = () => {
    if (preview) {
      setStep("about");
      return;
    }
    void api.carryOnCheck()
      .then((c) => (c.found ? setCarryOn(c) : setStep("about")))
      .catch(() => setStep("about"));
  };

  const finish = () => {
    if (finishing) return;
    if (preview) {
      onComplete();
      return;
    }
    setFinishing(true);
    // With no account Jelly thinks with the person's own AI, not ours.
    const thinksWith = ownAi ? "own_ai" : "cloud";
    track("onboarding_complete", {
      track: thinksWith,
      accessibility,
      system_audio: systemAudio === "granted",
      microphone: mic === "authorized",
      launch_at_login: prefs.login,
      meeting_notes: prefs.notes,
      briefing: prefs.brief,
    });
    void Promise.allSettled([
      api.setIntelligenceTrack(thinksWith),
      accessibility ? api.setObservationState(true) : Promise.resolve(),
      api.setLaunchAtLogin(prefs.login),
      api.setMeetingAudio(prefs.notes),
      api.setBriefingSchedule(prefs.brief, prefs.hour),
    ])
      .then(() => api.setFirstRunComplete())
      .then(() => api.carryOnSummary().catch(() => null))
      .then((s) => (s ? setCarried(s) : onComplete()))
      .catch(() => onComplete());
  };

  if (!resumed) {
    return <div className={`ob-shell is-v2${framed ? " is-framed" : ""}`} aria-busy="true" />;
  }

  return (
    <StepCount.Provider value={steps.length}>
    <GoBack.Provider value={back}>
    <div className={`ob-shell is-v2${preview ? " is-preview" : ""}${framed ? " is-framed" : ""}`} role="dialog" aria-labelledby="ob-title">
      {preview && (
        <div className="ob-preview-bar">
          <span className="ob-preview-tag">Preview</span>
          <span>Nothing is saved. Grants and sign-in still are.</span>
          <button type="button" onClick={() => onComplete()}>Exit preview</button>
        </div>
      )}
      {/* The window has no title bar; this strip is what moves it. */}
      <div className="ob-drag" data-tauri-drag-region />
      <div className="ob-frame">
        <Progress index={index} total={steps.length} back={back} />

        {step === "connect" && (
          <Connect
            onOwnAi={() => {
              setOwnAi(true);
              setAddingKey(false);
              setStep("choose");
            }}
            onDone={() => {
              void api.getUserName().then(setName).catch(() => {});
              // Whether this account needs a code is the proxy's answer.
              void refreshPlan(true).then((p) => {
                const need = !!p?.access?.invite_only && p.access.granted === false;
                setNeedInvite(need);
                if (need) setStep("invite");
                else toAbout();
              });
            }}
          />
        )}

        {step === "choose" && <ConnectAi addingKey={addingKey} onAddingKey={setAddingKey} onDone={pickThenOpen ? () => onComplete(true) : next} />}

        {step === "invite" && (
          <Invite
            index={index}
            onDone={toAbout}
            onSwitchAccount={() => {
              void api.signOut().finally(() => {
                setNeedInvite(false);
                setStep("connect");
              });
            }}
          />
        )}

        {step === "about" && (
          <About
            initialName={name}
            onDone={(about, heard) => {
              if (!preview) {
                void api.saveAboutYou(about).catch(() => {});
                if (about.name.trim()) setName(about.name.trim());
                if (heard) void api.setSignupSource(heard).catch(() => {});
              }
              track("onboarding_about", { answered: true });
              next();
            }}
          />
        )}

        {step === "apps" && <AppsStep onDone={next} preview={preview} />}
        {step === "google" && <GoogleApps preview={!!preview} onDone={next} />}

        {step === "permissions" && (
          <div className="ob-page">
            <h1 id="ob-title" className="ob-title">One permission, two optional</h1>
            <p className="ob-sub">{onOs("macOS", "Windows")} asks for these. Jelly needs Accessibility to read your apps. System Audio and the Microphone are optional.</p>
            <div className="ob-perms">
              <PermissionRow
                icon={<EyeOpenIcon />}
                name="Accessibility"
                why={`Reads text the way a screen reader does. Turned on in ${OS.settings}; this row ticks itself when you come back.`}
                granted={accessibility}
                label="Open Settings"
                onAllow={() => {
                  void api.requestAccessibility().catch(() => {});
                  void api.openPrivacySettings("accessibility").catch(() => {});
                }}
              />
              <PermissionRow
                icon={<SpeakerIcon />}
                name="System Audio"
                optional
                why="So Jelly can take notes in your meetings. Audio only, never your screen."
                granted={systemAudio === "granted"}
                blocked={systemAudio === "denied"}
                waiting={systemAudio === "asking"}
                onAllow={askSystemAudio}
              />
              <PermissionRow
                icon={<MicIcon />}
                name="Microphone"
                optional
                why="To talk to Jelly, and your side of a call."
                granted={mic === "authorized"}
                blocked={mic === "denied" || mic === "restricted"}
                onAllow={() =>
                  void (mic === "denied" || mic === "restricted"
                    ? api.openPrivacySettings("microphone")
                    : api.requestMicrophone()
                  ).catch(() => {})
                }
              />
            </div>
            {!granted && withoutAx && <p className="ob-week-info"><InfoIcon />Jelly can't read your apps until Accessibility is on. Turn it on any time in Settings › Permissions.</p>}
            <p className="ob-facts"><span>Encrypted on this {OS.computer}</span><i>·</i><span>Pause any time from the {OS.tray}</span><i>·</i><span>Never used for training</span></p>
            <div className="ob-foot">
              {!granted && !withoutAx ? <button type="button" className="ob-quiet" onClick={() => setWithoutAx(true)}>Continue without it</button> : <span />}
              <span className="ob-foot-right">
                {!granted && !withoutAx && <span className="ob-waiting"><span className="ob-waiting-dot" />Waiting for Accessibility…</span>}
                <button type="button" className="ob-primary" onClick={next} disabled={!granted && !withoutAx}>Continue</button>
              </span>
            </div>
          </div>
        )}

        {/* Their own AI chosen here needs no plan: straight to the apps. */}
        {step === "thinks" && (thinksOwn ? (
          <ConnectAi
            signedIn
            addingKey={addingKey}
            onAddingKey={setAddingKey}
            onBack={() => { setAddingKey(false); setThinksOwn(false); }}
            onDone={() => {
              setOwnKeys(true);
              toApps();
            }}
          />
        ) : (
          <ThinksStep
            preview={!!preview}
            onOwnAi={() => setThinksOwn(true)}
            onDone={() => {
              // Our servers, even after trying their own AI here.
              if (!preview) void api.useOurServers().then(() => window.dispatchEvent(new Event("session-changed"))).catch(() => {});
              next();
            }}
          />
        ))}

        {step === "plan" && <PlanStep keysAllowed={on("byok")} onboarding onDone={toApps} />}

        {/* Apple Notes is Mac only. The last screen: the app opens after it. */}
        {step === "connectapps" && <ConnectApps notes={notesRow} onDone={finish} />}

      </div>
      {carryOn && <CarryOnDialog check={carryOn} onStartFresh={() => { setCarryOn(null); setStep("about"); }} />}
      {carried !== null && (
        <CarriedDialog
          text={carried.text}
          pickAi={carried.pick_ai}
          onOpen={() => { void api.carryOnSeen().catch(() => {}); onComplete(true); }}
          onPickAi={() => { void api.carryOnSeen().catch(() => {}); setCarried(null); setPickThenOpen(true); setFinishing(false); setStep("choose"); }}
        />
      )}
    </div>
    </GoBack.Provider>
    </StepCount.Provider>
  );
}

/// The five-segment bar at the top of every screen, Back beside it.
function Progress({ index, total, back }: { index: number; total: number; back: (() => void) | null }) {
  return (
    <div className="ob-progress">
      {back ? <button type="button" className="ob-back" onClick={back}>‹ Back</button> : <span />}
      <div className="ob-segs" aria-label={`Step ${index + 1} of ${total}`}>
        {Array.from({ length: total }, (_, i) => <i key={i} className={i <= index ? "is-on" : ""} />)}
      </div>
      <span className="ob-count">{index + 1} of {total}</span>
    </div>
  );
}

/// Sign in: the one hard gate, first.
function Connect({ onDone, onOwnAi }: { onDone: () => void; onOwnAi: () => void }) {
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [existing, setExisting] = useState<string | null>(null);
  useEffect(() => {
    void api.signedInAs().then((email) => setExisting(email ?? null)).catch(() => {});
  }, []);
  const [agreed, setAgreed] = useState(false);
  const start = () => {
    setWaiting(true);
    setError(null);
    void api.signInWithGoogle().then(() => onDone()).catch((e) => setError(String(e))).finally(() => setWaiting(false));
  };
  const another = () => {
    setExisting(null);
    void api.signOut().catch(() => {}).finally(start);
  };
  // No account: the app may restart into that mode's own data folder,
  // and then this never answers.
  const ownAi = () => {
    setWaiting(true);
    setError(null);
    void api.turnOnOwnAi()
      .then(() => {
        window.dispatchEvent(new Event("session-changed"));
        onOwnAi();
      })
      .catch((e) => setError(String(e)))
      .finally(() => setWaiting(false));
  };
  return (
    <div className="ob-page is-centered">
      {/* The logo, still, in the room the swimming one had. */}
      <img className="ob-swim" src="/jelly-icon.png" alt="" width={120} height={120} decoding="async" style={{ margin: 15, cursor: "default" }} />
      <h1 id="ob-title" className="ob-title is-hero">A memory for your work.</h1>
      <p className="ob-sub">{APP_NAME} remembers what you read, write and hear on this {OS.computer}, and hands it back when you need it. It stays here, encrypted.</p>
      {/* Anything that uses Smart Jelly's service waits for agreement to
          the Terms and the Privacy Policy; with no account there is no
          service to agree to. */}
      <label className="ob-agree">
        <input type="checkbox" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} />
        <span>I agree to the <a href="https://smartjelly.ai/terms" target="_blank" rel="noreferrer">Terms</a> and the <a href="https://smartjelly.ai/privacy" target="_blank" rel="noreferrer">Privacy Policy</a>.</span>
      </label>
      {existing ? (
        <div className="ob-existing">
          <span className="ob-existing-who">Signed in as <b className="ob-strong">{existing}</b></span>
          <button type="button" className="ob-primary" onClick={onDone} disabled={!agreed}>Continue as this account</button>
          <button type="button" className="ob-link" onClick={another} disabled={waiting || !agreed}>Use another account</button>
        </div>
      ) : (
        <>
          <button type="button" className="ob-google" onClick={start} disabled={waiting || !agreed}>
          <GoogleG />
          <span>{waiting ? "Waiting for your browser…" : "Continue with Google"}</span>
          </button>
          <button type="button" className="ob-link" onClick={ownAi} disabled={waiting}>Use the AI you already have instead</button>
        </>
      )}
      {error && <p className="ob-error">{error}</p>}
      <p className="ob-legal">Signing in is for Smart Jelly's servers and your plan. Nothing you read or say is stored by us.</p>
      {/* Each account has its own memory on this Mac (2026-11-10). */}
      <p className="ob-note is-tight">A different account signing in here gets its own memory and data; what is on this {OS.computer} stays with the account that made it.</p>
    </div>
  );
}

const STYLES: [string, string][] = [
  ["brief", "Short and direct"],
  ["warm", "Warm and friendly"],
  ["detailed", "Detailed"],
];
/// What Jelly can help with, one per real feature (onboarding.rs turns the
/// keys into words for the profile).
const HELP: [string, string][] = [
  ["people", "Remembering people"],
  ["meetings", "Meetings"],
  ["promises", "Keeping promises"],
  ["recall", "Finding past work"],
  ["replies", "Replying to messages and mail"],
  ["writing", "Writing docs and decks"],
  ["planning", "Planning my day"],
  ["notes", "Taking notes"],
];
const HEARD_SHORT: [string, string][] = [["x", "X"], ["instagram", "Instagram"], ["linkedin", "LinkedIn"], ["youtube", "YouTube"], ["product_hunt", "Product Hunt"], ["reddit", "Reddit"], ["friend", "A friend"], ["search", "Search"], ["newsletter", "Newsletter"], ["other", "Elsewhere"]];

/// Who the reader is (2026-10-11). Only the name is
/// required; what they do and what they want help with can be skipped.
function About({ initialName, onDone }: { initialName: string; onDone: (about: AboutYou, heard: string | null) => void }) {
  const [about, setAbout] = useState<AboutYou>({ name: initialName, work: "", days: "", style: "", help: [], more: "" });
  const [heard, setHeard] = useState<string | null>(null);
  useEffect(() => {
    if (initialName) setAbout((a) => (a.name ? a : { ...a, name: initialName }));
  }, [initialName]);
  const set = (patch: Partial<AboutYou>) => setAbout({ ...about, ...patch });
  const toggleHelp = (k: string) =>
    set({ help: about.help.includes(k) ? about.help.filter((h) => h !== k) : [...about.help, k] });
  const ready = !!about.name.trim();
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Tell Jelly who you are</h1>
      <p className="ob-sub">Jelly uses your answers from the first minute.</p>
      <div className="ob-two">
        <label className="ob-field">
          <span>What should Jelly call you?<em className="ob-required">Required</em></span>
          <input value={about.name} onChange={(e) => set({ name: e.target.value })} placeholder="Your first name" maxLength={40} autoFocus />
        </label>
        <label className="ob-field">
          <span>What do you do?</span>
          <input value={about.work} onChange={(e) => set({ work: e.target.value })} maxLength={160} />
        </label>
      </div>
      <Choice label="What do you want help with most?" hint="Pick any">
        {HELP.map(([k, l]) => (
          <Chip key={k} on={about.help.includes(k)} onClick={() => toggleHelp(k)}>{l}</Chip>
        ))}
      </Choice>
      <div className="ob-inline">
        <span className="ob-inline-label">How should Jelly talk to you?</span>
        {STYLES.map(([k, l]) => (
          <Chip key={k} on={about.style === k} onClick={() => set({ style: about.style === k ? "" : k })}>{l}</Chip>
        ))}
      </div>
      <div className="ob-inline">
        {/* "Optional" beside the question, as "Pick any" sits
            beside its own: after the chips it wrapped to a line alone. */}
        <span className="ob-inline-label">Where did you hear about Jelly?<span className="ob-optional">Optional</span></span>
        {HEARD_SHORT.map(([k, l]) => (
          <Chip key={k} on={heard === k} onClick={() => setHeard(heard === k ? null : k)}>{l}</Chip>
        ))}
      </div>
      <div className="ob-foot">
        <span className="ob-foot-right">
          {!ready && <span className="ob-foot-need">Fill in your name to continue</span>}
          <button type="button" className="ob-primary" disabled={!ready} onClick={() => onDone(about, heard)}>Continue</button>
        </span>
      </div>
    </div>
  );
}

/// What Jelly reads: Read everything, or choose.
function AppsStep({ onDone, preview }: { onDone: () => void; preview: boolean }) {
  const [choice, setChoice] = useState<ReadingChoice | null>(null);
  const [everything, setEverything] = useState(true);
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    void api.readingChoice().then((c) => { setChoice(c); setEverything(c.read_all_apps ?? true); }).catch(() => setChoice({ chosen: false, apps: [], sites: [] }));
  }, []);
  const done = () => {
    if (!choice || preview) {
      onDone();
      return;
    }
    setSaving(true);
    void Promise.allSettled([saveReadingChoice(choice), api.setReadAllApps(everything)]).finally(() => { setSaving(false); onDone(); });
  };
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">What Jelly may read</h1>
      <p className="ob-sub">Text, through {onOs("macOS", "Windows")} Accessibility. No screen recording, no screenshots. Banking, crypto and password apps are never read, whatever you choose.</p>
      <div className="ob-apps">
        {choice ? <ReadingChooser choice={choice} onChange={setChoice} everything={{ on: everything, onChange: setEverything }} /> : <span className="ob-apps-empty">Looking for apps on this {OS.computer}…</span>}
      </div>
      <div className="ob-foot">
        <span className="ob-foot-note">Change any of this any time in Settings › Privacy.</span>
        <button type="button" className="ob-primary" disabled={saving} onClick={done}>Continue</button>
      </div>
    </div>
  );
}

/// Google apps, only while the admin's switch is on.
function GoogleApps({ preview, onDone }: { preview: boolean; onDone: () => void }) {
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = () => {
    if (preview) return onDone();
    setWaiting(true);
    setError(null);
    void api.connectGoogle().then(() => onDone()).catch((e) => setError(String(e))).finally(() => setWaiting(false));
  };
  const APPS: [string, string, "gmail" | "calendar" | "drive" | null][] = [
    ["Gmail", "Your mail, as tasks, people and memory", "gmail"],
    ["Calendar", "Every meeting, however it was booked", "calendar"],
    ["Contacts", "Who people are, and how to reach them", null],
    ["Drive", "What your Docs, Sheets and Slides say", "drive"],
  ];
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Your Google apps, read to this {OS.computer}</h1>
      <p className="ob-sub">One Google screen asks for all of them. Everything is read straight to your {OS.computer}; nothing goes through our servers. Untick any later in Settings › Google apps.</p>
      <div className="ob-gapps">
        {APPS.map(([n, w, mark]) => (
          <div className="ob-gapp" key={n}>
            <span className="ob-gapp-mark">{mark ? <AppMark source={mark} size={26} /> : <ContactsMark />}</span>
            <span className="ob-gapp-text"><b>{n}</b><span>{w}</span></span>
          </div>
        ))}
      </div>
      {error && <p className="ob-error">{error}</p>}
      <div className="ob-foot">
        <span className="ob-foot-note">Disconnect any time in Settings.</span>
        <span className="ob-foot-right">
          <button type="button" className="ob-quiet" onClick={onDone} disabled={waiting}>Not now</button>
          <button type="button" className="ob-google" onClick={start} disabled={waiting}>
            <GoogleG />
            <span>{waiting ? "Waiting for your browser…" : "Connect Google"}</span>
          </button>
        </span>
      </div>
    </div>
  );
}

function Split({
  index, left, actions, panel, wideLeft = false,
}: {
  /// Null draws no dots: the invite page shown on its own, outside onboarding.
  index: number | null;
  left: React.ReactNode;
  actions?: React.ReactNode;
  panel: React.ReactNode;
  wideLeft?: boolean;
}) {
  return (
    <div className={`ob-split${wideLeft ? " is-wide-left" : ""}`}>
      <div className="ob-left">
        <div className="ob-left-body">{left}</div>
        <div className="ob-left-foot">
          {actions && <div className="ob-actions">{actions}</div>}
          {index !== null && <Dots index={index} />}
        </div>
      </div>
      <div className="ob-panel">{panel}</div>
    </div>
  );
}

/// The step dots, with Back beside them on every screen after the first.
function Dots({ index }: { index: number }) {
  const total = useContext(StepCount);
  const back = useContext(GoBack);
  return (
    <div className="ob-dotsrow">
      {back && (
        <button type="button" className="ob-back" onClick={back}>
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6" /></svg>
          Back
        </button>
      )}
      <div className="ob-dots" aria-label={`Step ${index + 1} of ${total}`}>
        {Array.from({ length: total }, (_, i) => <span key={i} className={i === index ? "is-on" : ""} />)}
      </div>
    </div>
  );
}

const ASK_US = `mailto:nishant@smartjelly.ai?subject=${encodeURIComponent("An invite to Smart Jelly")}`;

const shortDate = (iso: string) =>
  new Date(iso).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });

/// The invite code.
///
/// One real input under six drawn boxes: typing, pasting a whole code,
/// backspace and autofill all work the way a text field does, and the
/// boxes only show it. Any case, and anything that is not a letter is
/// dropped, so "abc-def" is ABCDEF.
///
/// Also the whole screen of the app (`InviteGate`) for an account that
/// finished onboarding but is not in -- signed in again with a new Google
/// account, or had its access revoked.
function Invite({
  index, onDone, onSwitchAccount,
}: {
  index: number | null;
  onDone: () => void;
  onSwitchAccount: () => void;
}) {
  const [code, setCode] = useState("");
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<Redeemed | null>(null);
  const [email, setEmail] = useState<string | null>(null);
  const [codes, setCodes] = useState<MyInvite[]>([]);
  const [focused, setFocused] = useState(true);
  // Signed up without a code: the waitlist comes first, and the code
  // boxes only when they say they have one.
  const [haveCode, setHaveCode] = useState(false);
  const [first, setFirst] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const access = planNow()?.access;
  const days = access?.premium_days ?? 7;
  const per = access?.invites_per_member ?? 10;

  useEffect(() => {
    void api.signedInAs().then(setEmail).catch(() => {});
    void api.getUserName().then((n) => setFirst((n ?? "").trim().split(/\s+/)[0] ?? "")).catch(() => {});
  }, []);
  useEffect(() => {
    if (haveCode) input.current?.focus();
  }, [haveCode]);

  // The codes are made just after the answer; ask twice for a few to show.
  useEffect(() => {
    if (!result || result.invites <= 0) return;
    const look = () => void api.myInvites().then((c) => { if (c.length) setCodes(c); }).catch(() => {});
    const a = window.setTimeout(look, 1500);
    const b = window.setTimeout(look, 5000);
    return () => { window.clearTimeout(a); window.clearTimeout(b); };
  }, [result]);

  const submit = () => {
    if (code.length !== 6 || checking) return;
    if (/[ILO]/.test(code)) {
      setError("Codes never use the letters I, L or O. Check the letters and try again.");
      return;
    }
    setChecking(true);
    setError(null);
    void api
      .redeemInvite(code)
      .then((r) => {
        void refreshPlan(true);
        track("invite_redeemed", { premium: !!r.premium });
        if (r.already) onDone();
        else setResult(r);
      })
      .catch((e: InviteError | string) => {
        setError(typeof e === "string" ? e : e.message);
        track("invite_refused", { reason: typeof e === "string" ? "error" : e.code ?? "error" });
      })
      .finally(() => setChecking(false));
  };

  if (result) {
    const p = result.premium;
    return (
      <Split
        index={index}
        left={
          <>
            <img className="ob-mark" src="/jelly-icon.png" alt="" width={48} height={48} decoding="async" />
            <h1 id="ob-title" className="ob-title">You&rsquo;re in</h1>
            <p className="ob-sub">
              {p ? `Welcome to ${APP_NAME}. Your first ${p.days_left === 1 ? "day is" : `${p.days_left} days are`} free, on us.` : `Welcome to ${APP_NAME}.`}
            </p>
          </>
        }
        actions={<button type="button" className="ob-primary is-wide" onClick={onDone}>Continue</button>}
        panel={
          <div className="ob-panel-col">
            {p && (
              <div className="ob-ticket">
                <div className="ob-ticket-row">
                  {/* No old plan names. */}
                  <span className="ob-eyebrow">Free, on us</span>
                </div>
                <div className="ob-ticket-days">{p.days_left} <small>{p.days_left === 1 ? "day" : "days"} left</small></div>
                <div className="ob-ticket-bar"><i style={{ width: "100%" }} /></div>
                <div className="ob-ticket-line">
                  Everything unlocked until {shortDate(p.until)}. Nothing you&rsquo;ve saved changes after that.
                </div>
              </div>
            )}
            {result.invites > 0 && (
              <div className="ob-mailcard">
                <span className="ob-give-icon is-blue" aria-hidden="true"><MailIcon /></span>
                <div>
                  <b>{result.invites} {result.invites === 1 ? "invite" : "invites"} on their way</b>
                  <span>{email ? `To ${email}, from hello@smartjelly.ai` : "By email, from hello@smartjelly.ai"}</span>
                  {codes.length > 0 && (
                    <div className="ob-codes">
                      {codes.slice(0, 3).map((c) => <code key={c.code}>{c.code}</code>)}
                      {codes.length > 3 && <code>+{codes.length - 3}</code>}
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>
        }
      />
    );
  }

  const gives = (
    <div className="ob-panel-col">
      <span className="ob-eyebrow">What your invite gives you</span>
      <div className="ob-gives">
        {days > 0 && (
          <div className="ob-give">
            <span className="ob-give-icon" aria-hidden="true"><GiftIcon /></span>
            <div><b>{days} {days === 1 ? "day" : "days"} free</b><span>Everything unlocked while it lasts. No card.</span></div>
          </div>
        )}
        {per > 0 && (
          <div className="ob-give">
            <span className="ob-give-icon is-blue" aria-hidden="true"><MailIcon /></span>
            <div><b>{per} {per === 1 ? "invite" : "invites"} of your own</b><span>Emailed to you the moment you&rsquo;re in, to share with whoever you like.</span></div>
          </div>
        )}
        <div className="ob-give">
          <span className="ob-give-icon is-lilac" aria-hidden="true"><CheckIcon /></span>
          <div>
            <b>Yours to keep</b>
            <span>
              {days > 0
                ? `After the ${days} ${days === 1 ? "day" : "days"}, nothing you’ve saved goes anywhere.`
                : "Nothing you’ve saved goes anywhere."}
            </span>
          </div>
        </div>
      </div>
    </div>
  );

  // First: you're on the waitlist, we've emailed you, ask us if you want
  // in sooner -- and "Have an invite code?" for those who do.
  if (!haveCode) {
    return (
      <Split
        index={index}
        left={
          <>
            <img className="ob-mark" src="/jelly-icon.png" alt="" width={48} height={48} decoding="async" />
            <span className="ob-tag is-required">Invite only</span>
            <h1 id="ob-title" className="ob-title">You&rsquo;re on the waitlist</h1>
            <p className="ob-sub">
              Thanks for signing up{first ? `, ${first}` : ""}. Smart Jelly is letting people in a few at a time, and
              we&rsquo;ll onboard you soon.
            </p>
            <div className="ob-wait">
              <div className="ob-wait-row">
                <span className="ob-give-icon is-blue" aria-hidden="true"><MailIcon /></span>
                <div>
                  <b>We&rsquo;ve emailed {email ? <span className="ob-strong">{email}</span> : "you"}</b>
                  <span>We&rsquo;ll write again the moment you&rsquo;re in.</span>
                </div>
              </div>
              <div className="ob-wait-row">
                <span className="ob-give-icon" aria-hidden="true"><SparkIcon /></span>
                <div>
                  <b>Want in sooner?</b>
                  <span>
                    Ask us for an invite code.{" "}
                    <button type="button" className="ob-link is-inline" onClick={() => void openUrl(ASK_US).catch(() => {})}>
                      Email us
                    </button>
                  </span>
                </div>
              </div>
            </div>
          </>
        }
        actions={
          <>
            <button type="button" className="ob-primary is-wide" onClick={() => setHaveCode(true)}>Have an invite code?</button>
            <div className="ob-invite-links">
              <span />
              <button type="button" className="ob-link" onClick={onSwitchAccount}>Use another account</button>
            </div>
          </>
        }
        panel={gives}
      />
    );
  }

  const bad = !!error;
  return (
    <Split
      index={index}
      left={
        <>
          <img className="ob-mark" src="/jelly-icon.png" alt="" width={48} height={48} decoding="async" />
          <span className="ob-tag is-required">Invite only</span>
          <h1 id="ob-title" className="ob-title">Enter your invite code</h1>
          <p className="ob-sub">
            Six letters, from whoever invited you.
            {email && <> Signed in as <b className="ob-strong">{email}</b>.</>}
          </p>
          <form className="ob-code" onSubmit={(e) => { e.preventDefault(); submit(); }}>
            <input
              ref={input}
              className="ob-code-input"
              value={code}
              aria-label="Invite code, six letters"
              autoComplete="one-time-code"
              autoCapitalize="characters"
              spellCheck={false}
              maxLength={12}
              onFocus={() => setFocused(true)}
              onBlur={() => setFocused(false)}
              onChange={(e) => {
                setCode(e.target.value.toUpperCase().replace(/[^A-Z]/g, "").slice(0, 6));
                setError(null);
              }}
            />
            {Array.from({ length: 6 }, (_, i) => (
              <span
                key={i}
                aria-hidden="true"
                className={`ob-code-box${bad ? " is-bad" : ""}${focused && !bad && i === Math.min(code.length, 5) ? " is-focus" : ""}`}
              >
                {code[i] ?? (focused && !bad && i === code.length ? <span className="ob-code-caret" /> : "")}
              </span>
            ))}
          </form>
          {error ? (
            <p className="ob-error" role="alert">{error}</p>
          ) : (
            <p className="ob-note is-tight">Any case is fine; press Enter when all six are in.</p>
          )}
        </>
      }
      actions={
        <>
          <button type="button" className="ob-primary is-wide" disabled={code.length !== 6 || checking} onClick={submit}>
            {checking ? "Checking…" : "Enter"}
          </button>
          <div className="ob-invite-links">
            <button type="button" className="ob-link" onClick={() => { setHaveCode(false); setCode(""); setError(null); }}>Back to the waitlist</button>
            <button type="button" className="ob-link" onClick={onSwitchAccount}>Use another account</button>
          </div>
        </>
      }
      panel={gives}
    />
  );
}

/// The invite page as the whole app, for an account that finished
/// onboarding but is not in. Checks back every 20 seconds, so an approval
/// from the admin panel opens the app by itself.
export function InviteGate({ onDone }: { onDone: () => void }) {
  const [redeemed, setRedeemed] = useState(false);
  useEffect(() => {
    const off = onPlan((p) => {
      if (!redeemed && p?.access && (p.access.granted || !p.access.invite_only)) onDone();
    });
    const t = window.setInterval(() => void refreshPlan(true), 20_000);
    return () => { off(); window.clearInterval(t); };
  }, [redeemed, onDone]);
  return (
    <div className="ob-shell is-framed" role="dialog" aria-labelledby="ob-title">
      <div className="ob-drag" data-tauri-drag-region />
      <div className="ob-frame">
        <Invite
          index={null}
          onDone={() => { setRedeemed(true); onDone(); }}
          onSwitchAccount={() => {
            void api.signOut()
              .then(() => api.signInWithGoogle())
              .catch(() => {})
              .finally(() => void refreshPlan(true));
          }}
        />
      </div>
    </div>
  );
}

function Choice({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="ob-choice" role="group" aria-label={label}>
      <div className="ob-choice-label">
        {label}
        {hint && <span>{hint}</span>}
      </div>
      <div className="ob-chips">{children}</div>
    </div>
  );
}

function Chip({ on, onClick, children }: { on: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <button type="button" className={`ob-chip${on ? " is-on" : ""}`} aria-pressed={on} onClick={onClick}>
      {children}
    </button>
  );
}

function PermissionRow({
  icon, name, why, granted, blocked, waiting, onAllow, label, optional, doneLabel, waitingLabel, disabled,
}: {
  icon: React.ReactNode;
  name: string;
  why: string;
  granted: boolean;
  blocked?: boolean;
  /// macOS's prompt is up; the row is waiting for the answer.
  waiting?: boolean;
  onAllow: () => void;
  /// The button's word when it is not "Allow" (Accessibility opens Settings).
  label?: string;
  optional?: boolean;
  /// The word once done when it is not "Allowed" (an app: "Connected").
  doneLabel?: string;
  /// The word while waiting when it is not "Waiting…".
  waitingLabel?: string;
  /// Something else on the screen has to happen first.
  disabled?: boolean;
}) {
  return (
    <div className="ob-perm">
      <div className="ob-perm-icon" aria-hidden="true">{icon}</div>
      <div className="ob-perm-text">
        <div className="ob-perm-name">{name}{optional && <span className="ob-perm-opt">Optional</span>}</div>
        <div className="ob-perm-why">{why}</div>
      </div>
      {granted ? (
        <span className="ob-allowed"><CheckMark />{doneLabel ?? "Allowed"}</span>
      ) : (
        <button type="button" className="ob-allow" onClick={onAllow} disabled={waiting || disabled}>
          {waiting ? waitingLabel ?? "Waiting…" : blocked ? "Open Settings" : label ?? "Allow"}
        </button>
      )}
    </div>
  );
}

/// "Connect your AI", with no account: the AI accounts signed in on this
/// computer (`ai_accounts`) and the person's own key. Jelly installs
/// nothing and signs nobody in: a row that is not ready shows the steps
/// for the person to do.
/// Signed in (`signedIn`), the same rows are the own-AI choice on Pick how
/// Jelly thinks, with Back to it (`onBack`) and the account kept.
export function ConnectAi({ addingKey, onAddingKey, onDone, signedIn = false, onBack }: { addingKey: boolean; onAddingKey: (on: boolean) => void; onDone: () => void; signedIn?: boolean; onBack?: () => void }) {
  const { rows, load, use, checking, said, clearSaid, help, setHelp } = useAiAccounts();
  const thinking = useAiThinking();
  // Which keys are saved; null until known.
  const [keys, setKeys] = useState<{ thinks: boolean; voice: boolean } | null>(null);
  const readKeys = () => void api.ownKeysStatus().then((k) => setKeys({ thinks: !!k.openai, voice: !!(k.voice ?? k.deepgram) })).catch(() => {});
  useEffect(readKeys, []);

  if (addingKey) {
    return (
      <OwnKeysStep
        ownAi={!signedIn}
        onBack={() => onAddingKey(false)}
        onDone={() => {
          onAddingKey(false);
          readKeys();
          use("key");
        }}
      />
    );
  }

  const mark = (src: string) => <img className="ob-brand-mark" src={src} alt="" width={26} height={26} decoding="async" />;
  const keyInUse = thinking?.kind === "key";
  const using = keyInUse || !!rows?.some(accountInUse);
  const busy = checking !== null;
  const steps = rows?.find((r) => r.id === help)?.how ?? null;
  return (
    <div className="ob-page">
      <img className="ob-swim" src="/jelly-icon.png" alt="" width={44} height={44} decoding="async" style={{ cursor: "default" }} />
      <h1 id="ob-title" className="ob-title">Connect your AI</h1>
      <p className="ob-sub">Jelly thinks with the AI you already pay for. Your plan is used as it is, and {signedIn ? "no Smart Jelly credits are spent." : "nothing is paid to Smart Jelly."}</p>
      {/* The rows and an open set of steps can be taller than the window. */}
      <div style={{ flex: 1, minHeight: 0, overflowY: "auto" }}>
        <div className="ob-perms">
          {(rows ?? []).map((a) => {
            const ready = accountReady(a);
            return (
              <PermissionRow
                key={a.id}
                icon={mark(`/brand/agents/${a.id}.png`)}
                name={a.name}
                why={accountStatus(a)}
                granted={accountInUse(a)}
                waiting={checking === a.id}
                waitingLabel="Checking…"
                label={ready ? "Use this" : "Set up"}
                doneLabel="In use"
                disabled={busy}
                onAllow={() => {
                  if (ready) return use(a.id);
                  clearSaid();
                  setHelp(help === a.id ? null : a.id);
                }}
              />
            );
          })}
          {rows && (
            <PermissionRow
              icon={<Icon name="key" size={20} />}
              name="Your own key"
              why={keyInUse ? "In use" : keys?.thinks ? "Ready · Key saved" : "Pay as you go, from an AI developer account"}
              granted={keyInUse}
              waiting={checking === "key"}
              waitingLabel="Checking…"
              label={keys?.thinks ? "Use this" : "Add key"}
              doneLabel="In use"
              disabled={busy}
              onAllow={() => {
                if (keys?.thinks) return use("key");
                clearSaid();
                setHelp(null);
                onAddingKey(true);
              }}
            />
          )}
        </div>
        {said && <p className="ob-error">{said.text}</p>}
        {/* The steps for the person to do, in the info line's place while
            they are open. */}
        {steps ? (
          <AccountSteps how={steps} />
        ) : (
          <p className="ob-week-info"><InfoIcon />{/* Every voice feature needs a voice key, on every computer (owner, 2026-12-12). */}
            {using && keys?.voice === false
            ? signedIn
              ? "Talking to Jelly and meeting notes need a voice key. You can add it later in Settings, and everything else works without it."
              : "Talking to Jelly, Jelly's spoken replies and meeting notes need a voice AI key. You can add it later in Settings, and everything else works without it."
            : signedIn ? "Cloud agents need a Smart Jelly plan."
            // The open build names the app that adds these (owner, 2026-12-13).
            : OPEN_BUILD ? "Smart Jelly, the app from our website, adds your phone away from home, your other devices and cloud agents."
            : `Your phone, your other devices and cloud agents need ${PRO_ACCOUNT}. ${PRO_LATER}`}</p>
        )}
      </div>
      <div className="ob-foot">
        {onBack ? <button type="button" className="ob-quiet" disabled={busy} onClick={onBack}>Back</button> : !using && <button type="button" className="ob-quiet" disabled={busy} onClick={onDone}>Set up later</button>}
        <span className="ob-foot-right">
          <button type="button" className="ob-quiet" disabled={busy} onClick={() => void load(true)}>Check again</button>
          <button type="button" className="ob-primary is-sky" disabled={!using || busy} onClick={onDone}>Continue</button>
        </span>
      </div>
    </div>
  );
}

/// The apps Settings › Apps Jelly reads can
/// connect, each with its Settings blurb and the same connect call. No
/// folders or disk access here: those are asked for when a to-do needs
/// them. Calendly shows only where this build can connect it, Apple Notes
/// only while its admin switch is on, as in Settings.
function ConnectApps({ notes, onDone }: { notes: boolean; onDone: () => void }) {
  const [sm, setSm] = useState<SupermemoryStatus | null>(null);
  const [cal, setCal] = useState<CalendlyStatus | null>(null);
  const [notesAccess, setNotesAccess] = useState<string | null>(null);
  const [busy, setBusy] = useState<"supermemory" | "calendly" | "notes" | null>(null);
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => {
    void api.supermemoryStatus().then(setSm).catch(() => {});
    void api.calendlyStatus().then(setCal).catch(() => {});
    if (notes) void api.checkAppleNotesAccess().then(setNotesAccess).catch(() => {});
  }, [notes]);
  // Real in a preview too, like signing in: the reader's own, and undone
  // in Settings.
  const run = (which: "supermemory" | "calendly" | "notes") => {
    setBusy(which);
    setSaid(null);
    const call =
      which === "supermemory"
        ? api.connectSupermemory().then(() => api.supermemoryStatus().then(setSm))
        : which === "calendly"
          ? api.connectCalendly().then(() => api.calendlyStatus().then(setCal))
          : api.requestAppleNotesAccess().then(setNotesAccess);
    void call.catch((e) => setSaid(String(e))).finally(() => setBusy(null));
  };
  const mark = (src: string) => <img className="ob-brand-mark" src={src} alt="" width={26} height={26} decoding="async" />;
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Connect your apps</h1>
      <p className="ob-sub">Jelly reads them to this {OS.computer}, so it knows more and finishes more. Skip any; they are in Settings › Connected apps.</p>
      <div className="ob-perms">
        <PermissionRow
          icon={mark("/brand/supermemory.png")}
          name="Supermemory"
          why={`Your Supermemory, searched when you ask and read to this ${OS.computer}.`}
          granted={!!sm?.connected}
          waiting={busy === "supermemory"}
          label="Connect"
          doneLabel="Connected"
          onAllow={() => run("supermemory")}
        />
        {(cal?.available || cal?.connected) && (
          <PermissionRow
            icon={mark("/brand/calendly.png")}
            name="Calendly"
            why={`Meetings people book with you, read to this ${OS.computer}.`}
            granted={cal.connected}
            waiting={busy === "calendly"}
            label="Connect"
            doneLabel="Connected"
            onAllow={() => run("calendly")}
          />
        )}
        {notes && (
          <PermissionRow
            icon={mark("/brand/notes.png")}
            name="Apple Notes"
            why="Today, written as a journal entry. Your recent notes are read only when you ask."
            granted={notesAccess === "authorized"}
            waiting={busy === "notes"}
            label="Connect"
            doneLabel="Connected"
            onAllow={() => run("notes")}
          />
        )}
      </div>
      {said && <p className="ob-error">{said}</p>}
      <p className="ob-week-info"><InfoIcon />Folders, disk access and the rest are asked for only when a to-do needs them.</p>
      <div className="ob-foot">
        <button type="button" className="ob-quiet" onClick={onDone}>Skip for now</button>
        <span className="ob-foot-right">
          <button type="button" className="ob-primary is-sky" onClick={onDone}>Continue</button>
        </span>
      </div>
    </div>
  );
}

/// Where "Import from" reads, in order.
/// Each opens Settings' own import: the prompt and paste for an AI app,
/// the file for a meeting notes export, a dictation history or another
/// agent's memory, and a file or pasted text for anything else.
const SOURCES: { key: string; name: string; logo: string | null; kind: ImportKind; how?: string }[] = [
  { key: "chatgpt", name: "ChatGPT", logo: "/brand/chatgpt.png", kind: "ai" },
  { key: "claude", name: "Claude", logo: "/brand/claude.png", kind: "ai" },
  { key: "codex", name: "Codex", logo: null, kind: "ai" },
  { key: "meetings_csv", name: "Granola", logo: "/brand/granola.png", kind: "meetings_csv" },
  { key: "agent_memory", name: "Another agent's memory", logo: null, kind: "agent_memory" },
  { key: "dictation_zip", name: "Wispr Flow", logo: "/brand/wispr.png", kind: "dictation_zip" },
  { key: "other", name: "Another AI app or a file", logo: null, kind: "file" },
];

/// "Help Jelly know you" once the onboarding call is over, or straight after
/// onboarding when the call was skipped; shown once (App.tsx).
export function KnowYouAfterCall({ onDone }: { onDone: () => void }) {
  return (
    <div className="ob-shell is-v2" role="dialog" aria-labelledby="ob-title">
      <div className="ob-drag" data-tauri-drag-region />
      <div className="ob-frame">
        <KnowYou preview={false} finishing={false} onDone={onDone} />
      </div>
    </div>
  );
}

/// Optional, after the onboarding call.
function KnowYou({ preview, finishing, onDone }: { preview: boolean; finishing: boolean; onDone: () => void }) {
  const [pick, setPick] = useState(SOURCES[0]);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => { if (!box.current?.contains(e.target as Node)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    window.addEventListener("mousedown", away);
    window.addEventListener("keydown", key);
    return () => { window.removeEventListener("mousedown", away); window.removeEventListener("keydown", key); };
  }, [open]);
  const logo = (s: (typeof SOURCES)[number]) => (s.logo ? <img src={s.logo} alt="" width={20} height={20} decoding="async" /> : <i />);
  const other = pick.key === "other";
  return (
    <div className="ob-page">
      <h1 id="ob-title" className="ob-title">Help Jelly know you</h1>
      <p className="ob-sub">Optional. Bring what another app already knows about you. You can do this later in Settings › Import memory.</p>
      <div className="ob-know">
        <div className="ob-know-pick" ref={box}>
          <span className="ob-know-label" id="ob-know-label">Import from</span>
          <button type="button" className="ob-know-select" aria-haspopup="listbox" aria-expanded={open} aria-labelledby="ob-know-label" disabled={busy} onClick={() => setOpen((v) => !v)}>
            {logo(pick)}<span>{pick.name}</span>
            <svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6" /></svg>
          </button>
          {open && (
            <div className="ob-know-list" role="listbox" aria-labelledby="ob-know-label">
              {SOURCES.map((s) => (
                <button
                  key={s.key}
                  type="button"
                  role="option"
                  aria-selected={s.key === pick.key}
                  className={`ob-know-opt${s.key === pick.key ? " is-on" : ""}${s.key === "other" ? " is-last" : ""}`}
                  onClick={() => { setPick(s); setOpen(false); }}
                >
                  {logo(s)}<span>{s.name}</span>
                </button>
              ))}
            </div>
          )}
        </div>
        <div className="ob-know-flow">
          <h3>{other ? "From another AI app or a file" : `From ${pick.name}`}</h3>
          {preview ? (
            <p className="im-text">Nothing is imported in a preview.</p>
          ) : (
            <ImportFlow key={pick.key} kind={pick.kind} app={other ? undefined : pick.name} how={pick.how} onBusy={setBusy} />
          )}
        </div>
      </div>
      <div className="ob-foot">
        <button type="button" className="ob-quiet" disabled={busy || finishing} onClick={onDone}>Skip, I'll do it later</button>
        <span className="ob-foot-right">
          <button type="button" className="ob-primary is-sky" disabled={busy || finishing} onClick={onDone}>{finishing ? "Opening…" : "Finish"}</button>
        </span>
      </div>
    </div>
  );
}

export function InfoIcon() {
  return <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9" /><path d="M12 11v5M12 7.5v.01" /></svg>;
}

function CheckMark() {
  return <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5" /></svg>;
}

/// Right after sign-in: one Google consent for Gmail,
/// Calendar, Contacts and Drive, read straight from Google onto
/// this Mac (`google_auth.rs`). So Smart Jelly knows the meetings, mail and
/// documents it never sees on screen -- a meeting booked on Calendly and
/// mentioned only in a LinkedIn message is the one that started this.
function GoogleG() {
  return (
    <svg width="20" height="20" viewBox="0 0 48 48" aria-hidden="true">
      <path fill="#EA4335" d="M24 9.5c3.54 0 6.71 1.22 9.21 3.6l6.85-6.85C35.9 2.38 30.47 0 24 0 14.62 0 6.51 5.38 2.56 13.22l7.98 6.19C12.43 13.72 17.74 9.5 24 9.5z" />
      <path fill="#4285F4" d="M46.98 24.55c0-1.57-.15-3.09-.38-4.55H24v9.02h12.94c-.58 2.96-2.26 5.48-4.78 7.18l7.73 6c4.51-4.18 7.09-10.36 7.09-17.65z" />
      <path fill="#FBBC05" d="M10.53 28.59c-.48-1.45-.76-2.99-.76-4.59s.27-3.14.76-4.59l-7.98-6.19C.92 16.46 0 20.12 0 24c0 3.88.92 7.54 2.56 10.78l7.97-6.19z" />
      <path fill="#34A853" d="M24 48c6.48 0 11.93-2.13 15.89-5.81l-7.73-6c-2.15 1.45-4.92 2.3-8.16 2.3-6.26 0-11.57-4.22-13.47-9.91l-7.98 6.19C6.51 42.62 14.62 48 24 48z" />
    </svg>
  );
}

const stroke = { fill: "none", stroke: "currentColor", strokeWidth: 1.9, strokeLinecap: "round" as const, strokeLinejoin: "round" as const };

/// Google Contacts' blue person, drawn here: AppMark has no mark for it.
function ContactsMark() {
  return <svg width="26" height="26" viewBox="0 0 24 24" aria-hidden="true"><rect x="2" y="2" width="20" height="20" rx="5" fill="#1a73e8" /><circle cx="12" cy="9.5" r="3.2" fill="#fff" /><path d="M6 18c.6-3 3-4.5 6-4.5s5.4 1.5 6 4.5z" fill="#fff" /></svg>;
}
function EyeOpenIcon() {
  return <svg width="21" height="21" viewBox="0 0 24 24" {...stroke}><path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12z" /><circle cx="12" cy="12" r="3" /></svg>;
}
function MicIcon() {
  return <svg width="21" height="21" viewBox="0 0 24 24" {...stroke}><rect x="9" y="3" width="6" height="11" rx="3" /><path d="M5.5 11a6.5 6.5 0 0 0 13 0M12 17.5V21M9 21h6" /></svg>;
}
function SparkIcon() {
  return <svg width="16" height="16" viewBox="0 0 24 24" {...stroke} strokeWidth={2}><path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z" /><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8z" /></svg>;
}
function CheckIcon() {
  return <svg width="16" height="16" viewBox="0 0 24 24" {...stroke} strokeWidth={2}><circle cx="12" cy="12" r="8.5" /><path d="M8.5 12.5l2.3 2.3 4.7-5" /></svg>;
}
function GiftIcon() {
  return <svg width="16" height="16" viewBox="0 0 24 24" {...stroke} strokeWidth={2} className="ob-gift-icon"><rect x="3" y="8" width="18" height="13" rx="2" /><path d="M12 8v13M3 12h18M12 8S10.5 3 7.5 4.5 9 8 12 8zM12 8s1.5-5 4.5-3.5S15 8 12 8z" /></svg>;
}
function MailIcon() {
  return <svg width="16" height="16" viewBox="0 0 24 24" {...stroke} strokeWidth={2}><rect x="3" y="5" width="18" height="14" rx="2" /><path d="m3 7 9 6 9-6" /></svg>;
}
function SpeakerIcon() {
  return <svg width="16" height="16" viewBox="0 0 24 24" {...stroke} strokeWidth={2}><path d="M11 5 6 9H3v6h3l5 4V5z" /><path d="M15.5 8.5a5 5 0 0 1 0 7M18.5 5.5a9 9 0 0 1 0 13" /></svg>;
}

