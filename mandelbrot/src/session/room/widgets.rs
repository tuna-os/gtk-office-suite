//! Matrix widgets (`im.vector.modular.widgets` room state, MSC1236/MSC2764).
//!
//! Pure parsing and template substitution; no UI.

use std::{collections::BTreeMap, fmt::Write as _};

use serde_json::Value;
use url::Url;

/// State event type for room widgets.
pub const WIDGET_EVENT_TYPE: &str = "im.vector.modular.widgets";

/// Why a widget URL cannot be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetUrlError {
    /// The URL does not parse.
    Invalid,
    /// The URL is not `https`.
    NotHttps,
    /// The URL has no host.
    NoHost,
}

/// What an open widget window does after the room's widget state changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WidgetWindowAction {
    /// Nothing relevant changed.
    Keep,
    /// Load the new URL, which has the same origin.
    Reload(Url),
    /// The widget is gone, invalid, or moved to another origin.
    Close,
}

/// A widget that was opened, and the URL it was opened at.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedWidget {
    pub widget: Widget,
    pub url: Url,
}

impl OpenedWidget {
    /// Follows a change of the room's widget state, and decides what the
    /// window showing this widget does. `updated` is the widget's new state,
    /// `None` when it was removed.
    pub fn update(
        &mut self,
        updated: Option<Widget>,
        ctx: &WidgetContext<'_>,
    ) -> WidgetWindowAction {
        let Some(updated) = updated else {
            return WidgetWindowAction::Close;
        };
        let Ok(url) = updated.open_url(ctx) else {
            return WidgetWindowAction::Close;
        };

        // Also resolve the previous state with the current values: a new
        // display name or avatar alone must not reload the page.
        let action = if url == self.url || self.widget.open_url(ctx).as_ref() == Ok(&url) {
            WidgetWindowAction::Keep
        } else if url.origin() == self.url.origin() {
            self.url = url.clone();
            WidgetWindowAction::Reload(url)
        } else {
            return WidgetWindowAction::Close;
        };
        self.widget = updated;
        action
    }
}

/// A widget declared in a room.
#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    /// The state key of the event.
    pub id: String,
    /// Widget type, e.g. `m.custom`.
    pub kind: String,
    /// URL template, before variable substitution.
    pub url: String,
    pub name: Option<String>,
    pub wait_for_iframe_load: bool,
    /// The `data` object (arbitrary JSON).
    pub data: serde_json::Map<String, Value>,
    /// User id who created the widget.
    pub creator_user_id: Option<String>,
}

/// Values for the MSC2764 template variables.
#[derive(Debug, Clone, Default)]
pub struct WidgetContext<'a> {
    pub user_id: &'a str,
    pub room_id: &'a str,
    pub display_name: &'a str,
    pub avatar_url: &'a str,
    pub device_id: &'a str,
    pub client_id: &'a str,
}

/// Parses the content of a widget state event.
///
/// Returns `None` for tombstoned (`{}` / empty) or malformed widgets, or
/// those without a URL.
pub fn parse_widget(state_key: &str, content: &Value) -> Option<Widget> {
    let obj = content.as_object()?;
    if obj.is_empty() || state_key.is_empty() {
        return None;
    }
    let url = obj.get("url")?.as_str()?.to_owned();
    if url.is_empty() {
        return None;
    }
    let str_field = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_owned);
    Some(Widget {
        id: state_key.to_owned(),
        kind: str_field("type").unwrap_or_default(),
        url,
        name: str_field("name"),
        wait_for_iframe_load: obj
            .get("waitForIframeLoad")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        data: obj
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        creator_user_id: str_field("creatorUserId"),
    })
}

/// Builds the live widget map from `(state_key, content)` pairs. A later
/// event with the same key replaces an earlier one; tombstones remove it.
pub fn widgets_from_state<'a>(
    events: impl IntoIterator<Item = (&'a str, &'a Value)>,
) -> BTreeMap<String, Widget> {
    let mut map = BTreeMap::new();
    for (key, content) in events {
        apply_widget_state_event(&mut map, key, content);
    }
    map
}

