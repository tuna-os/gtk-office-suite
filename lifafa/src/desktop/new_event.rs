//! Pre-filled new-event requests handed to Lifafa from outside (#3284).
//! Fork-only code.
//!
//! Callers can launch Lifafa (or hand off to a running instance) via:
//! - `--new-event` with `--title`, `--start`, `--end`, `--description`, `--link`,
//!   `--location` (or `=value` forms),
//! - a `lifafa:new-event?...` URI, or
//! - the `new-event` `GApplication` action.
//!
//! Everything here only builds an unsaved [`Draft`]; the event editor presents
//! it and nothing is saved or sent until the user clicks Add.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};

use crate::calendar::edit::{Draft, Span};
use crate::encoding::percent;

/// A date or timestamp parsed from a new-event request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventTime {
    /// Whole day (`YYYY-MM-DD` or `YYYYMMDD`): becomes an all-day event when no
    /// time-of-day is given on either bound.
    Date(NaiveDate),
    /// Floating wall-clock date and time in the user's local time zone.
    Local(NaiveDateTime),
    /// Timestamp with an explicit UTC or numeric offset, converted to local
    /// wall-clock time when opening the editor.
    Instant(DateTime<FixedOffset>),
}

impl EventTime {
    fn format_iso(self) -> String {
        match self {
            EventTime::Date(d) => d.format("%Y-%m-%d").to_string(),
            EventTime::Local(dt) => dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
            EventTime::Instant(dt) => dt.to_rfc3339(),
        }
    }

    fn into_local_wall<Tz: TimeZone>(self, tz: &Tz, date_hour: u32) -> NaiveDateTime {
        match self {
            EventTime::Date(d) => d.and_hms_opt(date_hour.min(23), 0, 0).unwrap_or_default(),
            EventTime::Local(dt) => dt,
            EventTime::Instant(dt) => dt.with_timezone(tz).naive_local(),
        }
    }
}

/// An external request to open the event editor pre-filled.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NewEventRequest {
    pub(crate) title: String,
    pub(crate) start: Option<EventTime>,
    pub(crate) end: Option<EventTime>,
    pub(crate) description: String,
    pub(crate) link: String,
    pub(crate) location: String,
}

