//! Quick reply from a notification (#3040): the pure decisions behind it.
//!
//! The notification's Reply button either hands the text to the shell's
//! inline reply field (portal `im.reply-with-text`) or opens the compact
//! window; either way the reply is built by [`quick_reply_prefill`], the same
//! `reply_prefill` the full composer uses, so identity, threading headers and
//! quoting match. Voice input is opt-in and its endpoint loopback-only unless
//! the user allowed remote ones.

// Inline reply and voice input land separately; their logic is tested first.
#![allow(dead_code)]

use crate::config::{AccountConfig, PrivacyFile};
use crate::models::Message;
use crate::ui::compose::ComposePrefill;

use super::prefill::reply_prefill;

/// The html of the account's default signature; empty with no config or no
/// default signature.
pub(super) fn default_signature_html(cfg: Option<&AccountConfig>) -> String {
    cfg.and_then(|c| {
        let (sigs, default) = c.signature_set();
        default.and_then(|i| sigs.get(i).map(|s| s.html.clone()))
    })
    .unwrap_or_default()
}

/// Where a notification's Reply goes.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum ReplyRoute {
    /// The shell has a reply field: the text arrives with the action.
    Inline,
    /// No such field: open the compact Quick reply window.
    Window,
}

pub(crate) fn reply_route(shell_offers_inline_reply: bool) -> ReplyRoute {
    if shell_offers_inline_reply {
        ReplyRoute::Inline
    } else {
        ReplyRoute::Window
    }
}

/// The reply a quick-reply sends: the full composer's reply to `m` (recipient,
/// subject, In-Reply-To and References, quoted original) with `text` written
/// above the quote. `None` for text that is only whitespace: nothing is sent.
pub(super) fn quick_reply_prefill(
    m: &Message,
    own: &[String],
    header: &str,
    text: &str,
) -> Option<ComposePrefill> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut p = reply_prefill(m, own, header);
    let typed = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', "<br>");
    p.body_html = format!("<div>{typed}</div><br>{}", p.body_html);
    Some(p)
}

/// The message a quick reply sends: `prefill` (from [`quick_reply_prefill`])
/// as the full composer would hand it over, the plain-text alternative made
/// from the same HTML, and the signature (as stored, may be empty; `dashes`
/// as in the composer) under the typed text and above the quote. Encrypting
/// also signs, as the composer does.
pub(super) fn quick_reply_outgoing(
    prefill: ComposePrefill,
    account_id: u32,
    from_alias: Option<String>,
    signature: &str,
    dashes: bool,
) -> crate::worker::OutgoingMessage {
    let mut html = prefill.body_html;
    if !signature.trim().is_empty() {
        // The typed text is the first block.
        let end = html.find("</div>");
        debug_assert!(end.is_some(), "typed text is a leading <div>");
        if let Some(end) = end {
            html.insert_str(
                end + "</div>".len(),
                &crate::ui::compose::sig_html(signature, dashes),
            );
        }
    }
    let mut out = super::send::machine_message(
        account_id,
        from_alias,
        prefill.to,
        prefill.subject,
        crate::mail::markdown::html_to_text(&html),
        prefill.in_reply_to,
    );
    out.references = prefill.references;
    out.html = html;
    out.encrypt = prefill.encrypt;
    out.sign = prefill.encrypt;
    out
}

/// What `QuickReplySend` sends for `text` answering `m`, or `None` for blank
/// text. `context` is the model's `reply_context` (encryption, decrypted
/// subject, quoting); `signature` is the account's default one, as stored.
pub(super) fn quick_reply_send(
    m: &Message,
    own: &[String],
    header: &str,
    text: &str,
    context: impl FnOnce(ComposePrefill) -> ComposePrefill,
    signature: &str,
    dashes: bool,
) -> Option<crate::worker::OutgoingMessage> {
    let prefill = context(quick_reply_prefill(m, own, header, text)?);
    Some(quick_reply_outgoing(
        prefill,
        m.account_id,
        None,
        signature,
        dashes,
    ))
}

/// The endpoint voice input is used with, in the OpenAI-compatible
/// transcription shape. `Err` says why there is none.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum VoiceRefusal {
    Off,
    Remote,
}

pub(super) const DEFAULT_VOICE_ENDPOINT: &str = "http://127.0.0.1:8080/v1";

