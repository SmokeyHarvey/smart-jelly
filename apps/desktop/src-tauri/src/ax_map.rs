//! How a Windows UI Automation element is described in the words the
//! capture walk already understands (the macOS accessibility roles), so
//! the walk, the chat grammars and everything after them stay one code
//! path on both systems. Pure: no system calls, tested on any machine.

/// What one element says about itself, read once from the cache.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Props {
    /// `UIA_*ControlTypeId` (50000..).
    pub control_type: i32,
    pub name: String,
    /// The Value pattern's value: a field's text, a link's or a page's address.
    pub value: String,
    pub class_name: String,
    pub aria_role: String,
    /// "Chrome", "Gecko", "Win32", "XAML", ...
    pub framework: String,
    /// `UIA_*LandmarkTypeId` (80000..), 0 when none.
    pub landmark: i32,
    pub is_password: bool,
    pub has_text_pattern: bool,
    pub width: f64,
    pub height: f64,
}

#[cfg(test)]
pub const CT_BUTTON: i32 = 50000;
pub const CT_EDIT: i32 = 50004;
#[cfg(test)]
pub const CT_HYPERLINK: i32 = 50005;
#[cfg(test)]
pub const CT_IMAGE: i32 = 50006;
#[cfg(test)]
pub const CT_TEXT: i32 = 50020;
#[cfg(test)]
pub const CT_GROUP: i32 = 50026;
pub const CT_DOCUMENT: i32 = 50030;
#[cfg(test)]
pub const CT_WINDOW: i32 = 50032;
#[cfg(test)]
pub const CT_PANE: i32 = 50033;

/// Content drawn by a web engine: a browser page, an Electron or WebView2 app.
pub fn is_web(p: &Props) -> bool {
    matches!(p.framework.as_str(), "Chrome" | "Gecko" | "Edge" | "InternetExplorer" | "WebView2")
}

/// The macOS role for an element. A page's own ARIA role wins over the
/// control type: a web heading is a Text control and a web row is a
/// DataItem, and the walk's rules are written for what the page means.
pub fn role(p: &Props) -> &'static str {
    let aria = p.aria_role.split_whitespace().next().unwrap_or("");
    let from_aria = match aria.to_ascii_lowercase().as_str() {
        "heading" => "AXHeading",
        "link" => "AXLink",
        "button" => "AXButton",
        "img" | "image" => "AXImage",
        "row" | "treeitem" => "AXRow",
        "gridcell" | "cell" | "columnheader" | "rowheader" => "AXCell",
        "grid" | "table" | "treegrid" => "AXTable",
        "list" | "listbox" | "feed" => "AXList",
        "textbox" | "searchbox" => "AXTextField",
        "toolbar" => "AXToolbar",
        "tablist" => "AXTabGroup",
        "tab" | "radio" => "AXRadioButton",
        "checkbox" | "switch" => "AXCheckBox",
        "combobox" => "AXComboBox",
        "slider" => "AXSlider",
        "progressbar" => "AXProgressIndicator",
        "scrollbar" => "AXScrollBar",
        "separator" => "AXSplitter",
        "menubar" => "AXMenuBar",
        "menu" => "AXMenu",
        "menuitem" | "menuitemcheckbox" | "menuitemradio" => "AXMenuItem",
        "tree" => "AXOutline",
        "tooltip" => "AXHelpTag",
        "listitem" | "article" | "application" | "group" | "region" | "main" | "form" | "navigation" | "banner"
        | "contentinfo" | "complementary" | "search" | "dialog" | "alertdialog" | "status" | "alert" | "log"
        | "note" | "figure" | "paragraph" | "generic" | "presentation" | "none" | "rowgroup" | "option" => "AXGroup",
        _ => "",
    };
    if !from_aria.is_empty() && p.control_type != CT_DOCUMENT {
        return from_aria;
    }
    match p.control_type {
        50000 => "AXButton",
        50002 => "AXCheckBox",
        50003 => "AXComboBox",
        50004 => "AXTextField",
        50005 => "AXLink",
        50006 => "AXImage",
        50008 => "AXList",
        50009 => "AXMenu",
        50010 => "AXMenuBar",
        50011 => "AXMenuItem",
        50012 => "AXProgressIndicator",
        50013 | 50019 => "AXRadioButton",
        50014 => "AXScrollBar",
        50015 => "AXSlider",
        50016 => "AXIncrementor",
        50018 => "AXTabGroup",
        50020 => "AXStaticText",
        // A window's own title bar is furniture, like a toolbar.
        50021 | 50037 | 50040 => "AXToolbar",
        50022 => "AXHelpTag",
        50023 => "AXOutline",
        50024 | 50029 => "AXRow",
        50027 => "AXHandle",
        50028 | 50036 => "AXTable",
        // A page is a web area; a native document (Notepad, Word) is one
        // big text box.
        50030 => {
            if is_web(p) {
                "AXWebArea"
            } else {
                "AXTextArea"
            }
        }
        50031 => "AXMenuButton",
        50032 => "AXWindow",
        50038 => "AXSplitter",
        // Calendar, ListItem, StatusBar, Custom, Group, Pane, Header,
        // HeaderItem, SemanticZoom and anything newer: a container.
        _ => "AXGroup",
    }
}

