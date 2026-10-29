// SPDX-License-Identifier: Apache-2.0

//! The page the window loads: `owl-console`'s, plus the two panels only
//! the app can serve.
//!
//! ONE COPY OF THE PAGE. `crates/owl-console/static/index.html` is
//! included at build time, byte for byte, and never edited from here --
//! another surface depends on it, and two copies of 1300 lines of UI
//! would drift silently and quickly. Everything the app adds is
//! appended; nothing in the console's own markup or script is touched.
//!
//! The append is a splice at `</body>` rather than a concatenation
//! after `</html>`. Both work -- a parser moves trailing content into
//! the body -- but one of them is defined behaviour and the other is
//! error recovery, and the test below fails loudly if the marker ever
//! goes.

/// The console's page, unmodified.
pub const CONSOLE_PAGE: &str = include_str!("../../../crates/owl-console/static/index.html");

/// What the app adds: an agent panel and an assessment panel, which
/// appear only because `/api/me` advertises capabilities the console
/// does not serve.
pub const APP_PANELS: &str = include_str!("../static/app-panels.html");

pub fn page() -> String {
    splice(CONSOLE_PAGE, APP_PANELS)
}

fn splice(page: &str, extra: &str) -> String {
    match page.rfind("</body>") {
        Some(at) => format!("{}{extra}\n{}", &page[..at], &page[at..]),
        // Still serve something: a page with the panels in the wrong
        // place beats a window that renders nothing.
        None => format!("{page}{extra}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_page_is_included_whole_and_unedited() {
        // The bottom of the console's script. If this is missing we are
        // not serving the page we think we are.
        assert!(CONSOLE_PAGE.contains("initMapControls();"));
        assert!(CONSOLE_PAGE.contains("boot();"));
        let served = page();
        assert!(served.contains(CONSOLE_PAGE.trim_end_matches(|c: char| c.is_whitespace())
            .rsplit_once("</body>")
            .map(|(head, _)| head)
            .unwrap()));
    }

    #[test]
    fn the_panels_land_inside_the_body_and_after_the_consoles_own_script() {
        let served = page();
        let panels = served.find("owl-app-panels").expect("the panels are not there");
        let body = served.rfind("</body>").expect("no </body> in the result");
        let boot = served.find("boot();").expect("the console's script is not there");
        assert!(boot < panels, "the panels run before the page they extend");
        assert!(panels < body, "the panels are outside the document body");
    }

    /// The splice depends on one marker in a file this crate may not
    /// edit. If it ever moves, say so here rather than silently falling
    /// back to appending after `</html>`.
    #[test]
    fn the_marker_the_splice_needs_is_there_exactly_once() {
        assert_eq!(CONSOLE_PAGE.matches("</body>").count(), 1);
    }

    /// The appended script reads the console's own top-level
    /// declarations -- `call`, `esc` and `tracks` are shared through
    /// the global lexical scope, which is the entire reason the panels
    /// can be appended instead of rewritten. A rename over there is a
    /// `ReferenceError` over here, and the panel simply never appears.
    #[test]
    fn the_helpers_the_panels_borrow_are_still_declared_by_the_page() {
        for decl in [
            "const call = (server, tool",
            "const esc = s =>",
            "const facts = rows =>",
            "const fmtRange = r =>",
            "function provenance(tool, payload, when)",
            "let me = null, graphics = null, blue = [], tracks = new Map()",
        ] {
            assert!(
                CONSOLE_PAGE.contains(decl),
                "the panels borrow `{decl}` from the page and it is gone"
            );
        }
    }

    /// The app's panels are placed against the console's own, not
    /// piled on top of them.
    ///
    /// All three used to be prepended, which pushed Alerts -- the one
    /// panel whose job is to interrupt -- off the top of the window.
    /// The anchor is an id in a file this crate does not edit, so if
    /// it ever goes, say so here: the fallback is the old behaviour
    /// and the symptom is cosmetic enough to ship by accident.
    #[test]
    fn the_assessment_panel_is_placed_under_the_alerts_it_answers() {
        assert!(
            CONSOLE_PAGE.contains(r#"<section id="alertsPanel">"#),
            "the anchor the app places its assessment panel against is gone"
        );
        assert!(APP_PANELS.contains("alertsPanel"));
        // The chained order: agent (log + COAs, answers the alert
        // directly) under Alerts, then the console's own Recommendation,
        // Latest-decision-time, Decide and Fire-requests sections
        // (relocated, not duplicated), then the free-text box, then
        // Assessment -- a different beat's control, not where Beat 3's
        // flow starts or ends.
        assert!(APP_PANELS.contains(
            "appAgentPanel, consoleRecommendationPanel, consoleDecisionTimePanel,"
        ));
        assert!(APP_PANELS.contains(
            "consoleDecidePanel, consoleFireRequestsPanel, appAskPanel, appAssessPanel,"
        ));
        // Window is reference, and goes at the true end of the column --
        // after the console's own sections too, which chaining it onto
        // the array above would not do.
        assert!(APP_PANELS.contains("side.append(appWindowPanel);"));
    }

    /// The agent's answer is markdown **a model wrote**, rendered into
    /// the operator's window as HTML. Every path through the renderer
    /// escapes before it inserts markup; a path that did not would let
    /// a sensor report containing `<script>` -- and sensor free text is
    /// explicitly untrusted in this scene, see the staff standing
    /// orders, section 8 -- run in the window that holds the
    /// operator's token.
    ///
    /// Checked textually because this crate cannot execute the page.
    /// Weak, and better than nothing: it fails on the obvious way to
    /// break it, which is someone interpolating a raw string.
    #[test]
    fn the_markdown_renderer_escapes_before_it_marks_up() {
        assert!(
            APP_PANELS.contains("return appEsc(text)"),
            "inline() must escape its input before applying any markup"
        );
        assert!(
            APP_PANELS.contains(r"<pre>${appEsc(body.join('\n'))}</pre>"),
            "a fenced code block must be escaped, not passed through"
        );
        // Links render as their text. A navigation in this webview
        // replaces the whole application and there is no back button
        // on a window.
        assert!(!APP_PANELS.contains("<a href"), "the panel must not emit links");
    }

    /// Execute/Request order acts on the one COA the Recommendation panel
    /// shows (what was actually sent), not on whichever of the COA board's
    /// three comparison cards happened to be chosen -- it moved from the
    /// board to the panel for exactly that reason.
    /// `decideCoa` stays the one implementation either page relies on:
    /// it is declared once, in the app's own panel script (an IIFE, so it
    /// has to be deliberately exported), and the console's page calls the
    /// export rather than a second copy that could drift from it.
    #[test]
    fn execute_and_request_order_act_from_the_recommendation_panel_not_the_coa_board() {
        assert!(
            CONSOLE_PAGE.contains("appRequestOrderBtn"),
            "the console's Recommendation panel lost its action button"
        );
        assert!(
            CONSOLE_PAGE.contains("window.decideCoa("),
            "the Recommendation panel must call the app's own decideCoa, not reimplement it"
        );
        assert!(
            APP_PANELS.contains("window.decideCoa = decideCoa;"),
            "decideCoa is no longer exported for the Recommendation panel to call"
        );
        assert!(
            !APP_PANELS.contains("appRequestOrderBtn"),
            "the COA board still renders its own action button; Execute/Request order must live in \
             Recommendation only"
        );
    }

    /// Once an alert is DONE, FEASIBLE/NOT IN TIME must stop being
    /// re-evaluated against a clock that no longer governs anything --
    /// both the Recommendation panel and the COA board name the one COA
    /// actually acted on (ACTIONED) rather than scoring every option,
    /// including itself, against a now-meaningless deadline.
    #[test]
    fn a_done_alert_shows_actioned_and_stood_down_not_a_live_clock_verdict() {
        for (page, name) in [(CONSOLE_PAGE, "console"), (APP_PANELS, "app panels")] {
            assert!(page.contains("ACTIONED"), "{name} lost the ACTIONED verdict for a done alert");
            assert!(page.contains("STOOD DOWN"), "{name} lost the STOOD DOWN verdict for a done alert");
        }
    }

    /// Nothing the app appends may collide with a name the page already
    /// declares at top level: a duplicate `let` is a SyntaxError that
    /// takes the whole appended script with it, panels and all.
    #[test]
    fn the_panels_declare_nothing_the_page_already_declares() {
        for line in APP_PANELS.lines().map(str::trim) {
            for taken in ["me", "tracks", "alerts", "options", "mission", "call", "api", "esc"] {
                for form in ["const", "let", "var", "function"] {
                    let decl = format!("{form} {taken}");
                    assert!(
                        !(line.starts_with(&decl)
                            && !line[decl.len()..].starts_with(|c: char| {
                                c.is_alphanumeric() || c == '_'
                            })),
                        "`{decl}` shadows a declaration in the console's page: {line}"
                    );
                }
            }
        }
    }
}