pub(super) fn voice_endpoint(p: &PrivacyFile) -> Result<String, VoiceRefusal> {
    if !p.voice_reply {
        return Err(VoiceRefusal::Off);
    }
    let url = match p.voice_endpoint.trim() {
        "" => DEFAULT_VOICE_ENDPOINT,
        u => u,
    };
    if p.voice_allow_remote || endpoint_is_loopback(url) {
        Ok(url.to_string())
    } else {
        Err(VoiceRefusal::Remote)
    }
}

fn can_offer_dictation(endpoint: Option<&str>) -> bool {
    endpoint.is_some()
}

fn apply_transcript(transcript: &str, insert: impl FnOnce(&str)) -> bool {
    if transcript.trim().is_empty() {
        return false;
    }
    insert(transcript);
    true
}

/// `file` with the voice settings from Preferences → Privacy; every other
/// setting is kept. The endpoint is trimmed.
pub(crate) fn with_voice_settings(
    mut file: PrivacyFile,
    on: bool,
    endpoint: &str,
    allow_remote: bool,
) -> PrivacyFile {
    file.voice_reply = on;
    file.voice_endpoint = endpoint.trim().to_string();
    file.voice_allow_remote = allow_remote;
    file
}

/// Whether the URL's host is this machine. Anything unparseable is not.
fn endpoint_is_loopback(url: &str) -> bool {
    // WHATWG parsers (reqwest) treat `\` as `/`, so it could hide the real host.
    if url
        .chars()
        .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    // A userinfo part must not smuggle another host past the check.
    let hostport = auth.rsplit('@').next().unwrap_or("");
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    crate::worker::tls::is_loopback_host(host)
}