/// The macOS subrole: the page's landmarks and the few group kinds the
/// walk tells apart. `childless` is asked for only when it matters.
pub fn subrole(p: &Props, childless: impl FnOnce() -> bool) -> Option<&'static str> {
    let aria = p.aria_role.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    let by_aria = match aria.as_str() {
        "navigation" => Some("AXLandmarkNavigation"),
        "banner" => Some("AXLandmarkBanner"),
        "contentinfo" => Some("AXLandmarkContentInfo"),
        "search" => Some("AXLandmarkSearch"),
        "complementary" => Some("AXLandmarkComplementary"),
        "main" => Some("AXLandmarkMain"),
        "article" => Some("AXDocumentArticle"),
        "application" => Some("AXApplicationGroup"),
        _ => None,
    };
    if by_aria.is_some() {
        return by_aria;
    }
    // UIA_MainLandmarkTypeId, Navigation, Search (Custom and Form say
    // nothing the walk uses).
    match p.landmark {
        80002 => return Some("AXLandmarkMain"),
        80003 => return Some("AXLandmarkNavigation"),
        80004 => return Some("AXLandmarkSearch"),
        _ => {}
    }
    // A labelled group with nothing inside names what follows it (a web
    // messenger's "You:" marker).
    if role(p) == "AXGroup" && is_web(p) && !p.name.trim().is_empty() && childless() {
        return Some("AXEmptyGroup");
    }
    None
}

/// Controls whose name is never their content: nothing under them to compare.
fn name_is_always_a_label(p: &Props) -> bool {
    matches!(
        role(p),
        "AXImage" | "AXCheckBox" | "AXRadioButton" | "AXComboBox" | "AXSlider" | "AXScrollBar" | "AXProgressIndicator" | "AXToolbar"
            | "AXTabGroup" | "AXMenu" | "AXMenuBar" | "AXMenuItem" | "AXMenuButton" | "AXIncrementor" | "AXHandle" | "AXSplitter" | "AXHelpTag"
    )
}

/// Whether an element's name only repeats the text under it. UI
/// Automation has one Name where macOS has a title and a label: a name
/// made of the element's own text would be read twice (once here, once
/// from the text nodes) and taken for a label that says who is speaking.
///
/// A name counts as its contents when the texts under it appear in it in
/// their order and make up most of it (a picture's caption or a count
/// may be mixed in). A composed label ("hi gm by Kamran Mehra") does not.
pub fn name_is_from_contents(name: &str, texts_under: &[String]) -> bool {
    let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let whole = squeeze(name);
    let (mut rest, mut covered) = (whole.as_str(), 0usize);
    for text in texts_under {
        let piece = squeeze(text);
        if piece.is_empty() {
            continue;
        }
        let Some(at) = rest.find(&piece) else { return false };
        rest = &rest[at + piece.len()..];
        covered += piece.chars().count();
    }
    covered > 0 && covered * 5 >= whole.chars().count() * 3
}

/// The element's text value, as macOS `AXValue`.
pub fn value(p: &Props) -> Option<String> {
    if p.is_password {
        return None;
    }
    match role(p) {
        "AXStaticText" => Some(p.name.clone()),
        // Their value is an address, served as `AXURL`.
        "AXLink" | "AXWebArea" => None,
        "AXTextField" | "AXTextArea" => Some(p.value.clone()),
        _ => Some(p.value.clone()).filter(|v| !v.is_empty()),
    }
}