impl NewEventRequest {
    /// Parse a `lifafa:new-event?...` (or `lifafa://new-event?...` /
    /// `lifafa:///new-event?...`) URI. Returns `None` for any other scheme or
    /// action path.
    pub(crate) fn parse_uri(uri: &str) -> Option<Self> {
        let rest = uri.strip_prefix("lifafa:")?;
        let rest = rest.trim_start_matches('/');
        let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
        if action.trim_end_matches('/') != "new-event" {
            return None;
        }
        let mut req = Self::default();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, raw) = pair.split_once('=').unwrap_or((pair, ""));
            let v = percent::decode(raw, false);
            req.apply_field(&k.to_ascii_lowercase(), &v);
        }
        Some(req)
    }

    /// Parse the string parameter passed to the `new-event` application action.
    /// Empty opens a blank event editor; a `lifafa:` URI or `key=value` query
    /// pre-fills it; anything else is rejected.
    pub(crate) fn parse_action(param: &str) -> Option<Self> {
        let trimmed = param.trim();
        if trimmed.is_empty() {
            return Some(Self::default());
        }
        if trimmed.starts_with("lifafa:") {
            return Self::parse_uri(trimmed);
        }
        let query = trimmed.strip_prefix('?').unwrap_or(trimmed);
        if !query.contains('=') {
            return None;
        }
        Self::parse_uri(&format!("lifafa:new-event?{query}"))
    }

    /// Take `--new-event` and its field flags (`--title`, `--start`, `--end`,
    /// `--description`, `--link`, `--location`, with space or `=`) out of
    /// `args` before GTK sees them. Returns the remaining arguments untouched
    /// when `--new-event` is absent.
    pub(crate) fn strip_args(args: Vec<String>) -> (Vec<String>, Option<Self>) {
        let has_flag = args
            .iter()
            .skip(1)
            .any(|a| a == "--new-event" || a.starts_with("--new-event="));
        if !has_flag {
            return (args, None);
        }
        let mut req = Self::default();
        let mut keep = Vec::with_capacity(args.len());
        let mut it = args.into_iter().peekable();
        if let Some(prog) = it.next() {
            keep.push(prog);
        }
        while let Some(arg) = it.next() {
            if arg == "--new-event" {
                if let Some(next) = it.peek() {
                    if next.starts_with("lifafa:") {
                        if let Some(uri) = it.next() {
                            if let Some(parsed) = Self::parse_uri(&uri) {
                                req.merge_from(parsed);
                            }
                        }
                    }
                }
                continue;
            }
            if let Some(val) = arg.strip_prefix("--new-event=") {
                if let Some(parsed) = Self::parse_uri(val) {
                    req.merge_from(parsed);
                }
                continue;
            }
            if let Some((key, val)) = split_field_arg(&arg) {
                let value = match val {
                    Some(v) => v.to_string(),
                    None => it.next().unwrap_or_default(),
                };
                req.apply_field(key, &value);
                continue;
            }
            keep.push(arg);
        }
        (keep, Some(req))
    }

    /// Encode this request as a `lifafa:new-event?...` URI so a secondary
    /// instance can hand it to the primary over `GApplication::open`.
    pub(crate) fn to_uri(&self) -> String {
        let mut params = Vec::new();
        let mut push = |key: &str, val: &str| {
            if !val.is_empty() {
                params.push(format!("{key}={}", percent::encode(val)));
            }
        };
        push("title", &self.title);
        if let Some(start) = self.start {
            push("start", &start.format_iso());
        }
        if let Some(end) = self.end {
            push("end", &end.format_iso());
        }
        push("description", &self.description);
        push("link", &self.link);
        push("location", &self.location);
        if params.is_empty() {
            "lifafa:new-event".to_string()
        } else {
            format!("lifafa:new-event?{}", params.join("&"))
        }
    }

    /// Resolve `(start, end)` against `now` and `default_minutes`.
    pub(crate) fn to_span<Tz: TimeZone>(&self, now: DateTime<Tz>, default_minutes: u32) -> Span {
        let len = Duration::minutes(i64::from(default_minutes.max(1)));
        let tz = now.timezone();
        match (self.start, self.end) {
            (Some(EventTime::Date(first)), Some(EventTime::Date(last))) => Span::AllDay {
                first,
                last: last.max(first),
            },
            (Some(EventTime::Date(day)), None) | (None, Some(EventTime::Date(day))) => {
                Span::AllDay {
                    first: day,
                    last: day,
                }
            }
            (Some(s), Some(e)) => {
                let start = s.into_local_wall(&tz, 9);
                let end = e.into_local_wall(&tz, 10).max(start);
                Span::Timed {
                    start,
                    end,
                    tzid: None,
                }
            }
            (Some(s), None) => {
                let start = s.into_local_wall(&tz, 9);
                Span::Timed {
                    start,
                    end: start + len,
                    tzid: None,
                }
            }
            (None, Some(e)) => {
                let end = e.into_local_wall(&tz, 10);
                Span::Timed {
                    start: end - len,
                    end,
                    tzid: None,
                }
            }
            (None, None) => {
                let hour = (now.hour() + 1).min(23);
                let start = now
                    .date_naive()
                    .and_hms_opt(hour, 0, 0)
                    .unwrap_or_else(|| now.naive_local());
                Span::Timed {
                    start,
                    end: start + len,
                    tzid: None,
                }
            }
        }
    }

    /// Build an unsaved [`Draft`] for the event editor.
    pub(crate) fn to_draft<Tz: TimeZone>(
        &self,
        now: DateTime<Tz>,
        default_minutes: u32,
        default_alarm: Option<u32>,
    ) -> Draft {
        let span = self.to_span(now, default_minutes);
        let mut draft = Draft::new(span);
        draft.summary = self.title.clone();
        draft.location = self.location.clone();
        draft.description = self.description.clone();
        draft.url = self.link.clone();
        if let (Some(m), false) = (default_alarm, matches!(draft.span, Span::AllDay { .. })) {
            draft.alarms = vec![i64::from(m) * 60];
        }
        draft
    }

    fn apply_field(&mut self, key: &str, value: &str) {
        match key {
            "title" | "summary" => self.title = sanitize_single_line(value),
            "start" => {
                if let Some(t) = parse_time_field(value) {
                    self.start = Some(t);
                }
            }
            "end" => {
                if let Some(t) = parse_time_field(value) {
                    self.end = Some(t);
                }
            }
            "description" | "notes" => self.description = sanitize_multiline(value),
            "link" | "url" => self.link = sanitize_no_controls(value),
            "location" => self.location = sanitize_single_line(value),
            _ => {}
        }
    }

    fn merge_from(&mut self, other: Self) {
        if !other.title.is_empty() {
            self.title = other.title;
        }
        if other.start.is_some() {
            self.start = other.start;
        }
        if other.end.is_some() {
            self.end = other.end;
        }
        if !other.description.is_empty() {
            self.description = other.description;
        }
        if !other.link.is_empty() {
            self.link = other.link;
        }
        if !other.location.is_empty() {
            self.location = other.location;
        }
    }
}