/// Apply one widget state event, returning whether it changed the live map.
pub(super) fn apply_widget_state_event(
    widgets: &mut BTreeMap<String, Widget>,
    state_key: &str,
    content: &Value,
) -> bool {
    match parse_widget(state_key, content) {
        Some(widget) => {
            if widgets.get(state_key) == Some(&widget) {
                return false;
            }
            widgets.insert(widget.id.clone(), widget);
            true
        }
        None => widgets.remove(state_key).is_some(),
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn data_value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

impl Widget {
    /// The name to show for this widget: its ID if it has no name.
    #[must_use]
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.id)
    }

    /// The resolved URL, only if it is `https` with a host. The check is made
    /// after substitution.
    ///
    /// # Errors
    ///
    /// Returns why the URL must not be opened.
    pub fn open_url(&self, ctx: &WidgetContext<'_>) -> Result<Url, WidgetUrlError> {
        let url = Url::parse(&self.resolve_url(ctx)).map_err(|_| WidgetUrlError::Invalid)?;
        if url.scheme() != "https" {
            return Err(WidgetUrlError::NotHttps);
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(WidgetUrlError::NoHost);
        }
        Ok(url)
    }

    /// Returns the widget URL with template variables substituted and
    /// values percent-encoded. `data` keys are available as `$key`.
    /// Unknown variables are left untouched.
    #[must_use]
    pub fn resolve_url(&self, ctx: &WidgetContext<'_>) -> String {
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in &self.data {
            if let Some(s) = data_value_to_string(v) {
                vars.insert(format!("${k}"), s);
            }
        }
        // Built-in variables take precedence over `data` keys.
        for (k, v) in [
            ("$matrix_user_id", ctx.user_id),
            ("$matrix_room_id", ctx.room_id),
            ("$matrix_display_name", ctx.display_name),
            ("$matrix_avatar_url", ctx.avatar_url),
            ("$matrix_device_id", ctx.device_id),
            ("$org.matrix.msc2873.client_id", ctx.client_id),
            ("$org.matrix.msc3819.matrix_device_id", ctx.device_id),
        ] {
            vars.insert(k.to_owned(), v.to_owned());
        }

        let url = &self.url;
        let mut out = String::with_capacity(url.len());
        let mut i = 0;
        while i < url.len() {
            if url.as_bytes()[i] == b'$' {
                // Longest matching variable name wins.
                let rest = &url[i..];
                let best = vars
                    .keys()
                    .filter(|k| rest.starts_with(k.as_str()))
                    .max_by_key(|k| k.len());
                if let Some(k) = best {
                    out.push_str(&percent_encode(&vars[k]));
                    i += k.len();
                    continue;
                }
            }
            let Some(ch) = url[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ctx() -> WidgetContext<'static> {
        WidgetContext {
            user_id: "@a:b.org",
            room_id: "!r:b.org",
            display_name: "Al Ice",
            avatar_url: "mxc://b.org/x",
            device_id: "DEV",
            client_id: "org.tunaos.mandelbrot",
        }
    }

    #[test]
    fn parses_fields() {
        let c = json!({"type":"m.custom","url":"https://w.example/?a=$x","name":"Pad",
            "waitForIframeLoad":true,"data":{"x":"1"},"creatorUserId":"@a:b.org"});
        let w = parse_widget("pad1", &c).unwrap();
        assert_eq!(w.id, "pad1");
        assert_eq!(w.kind, "m.custom");
        assert_eq!(w.name.as_deref(), Some("Pad"));
        assert!(w.wait_for_iframe_load);
        assert_eq!(w.data["x"], "1");
        assert_eq!(w.creator_user_id.as_deref(), Some("@a:b.org"));
    }

    #[test]
    fn defaults_and_invalid() {
        let w = parse_widget("w", &json!({"url":"https://x"})).unwrap();
        assert!(w.wait_for_iframe_load);
        assert!(w.data.is_empty());
        let w = parse_widget("w", &json!({"url":"https://x","waitForIframeLoad":false})).unwrap();
        assert!(!w.wait_for_iframe_load);
        assert!(parse_widget("w", &json!({"type":"m.custom"})).is_none());
        assert!(parse_widget("w", &json!("str")).is_none());
    }

    #[test]
    fn tombstone_is_ignored() {
        assert!(parse_widget("w", &json!({})).is_none());
    }

    #[test]
    fn state_replay_add_update_remove() {
        let a = json!({"url":"https://one"});
        let a2 = json!({"url":"https://two"});
        let b = json!({"url":"https://b"});
        let gone = json!({});
        let m = widgets_from_state([("a", &a), ("b", &b), ("a", &a2)]);
        assert_eq!(m["a"].url, "https://two");
        assert_eq!(m.len(), 2);
        let m = widgets_from_state([("a", &a), ("b", &b), ("a", &gone)]);
        assert_eq!(m.keys().collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn state_update_adds_replaces_and_removes_widget() {
        let mut widgets = BTreeMap::new();
        let initial = json!({"url":"https://one"});
        let updated = json!({"url":"https://two"});
        let tombstone = json!({});

        assert!(apply_widget_state_event(&mut widgets, "widget", &initial));
        assert_eq!(widgets["widget"].url, "https://one");
        assert!(apply_widget_state_event(&mut widgets, "widget", &updated));
        assert_eq!(widgets["widget"].url, "https://two");
        assert!(apply_widget_state_event(&mut widgets, "widget", &tombstone));
        assert!(widgets.is_empty());
        assert!(!apply_widget_state_event(
            &mut widgets,
            "widget",
            &tombstone
        ));
    }

    #[test]
    fn substitutes_variables() {
        let w = parse_widget(
            "w",
            &json!({"url":"https://w/?u=$matrix_user_id&r=$matrix_room_id&n=$matrix_display_name\
                &av=$matrix_avatar_url&d=$matrix_device_id&c=$org.matrix.msc2873.client_id&t=$topic&z=$unknown",
                "data":{"topic":"a b"}}),
        )
        .unwrap();
        assert_eq!(
            w.resolve_url(&ctx()),
            "https://w/?u=%40a%3Ab.org&r=%21r%3Ab.org&n=Al%20Ice&av=mxc%3A%2F%2Fb.org%2Fx\
             &d=DEV&c=org.tunaos.mandelbrot&t=a%20b&z=$unknown"
        );
    }

    #[test]
    fn builtin_beats_data() {
        let w = parse_widget(
            "w",
            &json!({"url":"https://w/$matrix_user_id","data":{"matrix_user_id":"evil"}}),
        )
        .unwrap();
        assert_eq!(w.resolve_url(&ctx()), "https://w/%40a%3Ab.org");
    }

    #[test]
    fn event_type_and_msc3819_alias() {
        assert_eq!(WIDGET_EVENT_TYPE, "im.vector.modular.widgets");
        let w = parse_widget(
            "w",
            &json!({"url":"https://w/?d=$org.matrix.msc3819.matrix_device_id"}),
        )
        .unwrap();
        assert_eq!(w.resolve_url(&ctx()), "https://w/?d=DEV");
    }

    fn widget(url: &str) -> Widget {
        parse_widget("w", &json!({ "url": url })).unwrap()
    }

    #[test]
    fn open_url_accepts_only_https_with_host() {
        let c = ctx();
        assert_eq!(
            widget("https://w.example/p?u=$matrix_user_id")
                .open_url(&c)
                .unwrap()
                .as_str(),
            "https://w.example/p?u=%40a%3Ab.org"
        );
        assert_eq!(
            widget("http://w.example/").open_url(&c),
            Err(WidgetUrlError::NotHttps)
        );
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
        ] {
            assert_eq!(widget(bad).open_url(&c), Err(WidgetUrlError::NotHttps));
        }
        assert_eq!(
            widget("not a url").open_url(&c),
            Err(WidgetUrlError::Invalid)
        );
        // Substitution can change the scheme: it is checked afterwards.
        let mut c2 = ctx();
        c2.display_name = "x";
        assert_eq!(
            widget("$matrix_display_name://w.example/").open_url(&c2),
            Err(WidgetUrlError::NotHttps)
        );
    }

    fn opened(url: &str) -> OpenedWidget {
        let widget = widget(url);
        let url = widget.open_url(&ctx()).unwrap();
        OpenedWidget { widget, url }
    }

    #[test]
    fn opened_widget_update_cases() {
        let c = ctx();
        let initial = opened("https://w.example/a");

        let mut w = initial.clone();
        assert_eq!(
            w.update(Some(widget("https://w.example/a")), &c),
            WidgetWindowAction::Keep
        );
        assert_eq!(w, initial);

        let url = Url::parse("https://w.example/b").unwrap();
        assert_eq!(
            w.update(Some(widget("https://w.example/b")), &c),
            WidgetWindowAction::Reload(url.clone())
        );
        assert_eq!(w.url, url);

        for updated in [
            None,
            Some(widget("https://other.example/a")),
            Some(widget("http://w.example/a")),
            Some(widget("not a url")),
        ] {
            let mut w = initial.clone();
            assert_eq!(w.update(updated, &c), WidgetWindowAction::Close);
        }
    }

    #[test]
    fn profile_change_does_not_reload_opened_widget() {
        const URL: &str = "https://w.example/?n=$matrix_display_name";
        let mut w = opened(URL);
        let mut c = ctx();
        c.display_name = "Bob";

        // The widget itself did not change.
        assert_eq!(w.update(Some(widget(URL)), &c), WidgetWindowAction::Keep);
        // Now it does, and it is resolved with the current values.
        assert_eq!(
            w.update(Some(widget(&format!("{URL}&v=2"))), &c),
            WidgetWindowAction::Reload(Url::parse("https://w.example/?n=Bob&v=2").unwrap())
        );
    }

    #[test]
    fn opened_widget_follows_name_and_wait_for_load() {
        let mut w = opened("https://w.example/a");
        assert_eq!(w.widget.label(), "w");
        assert!(w.widget.wait_for_iframe_load);

        let updated = parse_widget(
            "w",
            &json!({"url":"https://w.example/a","name":"Pad","waitForIframeLoad":false}),
        );
        assert_eq!(w.update(updated, &ctx()), WidgetWindowAction::Keep);
        assert_eq!(w.widget.label(), "Pad");
        assert!(!w.widget.wait_for_iframe_load);

        let unnamed = parse_widget("w", &json!({"url":"https://w.example/a","name":""})).unwrap();
        assert_eq!(unnamed.label(), "w");
    }
}