/// The element's name as macOS `AXTitle` and `AXDescription`.
/// `from_contents` is asked for only when the answer depends on it.
pub fn title_and_label(p: &Props, from_contents: impl FnOnce() -> bool) -> (Option<String>, Option<String>) {
    let name = p.name.trim();
    if p.is_password || name.is_empty() {
        return (None, None);
    }
    match role(p) {
        // Its name is its text, already the value.
        "AXStaticText" => (None, None),
        // A page's name is its title, which the window already gives; as
        // a label it would speak for every message on the page.
        "AXWebArea" => (None, None),
        // A field's name is its placeholder or label, never content.
        "AXTextField" | "AXTextArea" => (None, Some(name.to_string())),
        _ if name_is_always_a_label(p) => (Some(name.to_string()), Some(name.to_string())),
        _ if from_contents() => (None, None),
        _ => (Some(name.to_string()), Some(name.to_string())),
    }
}

/// A link's or a page's address, as macOS `AXURL`.
pub fn url(p: &Props) -> Option<String> {
    matches!(role(p), "AXLink" | "AXWebArea").then(|| p.value.trim().to_string()).filter(|v| !v.is_empty())
}

/// The page's CSS classes, as `AXDOMClassList`. Only web content: a native
/// control's class name is its window class.
pub fn class_list(p: &Props) -> Vec<String> {
    if !is_web(p) {
        return Vec::new();
    }
    p.class_name.split_whitespace().map(str::to_string).collect()
}

