//! Mandelbrot, the suite's Matrix client: starting a call from a
//! meeting, and sharing an attachment to a chat.
//!
//! An event can name a Matrix room as its meeting place, as a `matrix:` URI
//! or a matrix.to link. Joining asks Mandelbrot to show the call screen of
//! that room (its `start-call` action, through
//! `org.freedesktop.Application.ActivateAction`, which also starts it). The
//! call screen is where the camera and microphone are chosen, and nothing is
//! joined before the button there is pressed, so a link in an invitation can
//! never do more than show it.

use adw::prelude::*;

use crate::i18n::i18n;

/// Whether `link` names a Matrix room, by ID or alias. Links to a user or to
/// one message are not a place to meet.
pub(crate) fn is_room_link(link: &str) -> bool {
    let lower = link.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("matrix:") {
        // `matrix:r/alias:server`, or `roomid/id:server`; an event adds `/e/…`.
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        return matches!(
            path.split('/').collect::<Vec<_>>()[..],
            ["r" | "roomid", id] if !id.is_empty()
        );
    }
    let Some(rest) = lower.strip_prefix("https://matrix.to/#/") else {
        return false;
    };
    // `#alias:server` or `!id:server`, usually percent-encoded; an event adds
    // `/$event`.
    let mut parts = rest.split('?').next().unwrap_or_default().trim_end_matches('/').split('/');
    let id = parts.next().unwrap_or_default();
    let name = ["#", "!", "%23", "%21"].iter().find_map(|sigil| id.strip_prefix(sigil));
    name.is_some_and(|name| !name.is_empty()) && parts.next().is_none()
}

/// Show the call screen of the room `link` names. `otherwise` is called when
/// Mandelbrot is not there to do it.
pub(crate) fn start_call(
    link: &str,
    window: Option<&gtk::Window>,
    otherwise: impl FnOnce() + 'static,
) {
    suite_common::chat::activate(window, "start-call", link.to_variant(), move |result| {
        if let Err(e) = result {
            tracing::debug!("Mandelbrot did not open the call: {e}");
            otherwise();
        }
    });
}

/// Hand an attachment to Mandelbrot, which asks for the room to share it in
/// and for a confirmation before it sends anything (#3279).
pub(crate) fn share_attachment(name: &str, data: &[u8], window: Option<&gtk::Window>) {
    let owned = window.cloned();
    let Some(path) = crate::ui::attachment_io::stage(name, data) else {
        share_failed(owned.as_ref());
        return;
    };
    suite_common::chat::share(window, &path, move |result| {
        if let Err(e) = result {
            tracing::warn!("could not share the attachment: {e}");
            share_failed(owned.as_ref());
        }
    });
}

fn share_failed(window: Option<&gtk::Window>) {
    let dialog = adw::AlertDialog::builder()
        .heading(i18n("Could Not Share to Chat"))
        .body(i18n("The attachment could not be handed to Mandelbrot."))
        .close_response("close")
        .build();
    dialog.add_response("close", &i18n("_Close"));
    dialog.present(window);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_a_room_are_told_from_other_links() {
        for link in [
            "matrix:r/standup:example.org",
            "matrix:roomid/abc:example.org?via=example.org",
            "MATRIX:r/standup:example.org",
            "https://matrix.to/#/#standup:example.org",
            "https://matrix.to/#/%23standup:example.org",
            "https://matrix.to/#/!abc:example.org?via=example.org",
            "https://matrix.to/#/!dkGQV3itogGN0IeqV5llnJEf03_WX3PxvfiKKGsU3J0",
            "https://matrix.to/#/%21abc%3Aexample.org",
        ] {
            assert!(is_room_link(link), "{link}");
        }
        for link in [
            "matrix:",
            "matrix:r/",
            "matrix:u/alice:example.org",
            "matrix:roomid/abc:example.org/e/event",
            "https://matrix.to/",
            "https://matrix.to/#/",
            "https://matrix.to/#/#",
            "https://matrix.to/#/@alice:example.org",
            "https://matrix.to/#/!abc:example.org/$event",
            "https://matrix.to.example.org/#/#standup:example.org",
            "https://example.org/#/#standup:example.org",
            "http://matrix.to/#/#standup:example.org",
        ] {
            assert!(!is_room_link(link), "{link}");
        }
    }
}