fn split_field_arg(arg: &str) -> Option<(&'static str, Option<&str>)> {
    let rest = arg.strip_prefix("--")?;
    let (name, val) = match rest.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (rest, None),
    };
    let key = match name {
        "title" => "title",
        "start" => "start",
        "end" => "end",
        "description" => "description",
        "link" => "link",
        "location" => "location",
        _ => return None,
    };
    Some((key, val))
}

fn parse_time_field(raw: &str) -> Option<EventTime> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = parse_event_time(trimmed);
    if parsed.is_none() {
        tracing::warn!("new-event: ignoring unrecognized time {trimmed:?}");
    }
    parsed
}

/// Parse an ISO 8601 / RFC 3339 or iCalendar date or timestamp.
pub(crate) fn parse_event_time(raw: &str) -> Option<EventTime> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(EventTime::Instant(dt));
    }
    for fmt in ["%Y-%m-%dT%H:%M%:z", "%Y-%m-%d %H:%M%:z", "%Y%m%dT%H%M%S%z"] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Some(EventTime::Instant(dt));
        }
    }
    if let Some(stem) = s.strip_suffix(['Z', 'z']) {
        for fmt in [
            "%Y%m%dT%H%M%S",
            "%Y%m%dT%H%M",
            "%Y-%m-%dT%H:%M",
            "%Y-%m-%d %H:%M",
        ] {
            if let Ok(dt) = NaiveDateTime::parse_from_str(stem, fmt) {
                return Some(EventTime::Instant(
                    Utc.from_utc_datetime(&dt).fixed_offset(),
                ));
            }
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y%m%dT%H%M%S",
        "%Y%m%dT%H%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(EventTime::Local(dt));
        }
    }
    for fmt in ["%Y-%m-%d", "%Y%m%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return Some(EventTime::Date(d));
        }
    }
    None
}

fn sanitize_single_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\r' | '\n' | '\t') {
            out.push(' ');
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.trim().to_string()
}

