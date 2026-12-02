//! What Smart Jelly reads (2026-10-06): only the apps and websites the
//! reader chose. Nothing else is read at all.
//!
//! Before this, reading was opt-out: every app except the ones switched
//! off. Now, once the reader has made the choice (onboarding for a new
//! install, a one-time screen for everyone already using the app), an app
//! is read only if it is on their list, and a browser page only if its
//! site is. A browser page is checked by its address alone -- the page's
//! web area is found and its URL attribute read, never its text -- so a
//! page that is not on the list is skipped before a word of it is read.
//!
//! Until the choice is made, the old rules stand, so nothing changes under
//! anyone before they have seen the screen. The never-read rules (banking,
//! crypto, password managers, key pages; `guard.rs`) apply on top of the
//! list, whatever is on it.

use crate::storage::Storage;

const OPT_IN: &str = "reading_opt_in";
const APPS: &str = "read_apps";
const SITES: &str = "read_sites";
/// Websites the reader switched off: never read, even with new websites on.
const OFF_SITES: &str = "off_sites";
/// Whether a website not on the list (and not switched off) is read
/// (on by default for new browser tabs).
const READ_NEW_SITES: &str = "read_new_sites";

pub fn read_new_sites(storage: &Storage) -> bool {
    storage.get_bool_setting(READ_NEW_SITES, true)
}

pub fn set_read_new_sites(storage: &Storage, on: bool) {
    storage.set_bool_setting(READ_NEW_SITES, on);
}

pub fn off_sites(storage: &Storage) -> Vec<String> {
    list(storage, OFF_SITES)
}

/// The websites the reader just switched off (offered, and not on the new
/// list) join the off list; anything now on the list leaves it.
pub fn mark_off(storage: &Storage, offered: &[String], now_on: &[String]) {
    let mut off: Vec<String> = off_sites(storage).into_iter().filter(|o| !site_allowed(o, now_on)).collect();
    for host in offered.iter().map(|h| host_of(h)).filter(|h| !h.is_empty()) {
        if !site_allowed(&host, now_on) && !off.iter().any(|o| o == &host) {
            off.push(host);
        }
    }
    storage.set_string_setting(OFF_SITES, &serde_json::to_string(&off).unwrap_or_else(|_| "[]".into()));
}

/// The websites offered ticked, by host: mail, chat, calendar, LinkedIn,
/// X, and the meeting sites.
pub const DEFAULT_SITES: &[(&str, &str)] = &[
    ("mail.google.com", "Gmail"),
    ("calendar.google.com", "Google Calendar"),
    ("web.whatsapp.com", "WhatsApp Web"),
    ("app.slack.com", "Slack"),
    ("linkedin.com", "LinkedIn"),
    ("x.com", "X"),
    ("meet.google.com", "Google Meet"),
    ("zoom.us", "Zoom"),
    ("teams.microsoft.com", "Microsoft Teams"),
    ("teams.live.com", "Microsoft Teams"),
];

/// Websites that are conversations: read like any other site, and, when
/// read, also where commitments are looked for (one list, 2026-10-12).
pub const CONVERSATION_HOSTS: &[&str] = &[
    "mail.google.com", "web.whatsapp.com", "app.slack.com", "slack.com", "outlook.live.com", "outlook.office.com",
    "outlook.office365.com", "teams.microsoft.com", "teams.live.com", "discord.com", "messenger.com",
    "web.telegram.org", "linkedin.com", "chat.google.com",
];

pub fn conversation_host(host: &str) -> bool {
    let hosts: Vec<String> = CONVERSATION_HOSTS.iter().map(|s| s.to_string()).collect();
    site_allowed(host, &hosts)
}

/// Processes macOS runs that are not apps a person uses: never offered on
/// the "what Smart Jelly reads" list, and never read even if a saved list
/// has them (the first pre-ticked lists did: loginwindow,
/// UserNotificationCenter, 2026-10-06).
pub const SYSTEM_PROCESSES: &[&str] = &[
    "loginwindow", "UserNotificationCenter", "NotificationCenter", "Dock", "SystemUIServer", "ControlCenter",
    "Control Center", "Spotlight", "SecurityAgent", "coreautha", "CoreServicesUIAgent", "universalAccessAuthWarn",
    "System Settings", "System Preferences", "Finder", "WindowServer", "ScreenSaverEngine", "AirPlayUIAgent",
    "Siri", "talagent", "TextInputMenuAgent", "Wallpaper",
];