/// A full address from what a browser's address bar shows. Browsers hide
/// the scheme of a secure page, so a bare host gets it back; a search
/// being typed (spaces, no dot) is not an address.
pub fn address_from_bar(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    if t.contains("://") || t.starts_with("about:") || t.starts_with("chrome:") || t.starts_with("edge:") || t.starts_with("file:") {
        return Some(t.to_string());
    }
    let host = t.split(['/', '?', '#']).next().unwrap_or("");
    let host_only = host.split(':').next().unwrap_or("");
    // Only the scheme the bar hides is put back; no address is written here.
    let local = host_only == "localhost";
    let scheme = if local { "http" } else { "https" };
    let looks_like_host = host_only.contains('.') && host_only.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    (local || looks_like_host).then(|| format!("{scheme}://{t}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(control_type: i32, aria: &str, name: &str) -> Props {
        Props { control_type, aria_role: aria.into(), name: name.into(), framework: "Chrome".into(), ..Default::default() }
    }

    #[test]
    fn a_pages_own_role_wins_over_the_control_type() {
        assert_eq!(role(&web(CT_TEXT, "heading", "Inbox")), "AXHeading");
        assert_eq!(role(&web(50029, "row", "")), "AXRow");
        assert_eq!(role(&web(CT_GROUP, "navigation", "")), "AXGroup");
        assert_eq!(role(&web(CT_TEXT, "", "hello")), "AXStaticText");
    }

    #[test]
    fn a_page_is_a_web_area_and_a_native_document_is_a_text_box() {
        assert_eq!(role(&web(CT_DOCUMENT, "document", "Gmail")), "AXWebArea");
        let notepad = Props { control_type: CT_DOCUMENT, framework: "Win32".into(), ..Default::default() };
        assert_eq!(role(&notepad), "AXTextArea");
    }

    #[test]
    fn native_controls_map_by_control_type() {
        let native = |ct| Props { control_type: ct, framework: "XAML".into(), ..Default::default() };
        assert_eq!(role(&native(CT_EDIT)), "AXTextField");
        assert_eq!(role(&native(CT_BUTTON)), "AXButton");
        assert_eq!(role(&native(CT_HYPERLINK)), "AXLink");
        assert_eq!(role(&native(CT_IMAGE)), "AXImage");
        assert_eq!(role(&native(CT_WINDOW)), "AXWindow");
        assert_eq!(role(&native(CT_PANE)), "AXGroup");
        assert_eq!(role(&native(50014)), "AXScrollBar");
        assert_eq!(role(&native(59999)), "AXGroup");
    }

    #[test]
    fn landmarks_become_the_subroles_the_walk_prunes() {
        assert_eq!(subrole(&web(CT_GROUP, "navigation", ""), || false), Some("AXLandmarkNavigation"));
        assert_eq!(subrole(&web(CT_GROUP, "contentinfo", ""), || false), Some("AXLandmarkContentInfo"));
        assert_eq!(subrole(&web(CT_GROUP, "article", ""), || false), Some("AXDocumentArticle"));
        let by_landmark = Props { control_type: CT_GROUP, landmark: 80003, ..Default::default() };
        assert_eq!(subrole(&by_landmark, || false), Some("AXLandmarkNavigation"));
        assert_eq!(subrole(&web(CT_GROUP, "", ""), || true), None);
    }

    #[test]
    fn a_labelled_group_with_nothing_inside_is_an_empty_group() {
        assert_eq!(subrole(&web(CT_GROUP, "", "You:"), || true), Some("AXEmptyGroup"));
        assert_eq!(subrole(&web(CT_GROUP, "", "You:"), || false), None);
    }

    #[test]
    fn a_password_field_gives_nothing() {
        let p = Props { control_type: CT_EDIT, is_password: true, name: "Password".into(), value: "hunter2".into(), ..Default::default() };
        assert_eq!(value(&p), None);
        assert_eq!(title_and_label(&p, || false), (None, None));
    }

    #[test]
    fn text_is_a_value_and_a_fields_name_is_only_a_label() {
        assert_eq!(value(&web(CT_TEXT, "", "see you at 5")), Some("see you at 5".into()));
        assert_eq!(title_and_label(&web(CT_TEXT, "", "see you at 5"), || false), (None, None));
        let field = Props { control_type: CT_EDIT, name: "Type a message to Arnav".into(), value: "".into(), ..Default::default() };
        assert_eq!(value(&field), Some(String::new()));
        assert_eq!(title_and_label(&field, || false), (None, Some("Type a message to Arnav".into())));
    }

    #[test]
    fn a_name_that_repeats_the_text_under_it_is_not_a_label() {
        assert!(name_is_from_contents("Read more about it", &["Read more".into(), " about it".into()]));
        assert!(!name_is_from_contents("Turn off microphone", &[]));
        assert!(!name_is_from_contents("hi gm by Kamran Mehra", &["hi gm".into()]));
        // Mostly its own text, with a picture's caption mixed in.
        assert!(name_is_from_contents("Ada Lovelace photo Meeting moved to 5", &["Ada Lovelace".into(), "Meeting moved to 5".into()]));
        // The same words in another order are a composed label.
        assert!(!name_is_from_contents("Arnav: hi. 2:22 PM.", &["Arnav".into(), "2:22 PM".into(), "hi".into()]));
        assert_eq!(title_and_label(&web(CT_DOCUMENT, "document", "Chat: Bob"), || false), (None, None));
        let link = web(CT_HYPERLINK, "link", "Read more");
        assert_eq!(title_and_label(&link, || true), (None, None));
        assert_eq!(title_and_label(&link, || false), (Some("Read more".into()), Some("Read more".into())));
    }

    #[test]
    fn a_links_value_is_its_address_not_its_text() {
        let mut link = web(CT_HYPERLINK, "link", "Profile");
        link.value = "example.test/me".into();
        assert_eq!(value(&link), None);
        assert_eq!(url(&link), Some("example.test/me".into()));
        assert_eq!(url(&web(CT_GROUP, "", "x")), None);
    }

    #[test]
    fn classes_come_only_from_web_content() {
        let mut row = web(CT_GROUP, "", "");
        row.class_name = "c-virtual_list__item  message__abc".into();
        assert_eq!(class_list(&row), vec!["c-virtual_list__item".to_string(), "message__abc".to_string()]);
        let native = Props { class_name: "Chrome_WidgetWin_1".into(), framework: "Win32".into(), ..Default::default() };
        assert!(class_list(&native).is_empty());
    }

    #[test]
    fn the_address_bar_gets_its_scheme_back() {
        assert_eq!(address_from_bar("mail.example.test/inbox"), Some(format!("{}://mail.example.test/inbox", "https")));
        assert_eq!(address_from_bar("localhost:3000/x"), Some("http://localhost:3000/x".into()));
        assert_eq!(address_from_bar("about:blank"), Some("about:blank".into()));
        assert_eq!(address_from_bar("how to bake bread"), None);
        assert_eq!(address_from_bar("bread"), None);
        assert_eq!(address_from_bar(""), None);
    }
}