fn sanitize_no_controls(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_multiline(s: &str) -> String {
    s.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifafa_uri_parses_new_event_fields_and_round_trips() {
        let uri = "lifafa:new-event?title=Team%20Sync&start=2026-12-30T14:00:00Z\
                   &end=2026-12-30T15:30:00%2B02:00&description=Agenda%3A%20Q1%0ALine%202\
                   &link=https%3A%2F%2Fmatrix.to%2F%23%2F%23suite%3Aexample.org\
                   &location=Room%204";
        let req = NewEventRequest::parse_uri(uri).expect("valid URI");
        assert_eq!(req.title, "Team Sync");
        assert_eq!(req.description, "Agenda: Q1\nLine 2");
        assert_eq!(req.link, "https://matrix.to/#/#suite:example.org");
        assert_eq!(req.location, "Room 4");
        assert!(matches!(req.start, Some(EventTime::Instant(_))));
        assert!(matches!(req.end, Some(EventTime::Instant(_))));

        // Re-encoding and parsing preserves every field, including # and & and newlines.
        let again = NewEventRequest::parse_uri(&req.to_uri()).expect("round-trip URI");
        assert_eq!(again, req);
    }

    #[test]
    fn lifafa_uri_accepts_gfile_slashes_and_rejects_other_schemes_or_actions() {
        for form in [
            "lifafa:new-event",
            "lifafa://new-event",
            "lifafa:///new-event",
            "lifafa:///new-event/?title=Standup",
        ] {
            assert!(NewEventRequest::parse_uri(form).is_some(), "{form}");
        }
        for rejected in [
            "",
            "mailto:a@example.org",
            "lifafa:open-message?id=1",
            "lifafa://other/new-event",
            "LIFAFA:new-event",
        ] {
            assert_eq!(NewEventRequest::parse_uri(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn cli_new_event_flags_are_stripped_and_parsed() {
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let (rest, req) = NewEventRequest::strip_args(args(&[
            "hylki",
            "--new-event",
            "--title",
            "Project Sync",
            "--start=2026-12-30T09:00",
            "--end",
            "2026-12-30T10:30",
            "--description",
            "Discuss roadmap",
            "--link=matrix:r/suite:example.org",
            "--location",
            "Matrix",
        ]));
        assert_eq!(rest, args(&["hylki"]));
        let req = req.expect("parsed --new-event");
        assert_eq!(req.title, "Project Sync");
        assert_eq!(req.description, "Discuss roadmap");
        assert_eq!(req.link, "matrix:r/suite:example.org");
        assert_eq!(req.location, "Matrix");
        assert_eq!(
            req.start,
            Some(EventTime::Local(
                NaiveDate::from_ymd_opt(2026, 12, 30)
                    .unwrap()
                    .and_hms_opt(9, 0, 0)
                    .unwrap()
            ))
        );
        assert_eq!(
            req.end,
            Some(EventTime::Local(
                NaiveDate::from_ymd_opt(2026, 12, 30)
                    .unwrap()
                    .and_hms_opt(10, 30, 0)
                    .unwrap()
            ))
        );

        // Without --new-event, args are left untouched.
        let untouched = args(&["hylki", "--title", "ignored", "a.eml"]);
        assert_eq!(
            NewEventRequest::strip_args(untouched.clone()),
            (untouched, None)
        );
    }

    #[test]
    fn bare_new_event_and_action_parameters_are_handled() {
        let args = vec!["hylki".to_string(), "--new-event".to_string()];
        let (rest, req) = NewEventRequest::strip_args(args);
        assert_eq!(rest, vec!["hylki".to_string()]);
        assert_eq!(req, Some(NewEventRequest::default()));

        assert_eq!(
            NewEventRequest::parse_action(""),
            Some(NewEventRequest::default())
        );
        assert_eq!(
            NewEventRequest::parse_action("title=Chat%20Call&link=matrix:r/a:b.org")
                .map(|r| (r.title, r.link)),
            Some(("Chat Call".to_string(), "matrix:r/a:b.org".to_string()))
        );
        assert_eq!(NewEventRequest::parse_action("not-a-query"), None);
    }

    #[test]
    fn draft_conversion_resolves_times_defaults_and_leaves_attendees_empty() {
        let tz = FixedOffset::east_opt(2 * 3600).unwrap();
        let now = tz.with_ymd_and_hms(2026, 12, 29, 10, 15, 0).unwrap();

        // No start/end -> next whole hour today for default_minutes.
        let bare = NewEventRequest {
            title: "Room Call".into(),
            link: "matrix:r/room:example.org".into(),
            ..Default::default()
        };
        let draft = bare.to_draft(now, 45, Some(15));
        assert_eq!(draft.summary, "Room Call");
        assert_eq!(draft.url, "matrix:r/room:example.org");
        assert!(draft.attendees.is_empty());
        assert_eq!(draft.alarms, vec![900]);
        assert_eq!(
            draft.span,
            Span::Timed {
                start: NaiveDate::from_ymd_opt(2026, 12, 29)
                    .unwrap()
                    .and_hms_opt(11, 0, 0)
                    .unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 12, 29)
                    .unwrap()
                    .and_hms_opt(11, 45, 0)
                    .unwrap(),
                tzid: None,
            }
        );

        // UTC start converts to local wall time (+02:00); missing end uses default_minutes.
        let timed =
            NewEventRequest::parse_uri("lifafa:new-event?title=Sync&start=2026-12-30T12:00:00Z")
                .unwrap();
        let draft = timed.to_draft(now, 60, None);
        assert_eq!(
            draft.span,
            Span::Timed {
                start: NaiveDate::from_ymd_opt(2026, 12, 30)
                    .unwrap()
                    .and_hms_opt(14, 0, 0)
                    .unwrap(),
                end: NaiveDate::from_ymd_opt(2026, 12, 30)
                    .unwrap()
                    .and_hms_opt(15, 0, 0)
                    .unwrap(),
                tzid: None,
            }
        );

        // Date-only bounds become an AllDay event with no default alarm.
        let allday =
            NewEventRequest::parse_uri("lifafa:new-event?start=2026-12-30&end=2026-12-31").unwrap();
        let draft = allday.to_draft(now, 60, Some(15));
        assert!(draft.alarms.is_empty());
        assert_eq!(
            draft.span,
            Span::AllDay {
                first: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
                last: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            }
        );
    }

    #[test]
    fn control_characters_are_stripped_from_url_and_title() {
        let req = NewEventRequest::parse_uri(
            "lifafa:new-event?title=A%0DB%0AC&link=https://example.org/%0AUID:evil",
        )
        .unwrap();
        assert_eq!(req.title, "A B C");
        assert_eq!(req.link, "https://example.org/UID:evil");
    }
}