pub fn is_system_process(app_name: &str) -> bool {
    SYSTEM_PROCESSES.iter().any(|n| n.eq_ignore_ascii_case(app_name.trim()))
}

/// "Read now" from the notch: one app or website,
/// read while it stays in front even though it is not on the list. By its
/// key (an app's name, or a site's host); forgotten the moment something
/// else is in front, so it never quietly becomes "always".
static READ_FOR_NOW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn read_for_now(key: &str) {
    *READ_FOR_NOW.lock().unwrap() = Some(key.to_lowercase());
}

/// Whether `key` (what is in front now) is being read for now. Anything
/// else in front ends it.
pub fn reading_for_now(key: &str) -> bool {
    let mut cell = READ_FOR_NOW.lock().unwrap();
    match cell.as_deref() {
        Some(k) if k == key.to_lowercase() => true,
        Some(_) => {
            *cell = None;
            false
        }
        None => false,
    }
}

/// May the notch offer to read this, now or always? Never for anything on
/// the never-read lists, a system process, Smart Jelly itself, or a page
/// whose address isn't known.
pub fn may_offer(app_name: &str, site: Option<&str>) -> bool {
    if crate::capture::is_smart_jelly(app_name) || is_system_process(app_name) {
        return false;
    }
    match site {
        Some(host) => !host.is_empty() && crate::guard::never_read_url(host).is_none(),
        None => !Storage::is_browser_app(app_name) && !crate::guard::never_read_app(app_name),
    }
}

/// "Always read" from the notch: adds one app or site to the reader's list
/// (and takes an app off the old switched-off list, which still applies).
pub fn always_read(storage: &Storage, app_name: Option<&str>, site: Option<&str>) {
    if let Some(app) = app_name {
        let excluded: Vec<String> = storage.excluded_apps().into_iter().filter(|a| !a.eq_ignore_ascii_case(app)).collect();
        storage.set_excluded_apps(&excluded);
    }
    if chosen(storage) {
        let mut apps = apps(storage);
        let mut sites = sites(storage);
        if let Some(app) = app_name {
            apps.push(app.to_string());
        }
        if let Some(host) = site {
            sites.push(host.to_string());
        }
        choose(storage, &apps, &sites);
    }
}

/// Has the reader chosen what Jelly reads? Until then, the old rules.
/// "Read everything" is a choice too.
pub fn chosen(storage: &Storage) -> bool {
    storage.get_bool_setting(OPT_IN, false) || read_all_apps(storage)
}

/// "Read everything I use" (onboarding, 2026-10-11): every app is
/// read, not only the ones on the list. The never-read lists, a system
/// process and the reader's own exclusions still win. Off by default.
const READ_ALL_APPS: &str = "read_all_apps";
pub fn read_all_apps(storage: &Storage) -> bool {
    storage.get_bool_setting(READ_ALL_APPS, false)
}
pub fn set_read_all_apps(storage: &Storage, on: bool) {
    storage.set_bool_setting(READ_ALL_APPS, on);
}

fn list(storage: &Storage, key: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(&storage.get_string_setting(key, "[]")).unwrap_or_default()
}

pub fn apps(storage: &Storage) -> Vec<String> {
    list(storage, APPS)
}

pub fn sites(storage: &Storage) -> Vec<String> {
    list(storage, SITES)
}

/// Saves the reader's choice and switches reading to it.
pub fn choose(storage: &Storage, apps: &[String], sites: &[String]) {
    let clean = |v: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for x in v.iter().map(|x| x.trim()).filter(|x| !x.is_empty()) {
            if !out.iter().any(|o| o.eq_ignore_ascii_case(x)) {
                out.push(x.to_string());
            }
        }
        out
    };
    let sites: Vec<String> = clean(sites).into_iter().map(|s| host_of(&s)).filter(|s| !s.is_empty()).collect();
    storage.set_string_setting(APPS, &serde_json::to_string(&clean(apps)).unwrap_or_else(|_| "[]".into()));
    storage.set_string_setting(SITES, &serde_json::to_string(&sites).unwrap_or_else(|_| "[]".into()));
    // A site on the list is never also switched off.
    let off: Vec<String> = off_sites(storage).into_iter().filter(|o| !site_allowed(o, &sites)).collect();
    storage.set_string_setting(OFF_SITES, &serde_json::to_string(&off).unwrap_or_else(|_| "[]".into()));
    storage.set_bool_setting(OPT_IN, true);
}

