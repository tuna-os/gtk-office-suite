//! Fixture test for a reply to a message a bridge relayed for a remote user
//! (#2925): the quote of the relayed message drops the "Name: " fallback the
//! bridge put in front of its text, as the message row does for the message
//! itself, and the reply's own text is left alone.

use mandelbrot_bridges::{
    message::{MessageExtras, displayed_content},
    room::strip_profile_fallback,
};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/relayed-reply.json"))
        .expect("the fixture is valid JSON")
}

/// The body and HTML a quote of `content` shows: the content as displayed,
/// without the per-message-profile fallback when it has one.
fn quoted_text(content: &Value) -> (String, Option<String>) {
    let body = content["body"].as_str().unwrap_or_default();
    let html = content["formatted_body"].as_str();
    let extras = MessageExtras::from_content(content);
    match extras
        .per_message_profile
        .as_ref()
        .and_then(|profile| profile.fallback_name())
    {
        Some(name) => strip_profile_fallback(name, body, html),
        None => (body.to_owned(), html.map(ToOwned::to_owned)),
    }
}

#[test]
fn quote_of_relayed_message_drops_the_fallback() {
    let fixture = fixture();
    let relayed = &fixture["relayed"]["content"];

    let (body, html) = quoted_text(relayed);
    assert_eq!(body, "are we still on for <today>?");
    assert_eq!(html.as_deref(), Some("are we still on for &lt;today&gt;?"));
}

#[test]
fn quote_of_edited_relayed_message_drops_the_fallback() {
    let fixture = fixture();
    let content = displayed_content(
        &fixture["relayed"]["content"],
        Some(&fixture["relayed_edit"]["content"]),
    );

    let (body, html) = quoted_text(content);
    assert_eq!(body, "are we still on for tomorrow?");
    assert_eq!(html.as_deref(), Some("are we still on for tomorrow?"));
}

#[test]
fn reply_text_is_left_alone() {
    let fixture = fixture();
    let reply = &fixture["reply"]["content"];
    assert_eq!(
        reply["m.relates_to"]["m.in_reply_to"]["event_id"],
        fixture["relayed"]["event_id"],
    );

    // The local user typed the same prefix, but the reply has no
    // per-message profile, so nothing is stripped.
    let (body, html) = quoted_text(reply);
    assert_eq!(body, "Ann & Bo: yes, see you there");
    assert_eq!(html, None);
}

#[test]
fn fallback_name_needs_has_fallback() {
    let fixture = fixture();
    let mut relayed = fixture["relayed"]["content"].clone();
    relayed["com.beeper.per_message_profile"]["has_fallback"] = Value::Bool(false);

    let extras = MessageExtras::from_content(&relayed);
    let profile = extras.per_message_profile.expect("the profile is read");
    assert_eq!(profile.display_name.as_deref(), Some("Ann & Bo"));
    assert_eq!(profile.fallback_name(), None);

    let (body, _) = quoted_text(&relayed);
    assert_eq!(body, "Ann & Bo: are we still on for <today>?");
}