/// The compact Quick reply window: the quoted sender and subject, a text
/// field, Send and Open in full composer. `send` and `full` get the typed
/// text (never empty for `send`) and the window closes after either.
pub(super) fn present(
    parent: &impl gtk::prelude::IsA<gtk::Widget>,
    m: &Message,
    endpoint: Option<String>,
    send: impl Fn(String) + 'static,
    full: impl Fn(String) + 'static,
) {
    use crate::i18n::i18n;
    use adw::prelude::*;

    let who = if m.from_name.trim().is_empty() {
        m.from_addr.clone()
    } else {
        m.from_name.clone()
    };
    let quoted = gtk::Label::builder()
        .label(format!("{who}\n{}", m.subject))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label"])
        .build();
    let buffer = gtk::TextBuffer::new(None);
    let field = gtk::TextView::builder()
        .buffer(&buffer)
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(6)
        .right_margin(6)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&field)
        .min_content_height(96)
        .css_classes(["card"])
        .build();
    let send_btn = gtk::Button::builder()
        .label(i18n("Send"))
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let full_btn = gtk::Button::with_label(&i18n("Open in Full Composer"));
    let error = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .css_classes(["error"])
        .visible(false)
        .build();
    let buttons = gtk::Box::builder()
        .spacing(6)
        .halign(gtk::Align::End)
        .build();
    buttons.append(&full_btn);
    let dictate_btn = endpoint.as_ref().and_then(|endpoint| {
        can_offer_dictation(Some(endpoint.as_str())).then(|| {
            let button = gtk::ToggleButton::new();
            button.set_child(Some(&gtk::Image::from_icon_name(
                "audio-input-microphone-symbolic",
            )));
            button.set_tooltip_text(Some(&i18n("Dictate")));
            button.update_property(&[gtk::accessible::Property::Label("Dictate")]);
            buttons.append(&button);
            button
        })
    });
    buttons.append(&send_btn);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    body.append(&quoted);
    body.append(&scroll);
    body.append(&error);
    body.append(&buttons);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&body));
    let dialog = adw::Dialog::builder()
        .title(i18n("Quick Reply"))
        .content_width(420)
        .child(&toolbar)
        .focus_widget(&field)
        .build();

    let text_of = {
        let buffer = buffer.clone();
        move || {
            buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string()
        }
    };
    {
        let send_btn = send_btn.clone();
        let text_of = text_of.clone();
        buffer.connect_changed(move |_| send_btn.set_sensitive(!text_of().trim().is_empty()));
    }
    {
        let (dialog, text_of) = (dialog.clone(), text_of.clone());
        send_btn.connect_clicked(move |_| {
            send(text_of());
            dialog.close();
        });
    }
    {
        let dialog = dialog.clone();
        full_btn.connect_clicked(move |_| {
            full(text_of());
            dialog.close();
        });
    }
    if let (Some(endpoint), Some(button)) = (endpoint, dictate_btn) {
        use std::{cell::RefCell, rc::Rc};

        let recorder = Rc::new(RefCell::new(None));
        let button_for_signal = button.clone();
        let error_for_signal = error.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                match super::audio_recorder::AudioRecorder::start() {
                    Ok(active) => {
                        *recorder.borrow_mut() = Some(active);
                        error_for_signal.set_visible(false);
                    }
                    Err(reason) => {
                        button.set_active(false);
                        error_for_signal.set_label(&reason.to_string());
                        error_for_signal.set_visible(true);
                    }
                }
                return;
            }

            let Some(active) = recorder.borrow_mut().take() else {
                return;
            };
            button.set_sensitive(false);
            error_for_signal.set_visible(false);
            let buffer = buffer.clone();
            let button = button_for_signal.clone();
            let error = error_for_signal.clone();
            let endpoint = endpoint.clone();
            gtk::glib::spawn_future_local(async move {
                let result = gtk::gio::spawn_blocking(move || {
                    let wav = active.stop().map_err(|e| e.to_string())?;
                    super::voice_transcribe::transcribe(&endpoint, &wav).map_err(|e| e.to_string())
                })
                .await;
                button.set_sensitive(true);
                match result {
                    Ok(Ok(transcript)) => {
                        apply_transcript(&transcript, |text| buffer.insert_at_cursor(text));
                    }
                    Ok(Err(message)) => {
                        error.set_label(&message);
                        error.set_visible(true);
                    }
                    Err(_) => {
                        error.set_label(&i18n("Dictation failed."));
                        error.set_visible(true);
                    }
                }
            });
        });
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::msg;

    fn on(endpoint: &str, remote: bool) -> PrivacyFile {
        PrivacyFile {
            voice_reply: true,
            voice_endpoint: endpoint.into(),
            voice_allow_remote: remote,
            ..PrivacyFile::default()
        }
    }

    #[test]
    fn default_signature_html_is_empty_without_a_config() {
        assert_eq!(default_signature_html(None), "");
    }

    #[test]
    fn default_signature_html_is_the_default_signatures() {
        let mut cfg = crate::config::blank_account();
        assert_eq!(default_signature_html(Some(&cfg)), "");
        cfg.signature = Some("<p>Ada</p>".into());
        assert_eq!(default_signature_html(Some(&cfg)), "<p>Ada</p>");
    }

    #[test]
    fn quick_reply_is_threaded_like_the_full_reply() {
        let mut m = msg(1, 1, 7);
        m.message_id = "b@x".into();
        m.references = "a@x".into();
        m.from_addr = "ada@example.com".into();
        m.subject = "Plans".into();
        let p = quick_reply_prefill(&m, &[], "", "Sounds <good>\nthanks").unwrap();
        assert_eq!(p.to, "ada@example.com");
        assert_eq!(p.subject, "Re: Plans");
        assert_eq!(p.in_reply_to, "b@x");
        assert_eq!(p.references, "a@x b@x");
        assert!(p
            .body_html
            .starts_with("<div>Sounds &lt;good&gt;<br>thanks</div>"));
    }

    #[test]
    fn preferences_voice_settings_keep_the_rest_and_obey_the_guard() {
        let base = || PrivacyFile {
            gravatar: true,
            ..PrivacyFile::default()
        };
        let f = with_voice_settings(base(), true, " http://127.0.0.1:9/v1 ", false);
        assert!(f.gravatar);
        assert_eq!(voice_endpoint(&f).unwrap(), "http://127.0.0.1:9/v1");
        let f = with_voice_settings(base(), true, "https://example.com/v1", false);
        assert_eq!(voice_endpoint(&f), Err(VoiceRefusal::Remote));
        let f = with_voice_settings(base(), false, "", false);
        assert_eq!(voice_endpoint(&f), Err(VoiceRefusal::Off));
    }

    #[test]
    fn quick_reply_message_carries_threading_identity_and_signature() {
        let mut m = msg(1, 1, 7);
        m.message_id = "b@x".into();
        m.references = "a@x".into();
        m.from_addr = "ada@example.com".into();
        m.subject = "Plans".into();
        let p = quick_reply_prefill(&m, &[], "", "Sounds good").unwrap();
        let out = quick_reply_outgoing(p, 3, Some("Me <me@alias.example>".into()), "Grace", false);
        assert_eq!(out.from_account_id, 3);
        assert_eq!(out.from_alias.as_deref(), Some("Me <me@alias.example>"));
        assert_eq!(out.to, "ada@example.com");
        assert_eq!(out.subject, "Re: Plans");
        assert_eq!(out.in_reply_to, "b@x");
        assert_eq!(out.references, "a@x b@x");
        assert!(out
            .html
            .starts_with("<div>Sounds good</div><div class=\"hylki-sig\">"));
        assert!(out.html.contains("Grace"));
        assert!(out.body.contains("Sounds good"));
        assert!(!out.encrypt && !out.sign);
    }

    #[test]
    fn quick_reply_to_an_encrypted_message_is_encrypted_and_signed() {
        let mut p = quick_reply_prefill(&msg(1, 1, 7), &[], "", "ok").unwrap();
        p.encrypt = true;
        let out = quick_reply_outgoing(p, 1, None, "", false);
        assert!(out.encrypt && out.sign);
    }

    #[test]
    fn quick_reply_send_builds_the_threaded_message_and_drops_blank_text() {
        let mut m = msg(1, 1, 7);
        m.account_id = 4;
        m.message_id = "b@x".into();
        m.from_addr = "ada@example.com".into();
        m.subject = "Plans".into();
        let out = quick_reply_send(&m, &[], "", "Yes", |p| p, "Grace", false).unwrap();
        assert_eq!(out.from_account_id, 4);
        assert_eq!(out.to, "ada@example.com");
        assert_eq!(out.in_reply_to, "b@x");
        assert!(out.html.contains("Yes") && out.html.contains("Grace"));
        assert!(quick_reply_send(&m, &[], "", " \n ", |p| p, "Grace", false).is_none());
    }

    #[test]
    fn blank_text_sends_nothing() {
        assert!(quick_reply_prefill(&msg(1, 1, 7), &[], "", " \n").is_none());
    }

    #[test]
    fn inline_reply_is_used_when_offered_else_the_window() {
        assert_eq!(reply_route(true), ReplyRoute::Inline);
        assert_eq!(reply_route(false), ReplyRoute::Window);
    }

    #[test]
    fn voice_is_off_by_default() {
        let p = PrivacyFile::default();
        assert!(!p.voice_reply && !p.voice_allow_remote);
        assert_eq!(voice_endpoint(&p), Err(VoiceRefusal::Off));
    }

    #[test]
    fn dictation_button_requires_a_resolved_endpoint() {
        assert!(!can_offer_dictation(None));
        assert!(can_offer_dictation(Some("http://127.0.0.1:8080/v1")));
    }

    #[test]
    fn transcription_handler_only_inserts_nonempty_text() {
        use std::cell::Cell;

        let insertions = Cell::new(0);
        let mut buffer = String::new();
        assert!(apply_transcript(" dictated words ", |text| {
            buffer.push_str(text);
            insertions.set(insertions.get() + 1);
        }));
        assert_eq!(buffer, " dictated words ");
        assert_eq!(insertions.get(), 1);
    }

    #[test]
    fn empty_transcript_is_ignored() {
        let mut buffer = String::new();
        assert!(!apply_transcript(" \n\t ", |text| buffer.push_str(text)));
        assert!(buffer.is_empty());
    }

    #[test]
    fn voice_endpoint_is_loopback_only_unless_remote_allowed() {
        assert_eq!(
            voice_endpoint(&on("", false)).unwrap(),
            DEFAULT_VOICE_ENDPOINT
        );
        for ok in [
            "http://localhost:9/v1/audio/transcriptions",
            "http://[::1]:9/x",
        ] {
            assert!(voice_endpoint(&on(ok, false)).is_ok(), "{ok}");
        }
        for bad in [
            "https://api.example.com/v1/audio/transcriptions",
            "http://localhost@evil.example/x",
            "http://127.0.0.1.evil.example/x",
            "http://evil.example\\@127.0.0.1/x",
            "http://127.0.0.1\\@evil.example/x",
            "ftp://localhost/x",
            "garbage",
        ] {
            assert_eq!(
                voice_endpoint(&on(bad, false)),
                Err(VoiceRefusal::Remote),
                "{bad}"
            );
        }
        assert!(voice_endpoint(&on("https://api.example.com/v1", true)).is_ok());
    }
}