/// "https://Mail.Google.com/mail/u/0" or "mail.google.com" -> "mail.google.com".
pub fn host_of(url_or_host: &str) -> String {
    let s = url_or_host.trim();
    let s = s.split("://").nth(1).unwrap_or(s);
    s.split(['/', '?', '#', ':']).next().unwrap_or("").trim_start_matches("www.").to_lowercase()
}

/// Is this host one of the chosen sites (or a part of one: app.zoom.us
/// is zoom.us)?
pub fn site_allowed(host: &str, sites: &[String]) -> bool {
    let host = host_of(host);
    !host.is_empty()
        && sites.iter().any(|s| {
            let s = host_of(s);
            !s.is_empty() && (host == s || host.ends_with(&format!(".{s}")))
        })
}

/// May Jelly read this app (and, for a browser, this page)? `page_url` is
/// only consulted for a browser; with no address, a browser page is not
/// read. A page is read when its site is on the list, or -- with new
/// websites on, the default since 2026-10-10 -- when the reader hasn't
/// switched its site off. Never a never-read site. Only meaningful once
/// `chosen`.
pub fn may_read(storage: &Storage, app_name: &str, page_url: Option<&str>) -> bool {
    if Storage::is_browser_app(app_name) {
        return page_url.is_some_and(|u| {
            crate::guard::never_read_url(u).is_none()
                && (site_allowed(u, &sites(storage)) || (read_new_sites(storage) && !site_allowed(u, &off_sites(storage))))
        });
    }
    !is_system_process(app_name)
        && !crate::guard::never_read_app(app_name)
        && (read_all_apps(storage) || apps(storage).iter().any(|a| a.eq_ignore_ascii_case(app_name)))
}

/// The website a chat app also lives at, for a banner relayed through a
/// browser (WhatsApp Web in Chrome posts as Chrome).
fn web_home(app_name: &str) -> Option<&'static str> {
    match app_name.to_lowercase().as_str() {
        "whatsapp" => Some("web.whatsapp.com"),
        "slack" => Some("app.slack.com"),
        "gmail" | "mail" => Some("mail.google.com"),
        "microsoft teams" | "teams" => Some("teams.microsoft.com"),
        "discord" => Some("discord.com"),
        "telegram" => Some("web.telegram.org"),
        "messenger" => Some("messenger.com"),
        "x" => Some("x.com"),
        "linkedin" => Some("linkedin.com"),
        _ => None,
    }
}

/// A notification banner from a chat app: read only if that app, or the
/// website it lives at, is on the reader's list.
pub fn may_read_banner(storage: &Storage, app_name: &str) -> bool {
    read_all_apps(storage)
        || apps(storage).iter().any(|a| a.eq_ignore_ascii_case(app_name))
        || web_home(app_name).is_some_and(|h| site_allowed(h, &sites(storage)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_everything_reads_an_unlisted_app_but_never_a_password_manager() {
        let st = Storage::in_memory_for_tests();
        choose(&st, &["Slack".into()], &[]);
        assert!(!may_read(&st, "Notion", None));
        set_read_all_apps(&st, true);
        assert!(chosen(&st));
        assert!(may_read(&st, "Notion", None));
        assert!(may_read(&st, "Slack", None));
        assert!(!may_read(&st, "1Password", None));
        set_read_all_apps(&st, false);
        assert!(!may_read(&st, "Notion", None));
    }

    #[test]
    fn new_websites_are_read_unless_switched_off_and_never_a_bank() {
        let st = Storage::in_memory_for_tests();
        choose(&st, &[], &["mail.google.com".to_string()]);
        // A site never chosen: read, since new websites are on by default.
        assert!(may_read(&st, "Google Chrome", Some("https://thenucleusnetwork.com/")));
        // Switched off in Settings: not read.
        mark_off(&st, &["thenucleusnetwork.com".to_string(), "mail.google.com".to_string()], &["mail.google.com".to_string()]);
        assert!(!may_read(&st, "Google Chrome", Some("https://thenucleusnetwork.com/")));
        assert!(may_read(&st, "Google Chrome", Some("https://mail.google.com/mail/u/0")));
        // Added back ("Always read"): read again, and off the off list.
        choose(&st, &[], &["mail.google.com".to_string(), "thenucleusnetwork.com".to_string()]);
        assert!(may_read(&st, "Google Chrome", Some("https://thenucleusnetwork.com/")));
        assert!(off_sites(&st).is_empty());
        // New websites off: only the list.
        set_read_new_sites(&st, false);
        assert!(!may_read(&st, "Google Chrome", Some("https://example.org/")));
        set_read_new_sites(&st, true);
        // A bank never, and a page without an address never.
        assert!(!may_read(&st, "Google Chrome", Some("https://www.chase.com/")));
        assert!(!may_read(&st, "Google Chrome", None));
    }

    #[test]
    fn read_for_now_lasts_while_it_stays_in_front() {
        read_for_now("Notes");
        assert!(reading_for_now("notes"));
        assert!(reading_for_now("Notes"));
        // Something else in front ends it for good.
        assert!(!reading_for_now("Slack"));
        assert!(!reading_for_now("Notes"));
    }

    #[test]
    fn never_offers_to_read_what_must_never_be_read() {
        assert!(may_offer("Notes", None));
        assert!(may_offer("Google Chrome", Some("notion.so")));
        assert!(!may_offer("Google Chrome", None));
        assert!(!may_offer("Google Chrome", Some("")));
        assert!(!may_offer("1Password", None));
        assert!(!may_offer("Exodus Wallet", None));
        assert!(!may_offer("Google Chrome", Some("onlinebanking.chase.com")));
        assert!(!may_offer("Google Chrome", Some("coinbase.com")));
        assert!(!may_offer("loginwindow", None));
        assert!(!may_offer("Smart Jelly", None));
    }

    use super::*;

    #[test]
    fn only_chosen_apps_and_sites_are_read() {
        let storage = Storage::in_memory_for_tests();
        assert!(!chosen(&storage), "nothing changes before the choice");
        choose(
            &storage,
            &["WhatsApp".into(), "Slack".into(), " slack ".into()],
            &["https://mail.google.com/mail/u/0".into(), "zoom.us".into(), "www.linkedin.com".into()],
        );
        assert!(chosen(&storage));
        assert_eq!(apps(&storage), vec!["WhatsApp".to_string(), "Slack".to_string()]);
        assert!(may_read(&storage, "whatsapp", None));
        assert!(!may_read(&storage, "Notes", None), "an app not chosen is not read");
        choose(&storage, &["loginwindow".into(), "WhatsApp".into()], &[]);
        assert!(!may_read(&storage, "loginwindow", None), "a system process is never read, even if saved");
        choose(&storage, &["WhatsApp".into(), "Slack".into()], &["https://mail.google.com/mail/u/0".into(), "zoom.us".into(), "www.linkedin.com".into()]);
        assert!(may_read(&storage, "Google Chrome", Some("https://mail.google.com/mail/u/0/#inbox")));
        assert!(may_read(&storage, "Arc", Some("https://us02web.zoom.us/j/123")), "a part of a chosen site");
        assert!(may_read(&storage, "Safari", Some("https://www.linkedin.com/feed")));
        // With new websites off, a site not chosen is not read; on (the
        // default since 2026-10-10), it is -- see the test below.
        set_read_new_sites(&storage, false);
        assert!(!may_read(&storage, "Google Chrome", Some("https://www.amazon.in/cart")), "a site not chosen is not read");
        set_read_new_sites(&storage, true);
        assert!(may_read(&storage, "Google Chrome", Some("https://www.amazon.in/cart")), "new websites are read by default");
        assert!(!may_read(&storage, "Google Chrome", None), "a page with no address is not read");
        assert!(!site_allowed("evilmail.google.com.attacker.io", &sites(&storage)));
        assert!(!site_allowed("notzoom.us", &sites(&storage)));
        // Banners: the app on the list, or its website.
        assert!(may_read_banner(&storage, "WhatsApp"));
        assert!(may_read_banner(&storage, "Gmail"), "Gmail's site is on the list");
        assert!(!may_read_banner(&storage, "Telegram"), "neither the app nor its site is");
    }
}
