//! The event in a received calendar file (`.ics`, RFC 5545), for the card a
//! chat shows instead of a plain file row (#3285).
//!
//! The file comes from the sender, so it is read with limits and never
//! trusted: anything over [`MAX_ICS_SIZE`], not UTF-8, not a `VCALENDAR` or
//! without a `VEVENT` that has a readable start reads as nothing, and the
//! caller shows the file as any other.
//!
//! Only what the card shows is read: the first `VEVENT` outside a
//! `VTIMEZONE` and its alarms, with `SUMMARY`, `LOCATION`, `DTSTART` and
//! `DTEND` or `DURATION`. Times are written as UTC (`…Z`), as a wall time in
//! a named zone (`TZID=…`), as a bare date for an all-day event, or as a
//! wall time in no zone at all, which means the reader's own. A zone name
//! goes to `GLib`'s zone database first. A name it does not know (Exchange
//! writes Windows names such as "W. Europe Standard Time") falls back to the
//! `STANDARD` and `DAYLIGHT` blocks of the file's own `VTIMEZONE`.
//!
//! This follows Lifafa's reader (`lifafa/src/mail/invite`), cut down to a
//! preview. It uses `GLib` for time zones because `suite-common-core`'s `jiff`
//! has no system zone database enabled.

use gtk::glib;

/// The largest calendar file that is read. An invitation is a few KB; a
/// calendar export can be megabytes and is not an event to show in a chat.
pub(crate) const MAX_ICS_SIZE: usize = 256 * 1024;

/// The longest title or place that is kept, in characters.
const MAX_TEXT_CHARS: usize = 300;

const DAY: i64 = 86_400;

/// Whether a file with this type and name is a calendar file.
///
/// Senders often attach an `.ics` as `application/octet-stream`, so the name
/// counts as well as the type.
pub(crate) fn is_calendar_file(mimetype: Option<&str>, filename: &str) -> bool {
    mimetype
        .and_then(|mimetype| mimetype.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("text/calendar"))
        || filename.to_ascii_lowercase().ends_with(".ics")
}

/// Whether a file that the message says is `size` bytes long is small enough
/// to read. A message with no size is not: the download cannot be bounded, so
/// the file stays a normal file row.
pub(crate) fn within_size_cap(size: Option<u64>) -> bool {
    size.is_some_and(|size| size <= MAX_ICS_SIZE as u64)
}

/// The name to give the copy that is handed to the calendar app: `name`, with
/// `.ics` added when it does not end in it, so the app knows the type.
pub(crate) fn ics_file_name(name: &str) -> String {
    let name = name.trim_start_matches('.');
    if name.is_empty() || name.eq_ignore_ascii_case("ics") {
        "event.ics".to_owned()
    } else if name.to_ascii_lowercase().ends_with(".ics") {
        name.to_owned()
    } else {
        format!("{name}.ics")
    }
}

/// The event of a calendar file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalendarEvent {
    /// The title, empty if the file has none.
    pub(crate) summary: String,
    /// The place, empty if the file has none.
    pub(crate) location: String,
    /// The start, in unix seconds. For an all-day event, midnight UTC of the
    /// date, which is not an instant: it is shown as the date it names.
    start: i64,
    /// The end, in the same terms, for an event that has one. For an all-day
    /// event, midnight UTC of its last day.
    end: Option<i64>,
    all_day: bool,
}

impl CalendarEvent {
    /// Read the event of a calendar file.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        if data.len() > MAX_ICS_SIZE {
            return None;
        }
        let text = std::str::from_utf8(data).ok()?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
        let header = text.lines().next()?;
        if !header.trim().eq_ignore_ascii_case("BEGIN:VCALENDAR") {
            return None;
        }

        let (props, zones) = read_components(text);
        let props = props?;
        let start_stamp = props.start.as_ref()?;
        let all_day = start_stamp.date_only;
        let start = start_stamp.unix(&zones)?;

        let end = props
            .end
            .as_ref()
            .filter(|end| end.date_only == all_day)
            .and_then(|end| end.unix(&zones))
            .or_else(|| props.duration.and_then(|d| start.checked_add(d)));
        // An all-day end is the day after the last day.
        let end = if all_day {
            end.and_then(|end| end.checked_sub(DAY))
        } else {
            end
        };
        let end = end.filter(|end| *end > start);

        Some(Self {
            summary: plain(&props.summary),
            location: plain(&props.location),
            start,
            end,
            all_day,
        })
    }

    /// When the event is, in the local time zone.
    pub(crate) fn when(&self) -> String {
        self.when_in(&glib::TimeZone::local())
    }

    /// When the event is, as seen from the time zone `tz`.
    ///
    /// An all-day event is a date, not a moment, so it reads the same in
    /// every zone.
    pub(crate) fn when_in(&self, tz: &glib::TimeZone) -> String {
        let (Some(start), end) = (self.local(self.start, tz), self.end) else {
            return String::new();
        };
        let end = end.and_then(|end| self.local(end, tz));
        let format = |time: &glib::DateTime, pattern: &str| {
            time.format(pattern)
                .map_or_else(|_| String::new(), |text| text.to_string())
        };
        let same_day = |a: &glib::DateTime, b: &glib::DateTime| a.ymd() == b.ymd();

        if self.all_day {
            let first = format(&start, "%x");
            return match end {
                Some(end) if !same_day(&start, &end) => {
                    format!("{first} – {}", format(&end, "%x"))
                }
                _ => first,
            };
        }
        match end {
            Some(end) if same_day(&start, &end) => format!(
                "{} {} – {}",
                format(&start, "%x"),
                format(&start, "%R"),
                format(&end, "%R")
            ),
            Some(end) => format!(
                "{} {} – {} {}",
                format(&start, "%x"),
                format(&start, "%R"),
                format(&end, "%x"),
                format(&end, "%R")
            ),
            None => format!("{} {}", format(&start, "%x"), format(&start, "%R")),
        }
    }

    /// `unix` as a reading of the clock in `tz`, or as the date it names.
    fn local(&self, unix: i64, tz: &glib::TimeZone) -> Option<glib::DateTime> {
        let utc = glib::DateTime::from_unix_utc(unix).ok()?;
        if self.all_day {
            Some(utc)
        } else {
            utc.to_timezone(tz).ok()
        }
    }
}

/// Text from the file, as one line that is safe to show: no control or
/// text-direction characters, no runs of space, and not very long.
fn plain(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| match c {
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let line = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_TEXT_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(MAX_TEXT_CHARS - 1).collect();
    cut.push('…');
    cut
}

// ---------------------------------------------------------------------------
// Components
// ---------------------------------------------------------------------------

/// The fields of a `VEVENT` as read, the dates still unresolved because a
/// `TZID` may name a zone that the file defines further down.
#[derive(Debug, Default)]
struct EventProps {
    summary: String,
    location: String,
    start: Option<Stamp>,
    end: Option<Stamp>,
    duration: Option<i64>,
}

impl EventProps {
    fn take(&mut self, line: &Line) {
        match line.name.to_ascii_uppercase().as_str() {
            "SUMMARY" => self.summary = line.text(),
            "LOCATION" => self.location = line.text(),
            "DTSTART" => self.start = Stamp::read(line),
            "DTEND" => self.end = Stamp::read(line),
            "DURATION" => self.duration = duration_seconds(line.raw.trim()),
            _ => {}
        }
    }
}

/// Read the first event and the time zones the file defines.
fn read_components(text: &str) -> (Option<EventProps>, Vec<ZoneSpec>) {
    let mut zones = Vec::new();
    let mut event: Option<EventProps> = None;
    let mut current: Option<EventProps> = None;
    let mut zone: Option<ZoneSpec> = None;
    let mut observance: Option<Observance> = None;
    // The components around the line being read, innermost last.
    let mut stack: Vec<String> = Vec::new();

    for line in unfold(text) {
        let name = line.name.to_ascii_uppercase();
        match name.as_str() {
            "BEGIN" => {
                let component = line.raw.trim().to_ascii_uppercase();
                match component.as_str() {
                    "VEVENT"
                        if event.is_none()
                            && current.is_none()
                            && !stack.iter().any(|c| c == "VTIMEZONE") =>
                    {
                        current = Some(EventProps::default());
                    }
                    "VTIMEZONE" => zone = Some(ZoneSpec::default()),
                    "STANDARD" | "DAYLIGHT" if zone.is_some() => {
                        observance = Some(Observance::default());
                    }
                    _ => {}
                }
                stack.push(component);
            }
            "END" => {
                let component = line.raw.trim().to_ascii_uppercase();
                if stack.last() != Some(&component) {
                    continue;
                }
                stack.pop();
                match component.as_str() {
                    "VEVENT" => event = event.or_else(|| current.take()),
                    "VTIMEZONE" => zones.extend(zone.take()),
                    "STANDARD" | "DAYLIGHT" => {
                        if let (Some(o), Some(z)) = (observance.take(), zone.as_mut()) {
                            z.observances.push(o);
                        }
                    }
                    _ => {}
                }
            }
            // An alarm's own fields (its DESCRIPTION, its TRIGGER) are not the
            // event's, so only the innermost component takes a line.
            _ => match stack.last().map(String::as_str) {
                Some("VEVENT") => {
                    if let Some(props) = current.as_mut() {
                        props.take(&line);
                    }
                }
                Some("STANDARD" | "DAYLIGHT") => {
                    if let Some(o) = observance.as_mut() {
                        o.take(&line);
                    }
                }
                Some("VTIMEZONE") if name == "TZID" => {
                    if let Some(z) = zone.as_mut() {
                        z.id = line.text();
                    }
                }
                _ => {}
            },
        }
    }

    (event, zones)
}

// ---------------------------------------------------------------------------
// Content lines
// ---------------------------------------------------------------------------

/// One unfolded content line: `NAME;PARAM=VALUE:value`.
#[derive(Debug)]
struct Line {
    name: String,
    params: Vec<(String, String)>,
    /// The value as written.
    raw: String,
}

impl Line {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The value as TEXT, with its escapes undone (RFC 5545 3.3.11).
    fn text(&self) -> String {
        let mut out = String::with_capacity(self.raw.len());
        let mut chars = self.raw.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        }
        out
    }
}

/// Split a document into content lines, joining the continuations: a line
/// that starts with a space or a tab continues the one before it, and that
/// first character is not part of the value.
fn unfold(text: &str) -> Vec<Line> {
    let mut joined: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        match (line.strip_prefix([' ', '\t']), joined.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            (Some(rest), None) => joined.push(rest.to_owned()),
            (None, _) => joined.push(line.to_owned()),
        }
    }
    joined.iter().filter_map(|line| split_line(line)).collect()
}

/// Read one content line. The name and its parameters end at the first colon
/// outside a quoted parameter value: `TZID="Europe/Paris"` and
/// `mailto:someone@example.org` both have colons that a plain split breaks on.
fn split_line(line: &str) -> Option<Line> {
    if line.trim().is_empty() {
        return None;
    }
    let mut quoted = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let (head, value) = match colon {
        Some(i) => (&line[..i], &line[i + 1..]),
        None => (line, ""),
    };
    let mut parts = split_unquoted(head, ';').into_iter();
    let name = parts.next()?.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    let params = parts
        .filter_map(|part| {
            let (k, v) = part.split_once('=')?;
            let v = v.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(v);
            Some((k.trim().to_owned(), v.to_owned()))
        })
        .collect();
    Some(Line {
        name,
        params,
        raw: value.to_owned(),
    })
}

/// Split on a separator that is outside double quotes.
fn split_unquoted(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == separator && !quoted {
            parts.push(&text[start..i]);
            start = i + c.len_utf8();
        }
    }
    parts.push(&text[start..]);
    parts
}

// ---------------------------------------------------------------------------
// Times
// ---------------------------------------------------------------------------

/// A date-time as written, before the zone it names has been found.
#[derive(Debug)]
struct Stamp {
    y: i32,
    mo: i32,
    d: i32,
    h: i32,
    mi: i32,
    s: i32,
    /// `…Z`: the value is UTC.
    utc: bool,
    /// A bare date: an all-day event, with no time of day.
    date_only: bool,
    /// The `TZID` parameter, empty for a floating time.
    tzid: String,
}

impl Stamp {
    fn read(line: &Line) -> Option<Self> {
        let mut stamp = Self::parse(&line.raw)?;
        line.param("TZID")
            .unwrap_or_default()
            .trim()
            .clone_into(&mut stamp.tzid);
        Some(stamp)
    }

    /// `20261102`, `20261102T090000` or `20261102T080000Z`.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (body, utc) = match text.strip_suffix(['Z', 'z']) {
            Some(body) => (body, true),
            None => (text, false),
        };
        let (date, time) = match body.split_once(['T', 't']) {
            Some((date, time)) => (date, Some(time)),
            None => (body, None),
        };
        let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
        // Digits only, so the slices below are on character boundaries.
        let num = |s: &str, a: usize, b: usize| s[a..b].parse::<i32>().ok();
        if !digits(date, 8) {
            return None;
        }
        let (h, mi, s) = match time {
            None => (0, 0, 0),
            Some(time) if digits(time, 6) => (num(time, 0, 2)?, num(time, 2, 4)?, num(time, 4, 6)?),
            Some(_) => return None,
        };
        Some(Self {
            y: num(date, 0, 4)?,
            mo: num(date, 4, 6)?,
            d: num(date, 6, 8)?,
            h,
            mi,
            s,
            utc: utc && time.is_some(),
            date_only: time.is_none(),
            tzid: String::new(),
        })
    }

    /// The moment this stands for, in unix seconds. A date is read as UTC
    /// midnight, which is how the event keeps its date in every zone.
    fn unix(&self, zones: &[ZoneSpec]) -> Option<i64> {
        let tz = if self.utc || self.date_only {
            glib::TimeZone::utc()
        } else if self.tzid.is_empty() {
            // A floating time means the same clock reading wherever you are.
            glib::TimeZone::local()
        } else {
            self.zone(zones)?
        };
        glib::DateTime::new(
            &tz,
            self.y,
            self.mo,
            self.d,
            self.h,
            self.mi,
            f64::from(self.s),
        )
        .ok()
        .map(|time| time.to_unix())
    }

    /// The zone this names: the system's database first, then the
    /// `VTIMEZONE` that the file carries.
    fn zone(&self, zones: &[ZoneSpec]) -> Option<glib::TimeZone> {
        if is_plausible_zone_name(&self.tzid)
            && let Some(tz) = glib::TimeZone::from_identifier(Some(&self.tzid))
        {
            return Some(tz);
        }
        let spec = zones
            .iter()
            .find(|zone| zone.id.eq_ignore_ascii_case(&self.tzid))?;
        let offset = spec.offset_at(self)?;
        let (sign, minutes) = if offset < 0 {
            ('-', -offset / 60)
        } else {
            ('+', offset / 60)
        };
        glib::TimeZone::from_identifier(Some(&format!(
            "{sign}{:02}:{:02}",
            minutes / 60,
            minutes % 60
        )))
    }
}

/// Whether `name` can be a zone name (`Europe/Paris`, `Etc/GMT+1`, `UTC`) and
/// not a path out of the zone database. `GLib` looks the name up as a file.
fn is_plausible_zone_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains("..")
        && !name.starts_with('/')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
}

/// `PT1H30M`, `P1D`, `P2W`: a length of time, in seconds.
fn duration_seconds(text: &str) -> Option<i64> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total: i64 = 0;
    let mut number = String::new();
    for c in rest.chars() {
        match c {
            'T' => {}
            c if c.is_ascii_digit() => number.push(c),
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                let unit = match unit {
                    'W' => 604_800,
                    'D' => 86_400,
                    'H' => 3_600,
                    'M' => 60,
                    'S' => 1,
                    _ => return None,
                };
                total = total.checked_add(n.checked_mul(unit)?)?;
            }
        }
    }
    if !number.is_empty() {
        return None;
    }
    Some(sign * total)
}

// ---------------------------------------------------------------------------
// Time zones defined by the file
// ---------------------------------------------------------------------------

/// A zone that the file defines itself.
#[derive(Debug, Default)]
struct ZoneSpec {
    id: String,
    observances: Vec<Observance>,
}

/// One `STANDARD` or `DAYLIGHT` block: the offset it puts the clock on and,
/// through its yearly rule, the day it starts.
#[derive(Debug, Default)]
struct Observance {
    /// Seconds east of UTC once this is in force.
    offset_to: i32,
    /// Month and day of its `DTSTART`.
    start_month: i32,
    start_day: i32,
    /// `BYMONTH` of its rule, 0 when there is none. A rule wins over
    /// `DTSTART` whichever of the two comes first in the file.
    rule_month: i32,
    /// `BYMONTHDAY` of its rule, 0 when there is none.
    month_day: i32,
    /// `BYDAY=-1SU`: the weekday (Monday 1 to Sunday 7, 0 for no rule) and
    /// which one of the month (1 to 5 from the start, -1 to -5 from the end).
    weekday: i32,
    ordinal: i32,
    /// Wall time it changes at, in seconds past midnight.
    at: i32,
}

impl Observance {
    fn take(&mut self, line: &Line) {
        match line.name.to_ascii_uppercase().as_str() {
            "TZOFFSETTO" => self.offset_to = utc_offset(line.raw.trim()).unwrap_or_default(),
            "DTSTART" => {
                if let Some(s) = Stamp::parse(&line.raw) {
                    self.start_month = s.mo;
                    self.start_day = s.d;
                    self.at = s.h * 3600 + s.mi * 60 + s.s;
                }
            }
            "RRULE" => {
                for part in line.raw.split(';') {
                    let Some((key, value)) = part.split_once('=') else {
                        continue;
                    };
                    let value = value.trim().to_ascii_uppercase();
                    match key.trim().to_ascii_uppercase().as_str() {
                        "BYMONTH" => self.rule_month = value.parse().unwrap_or(0),
                        "BYMONTHDAY" => self.month_day = value.parse().unwrap_or(0),
                        "BYDAY" if value.is_ascii() && value.len() >= 2 => {
                            let (number, day) = value.split_at(value.len() - 2);
                            // A month has at most five of a weekday. Anything
                            // else (a list, a huge number) is not a rule.
                            let ordinal = if number.is_empty() {
                                Some(1)
                            } else {
                                number.parse::<i32>().ok()
                            };
                            self.ordinal = ordinal
                                .filter(|n| (-5..=5).contains(n) && *n != 0)
                                .unwrap_or(0);
                            self.weekday = match day {
                                "MO" => 1,
                                "TU" => 2,
                                "WE" => 3,
                                "TH" => 4,
                                "FR" => 5,
                                "SA" => 6,
                                "SU" => 7,
                                _ => 0,
                            };
                            if self.ordinal == 0 {
                                self.weekday = 0;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// The month this observance begins in.
    fn month(&self) -> i32 {
        if self.rule_month > 0 {
            self.rule_month
        } else {
            self.start_month
        }
    }

    /// The day of the month this observance begins in a given year.
    ///
    /// A weekday rule comes first, then `BYMONTHDAY`, then the day of
    /// `DTSTART`.
    fn day_in(&self, year: i32) -> Option<i32> {
        if self.weekday == 0 || self.ordinal == 0 {
            return [self.month_day, self.start_day]
                .into_iter()
                .find(|day| *day > 0);
        }
        let month = self.month();
        let last = days_in_month(year, month);
        let matches = |day: &i32| weekday_of(year, month, *day) == self.weekday;
        let n = usize::try_from(self.ordinal.unsigned_abs().max(1) - 1).ok()?;
        if self.ordinal < 0 {
            // Counting back from the end of the month.
            (1..=last).rev().filter(matches).nth(n)
        } else {
            (1..=last).filter(matches).nth(n)
        }
    }
}

impl ZoneSpec {
    /// Which of this zone's offsets is in force at a wall-clock reading.
    ///
    /// The changeovers are written in the zone's own wall time, like the
    /// event, so the two compare without a conversion. A zone with one
    /// observance (no daylight saving) answers with it.
    fn offset_at(&self, when: &Stamp) -> Option<i32> {
        if self.observances.len() == 1 {
            return Some(self.observances[0].offset_to);
        }
        let key = |month: i32, day: i32, at: i32| {
            i64::from(month) * 100_000_000 + i64::from(day) * 100_000 + i64::from(at)
        };
        let reading = key(when.mo, when.d, when.h * 3600 + when.mi * 60 + when.s);
        // Before the year's first changeover, the one in force is the year's
        // last: the northern hemisphere changes in spring and autumn, the
        // southern in the other order, and wrapping round handles both.
        let mut changes: Vec<(i64, i32)> = self
            .observances
            .iter()
            .filter_map(|o| Some((key(o.month(), o.day_in(when.y)?, o.at), o.offset_to)))
            .collect();
        if changes.is_empty() {
            return self.observances.first().map(|o| o.offset_to);
        }
        changes.sort_by_key(|(key, _)| *key);
        changes
            .iter()
            .rev()
            .find(|(key, _)| *key <= reading)
            .or_else(|| changes.last())
            .map(|(_, offset)| *offset)
    }
}

/// `+0100`, `-043000`: seconds east of UTC.
fn utc_offset(text: &str) -> Option<i32> {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    if rest.len() < 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = rest.get(0..2)?.parse().ok()?;
    let m: i32 = rest.get(2..4)?.parse().ok()?;
    let s: i32 = rest.get(4..6).and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(sign * (h * 3600 + m * 60 + s))
}

fn days_in_month(year: i32, month: i32) -> i32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    }
}

/// ISO weekday, Monday 1 to Sunday 7.
fn weekday_of(year: i32, month: i32, day: i32) -> i32 {
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let year = if month < 3 { year - 1 } else { year };
    let index = usize::try_from(month.clamp(1, 12) - 1).unwrap_or_default();
    let weekday = (year + year / 4 - year / 100 + year / 400 + OFFSETS[index] + day).rem_euclid(7);
    if weekday == 0 { 7 } else { weekday }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-02 08:00 UTC.
    const NOV_2_0800Z: i64 = 1_793_606_400;

    fn calendar(body: &str) -> String {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}END:VCALENDAR\r\n")
    }

    fn ics_event(properties: &str) -> String {
        calendar(&format!(
            "BEGIN:VEVENT\r\nUID:u\r\n{properties}END:VEVENT\r\n"
        ))
    }

    fn parse(ics: &str) -> Option<CalendarEvent> {
        CalendarEvent::parse(ics.as_bytes())
    }

    fn zone(identifier: &str) -> glib::TimeZone {
        glib::TimeZone::from_identifier(Some(identifier)).expect("a fixed offset")
    }

    /// Exchange's way: a Windows zone name and the `VTIMEZONE` that defines it.
    const WINDOWS_ZONE: &str = "BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n\
        BEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETTO:+0100\r\n\
        RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n\
        BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETTO:+0200\r\n\
        RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\n\
        END:VTIMEZONE\r\n";

    #[test]
    fn calendar_files_are_found_by_type_or_name() {
        assert!(is_calendar_file(Some("text/calendar"), "invite"));
        assert!(is_calendar_file(
            Some("Text/Calendar; charset=utf-8; method=REQUEST"),
            "invite"
        ));
        assert!(is_calendar_file(Some("application/octet-stream"), "a.ics"));
        assert!(is_calendar_file(None, "MEETING.ICS"));
        assert!(!is_calendar_file(Some("text/plain"), "notes.txt"));
        assert!(!is_calendar_file(None, "ics"));
        assert!(!is_calendar_file(Some("text/calendars"), "a.ics.zip"));
    }

    #[test]
    fn the_copy_for_the_calendar_app_is_named_ics() {
        assert_eq!(ics_file_name("meeting.ics"), "meeting.ics");
        assert_eq!(ics_file_name("MEETING.ICS"), "MEETING.ICS");
        assert_eq!(ics_file_name("invite"), "invite.ics");
        assert_eq!(ics_file_name("invite.txt"), "invite.txt.ics");
        assert_eq!(ics_file_name(""), "event.ics");
        assert_eq!(ics_file_name(".ics"), "event.ics");
    }

    #[test]
    fn the_size_cap_is_checked_before_a_download() {
        // A message with no size cannot be checked, so it is not read.
        assert!(!within_size_cap(None));
        assert!(within_size_cap(Some(0)));
        assert!(within_size_cap(Some(MAX_ICS_SIZE as u64)));
        assert!(!within_size_cap(Some(MAX_ICS_SIZE as u64 + 1)));
        assert!(!within_size_cap(Some(u64::MAX)));
    }

    #[test]
    fn a_utc_event_reads_title_place_and_time() {
        let ics = ics_event(
            "SUMMARY:Planning\\, round 2\r\nLOCATION:Room B\\; 2nd floor\r\n\
             DTSTART:20261102T080000Z\r\nDTEND:20261102T093000Z\r\n",
        );
        let event = parse(&ics).expect("an event");
        assert_eq!(event.summary, "Planning, round 2");
        assert_eq!(event.location, "Room B; 2nd floor");
        assert_eq!(event.start, NOV_2_0800Z);
        assert_eq!(event.end, Some(NOV_2_0800Z + 5400));
        assert!(!event.all_day);
    }

    #[test]
    fn the_time_is_shown_in_the_zone_asked_for() {
        let event = parse(&ics_event(
            "SUMMARY:x\r\nDTSTART:20261102T080000Z\r\nDTEND:20261102T093000Z\r\n",
        ))
        .unwrap();
        let paris = event.local(event.start, &zone("+01:00")).unwrap();
        assert_eq!((paris.hour(), paris.minute()), (9, 0));
        let tokyo = event.local(event.start, &zone("+09:00")).unwrap();
        assert_eq!((tokyo.day_of_month(), tokyo.hour()), (2, 17));
        // Past midnight there, so the date moves with it.
        let auckland = event.local(event.start, &zone("+13:00")).unwrap();
        assert_eq!((auckland.day_of_month(), auckland.hour()), (2, 21));
        let kiritimati = event.local(event.start, &zone("+14:00")).unwrap();
        assert_eq!((kiritimati.day_of_month(), kiritimati.hour()), (2, 22));

        let label = event.when_in(&zone("+02:00"));
        assert!(label.contains("10:00 – 11:30"), "{label}");
        let label = event.when_in(&zone("+14:00"));
        assert!(label.contains("22:00 – 23:30"), "{label}");
    }

    #[test]
    fn an_event_over_midnight_shows_both_dates() {
        let event = parse(&ics_event(
            "DTSTART:20261102T220000Z\r\nDTEND:20261103T010000Z\r\n",
        ))
        .unwrap();
        let label = event.when_in(&zone("+00:00"));
        assert!(label.contains("22:00 – "), "{label}");
        assert!(label.ends_with("01:00"), "{label}");
        // The end carries its own date, so there are two dates in the text.
        let same_day = parse(&ics_event(
            "DTSTART:20261102T220000Z\r\nDTEND:20261102T230000Z\r\n",
        ))
        .unwrap()
        .when_in(&zone("+00:00"));
        assert!(label.len() > same_day.len(), "{label} / {same_day}");
    }

    #[test]
    fn a_named_zone_uses_the_files_own_definition() {
        let winter = parse(&calendar(&format!(
            "{WINDOWS_ZONE}BEGIN:VEVENT\r\nUID:u\r\nSUMMARY:Sync\r\n\
             DTSTART;TZID=\"W. Europe Standard Time\":20261102T090000\r\n\
             DTEND;TZID=\"W. Europe Standard Time\":20261102T100000\r\n\
             END:VEVENT\r\n"
        )))
        .expect("an event");
        // 09:00 in Paris in November is 08:00 UTC.
        assert_eq!(winter.start, NOV_2_0800Z);
        assert_eq!(winter.end, Some(NOV_2_0800Z + 3600));

        // In July the zone is an hour further east.
        let summer = parse(&calendar(&format!(
            "{WINDOWS_ZONE}BEGIN:VEVENT\r\nUID:u\r\n\
             DTSTART;TZID=\"W. Europe Standard Time\":20260702T090000\r\n\
             END:VEVENT\r\n"
        )))
        .expect("an event");
        let utc = glib::DateTime::from_unix_utc(summer.start).unwrap();
        assert_eq!(utc.hour(), 7);
    }

    #[test]
    fn a_zone_the_file_does_not_define_makes_no_event() {
        let ics = ics_event("DTSTART;TZID=Nowhere/Land:20261102T090000\r\n");
        assert!(parse(&ics).is_none());
        // A zone name that is a path is never looked up.
        let ics = ics_event("DTSTART;TZID=\"../../etc/passwd\":20261102T090000\r\n");
        assert!(parse(&ics).is_none());
        for path in [
            ":/etc/localtime",
            ":/usr/share/zoneinfo/Europe/Paris",
            ":/etc/hostname",
        ] {
            let ics = ics_event(&format!("DTSTART;TZID=\"{path}\":20261102T090000\r\n"));
            assert!(parse(&ics).is_none(), "{path}");
        }
    }

    #[test]
    fn a_zone_with_one_observance_is_a_fixed_offset() {
        let ics = calendar(
            "BEGIN:VTIMEZONE\r\nTZID:Custom\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
             TZOFFSETTO:-0500\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
             BEGIN:VEVENT\r\nDTSTART;TZID=Custom:20261102T030000\r\nEND:VEVENT\r\n",
        );
        assert_eq!(parse(&ics).unwrap().start, NOV_2_0800Z);
    }

    #[test]
    fn a_floating_time_is_a_reading_of_the_local_clock() {
        let event = parse(&ics_event("DTSTART:20261102T090000\r\n")).unwrap();
        let local = glib::DateTime::from_unix_local(event.start).unwrap();
        assert_eq!((local.hour(), local.minute()), (9, 0));
    }

    #[test]
    fn a_duration_gives_the_end() {
        let event = parse(&ics_event(
            "DTSTART:20261102T080000Z\r\nDURATION:PT1H30M\r\n",
        ))
        .unwrap();
        assert_eq!(event.end, Some(NOV_2_0800Z + 5400));
        let event = parse(&ics_event(
            "DTSTART:20261102T080000Z\r\nDURATION:P1DT2H\r\n",
        ))
        .unwrap();
        assert_eq!(event.end, Some(NOV_2_0800Z + 93_600));
        // A duration that is not one leaves an event with no end.
        let event = parse(&ics_event("DTSTART:20261102T080000Z\r\nDURATION:soon\r\n")).unwrap();
        assert_eq!(event.end, None);
    }

    #[test]
    fn an_end_before_the_start_is_dropped() {
        let event = parse(&ics_event(
            "DTSTART:20261102T080000Z\r\nDTEND:20261102T070000Z\r\n",
        ))
        .unwrap();
        assert_eq!(event.end, None);
    }

    #[test]
    fn an_all_day_event_keeps_its_date_in_every_zone() {
        let ics = ics_event(
            "SUMMARY:Holiday\r\nDTSTART;VALUE=DATE:20261102\r\nDTEND;VALUE=DATE:20261103\r\n",
        );
        let event = parse(&ics).unwrap();
        assert!(event.all_day);
        // One day: its end is the day after, so there is no end to show.
        assert_eq!(event.end, None);
        for offset in ["-11:00", "+00:00", "+14:00"] {
            let date = event.local(event.start, &zone(offset)).unwrap();
            assert_eq!(date.ymd(), (2026, 11, 2), "{offset}");
        }
        assert_eq!(
            event.when_in(&zone("-11:00")),
            event.when_in(&zone("+14:00"))
        );
        assert!(!event.when_in(&zone("+14:00")).contains(':'));
    }

    #[test]
    fn a_several_day_event_shows_its_last_day() {
        let ics = ics_event("DTSTART;VALUE=DATE:20261102\r\nDTEND;VALUE=DATE:20261105\r\n");
        let event = parse(&ics).unwrap();
        let last = event.local(event.end.unwrap(), &zone("-11:00")).unwrap();
        assert_eq!(last.ymd(), (2026, 11, 4));
        assert_eq!(event.when_in(&zone("+00:00")).matches(" – ").count(), 1);

        let ics = ics_event("DTSTART;VALUE=DATE:20261102\r\nDURATION:P3D\r\n");
        assert_eq!(parse(&ics).unwrap().end, event.end);
    }

    #[test]
    fn folded_lines_and_a_bom_are_read() {
        let ics = format!(
            "\u{feff}\n  {}",
            ics_event("SUMMARY:A rather lo\r\n ng name\r\nDTSTART:20261102T080000Z\r\n")
        );
        assert_eq!(parse(&ics).unwrap().summary, "A rather long name");
    }

    #[test]
    fn an_alarm_and_a_zone_are_not_the_event() {
        let ics = calendar(&format!(
            "{WINDOWS_ZONE}BEGIN:VEVENT\r\nSUMMARY:Real\r\nDTSTART:20261102T080000Z\r\n\
             BEGIN:VALARM\r\nSUMMARY:Alarm\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT15M\r\n\
             DTSTART:20200101T000000Z\r\nEND:VALARM\r\nLOCATION:Here\r\nEND:VEVENT\r\n\
             BEGIN:VEVENT\r\nSUMMARY:Second\r\nDTSTART:20270101T000000Z\r\nEND:VEVENT\r\n"
        ));
        let event = parse(&ics).unwrap();
        assert_eq!(event.summary, "Real");
        assert_eq!(event.location, "Here");
        assert_eq!(event.start, NOV_2_0800Z);
    }

    #[test]
    fn text_from_the_file_is_made_plain() {
        let ics = ics_event(
            "SUMMARY:  a\\nb\u{202e}c\u{7}d  \r\nLOCATION:\\,\\n\r\nDTSTART:20261102T080000Z\r\n",
        );
        let event = parse(&ics).unwrap();
        assert_eq!(event.summary, "a b c d");
        assert_eq!(event.location, ",");

        let long = format!(
            "SUMMARY:{}\r\nDTSTART:20261102T080000Z\r\n",
            "x".repeat(5000)
        );
        let summary = parse(&ics_event(&long)).unwrap().summary;
        assert_eq!(summary.chars().count(), MAX_TEXT_CHARS);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn a_missing_title_or_place_is_empty() {
        let event = parse(&ics_event("DTSTART:20261102T080000Z\r\n")).unwrap();
        assert_eq!((event.summary.as_str(), event.location.as_str()), ("", ""));
    }

    #[test]
    fn a_file_over_the_cap_is_not_read() {
        let valid = ics_event("SUMMARY:x\r\nDTSTART:20261102T080000Z\r\n");
        let pad = |len: usize| {
            let padding = len - valid.len() - "X-PAD:\r\n".len();
            valid.replace(
                "SUMMARY",
                &format!("X-PAD:{}\r\nSUMMARY", "p".repeat(padding)),
            )
        };
        let at_cap = pad(MAX_ICS_SIZE);
        assert_eq!(at_cap.len(), MAX_ICS_SIZE);
        assert!(parse(&at_cap).is_some());
        let over = pad(MAX_ICS_SIZE + 1);
        assert_eq!(over.len(), MAX_ICS_SIZE + 1);
        assert!(parse(&over).is_none());
    }

    #[test]
    fn a_file_that_is_not_an_event_is_not_read() {
        let start = "DTSTART:20261102T080000Z\r\n";
        // Not UTF-8.
        let mut bytes = ics_event(start).into_bytes();
        bytes.splice(0..0, *b"\xff\xfe");
        assert!(CalendarEvent::parse(&bytes).is_none());
        let mut bytes =
            ics_event("SUMMARY:\u{e9}\u{e9}\r\nDTSTART:20261102T080000Z\r\n").into_bytes();
        let at = bytes.iter().position(|b| *b == 0xc3).unwrap();
        bytes[at] = 0xff;
        assert!(CalendarEvent::parse(&bytes).is_none());
        // Empty, or not a calendar.
        assert!(parse("").is_none());
        assert!(parse("hello").is_none());
        assert!(parse("BEGIN:VEVENT\r\nDTSTART:20261102T080000Z\r\nEND:VEVENT\r\n").is_none());
        // A calendar header that is not the first line.
        let late = format!("X:1\r\n{}", ics_event(start));
        assert!(parse(&late).is_none());
        // No event.
        assert!(parse(&calendar("BEGIN:VTODO\r\nSUMMARY:t\r\nEND:VTODO\r\n")).is_none());
        assert!(parse(&calendar("BEGIN:VFREEBUSY\r\nEND:VFREEBUSY\r\n")).is_none());
        assert!(parse(&calendar("")).is_none());
        // An event with no start, or one that cannot be read.
        assert!(parse(&ics_event("SUMMARY:x\r\n")).is_none());
        for bad in [
            "DTSTART:tomorrow",
            "DTSTART:2026110",
            "DTSTART:20261302T080000Z",
            "DTSTART:20261102T250000Z",
            "DTSTART:20261102T0800Z",
            "DTSTART:2026-11-02",
            "DTSTART:",
            "DTSTART:２０２６１１０２",
        ] {
            assert!(parse(&ics_event(&format!("{bad}\r\n"))).is_none(), "{bad}");
        }
        // The only event is inside a time zone.
        let ics = calendar(
            "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:VEVENT\r\nDTSTART:20261102T080000Z\r\n\
             END:VEVENT\r\nEND:VTIMEZONE\r\n",
        );
        assert!(parse(&ics).is_none());
    }

    #[test]
    fn the_start_of_a_zone_change_is_found() {
        // 25 October 2026 is the last Sunday of that month.
        let rule = Observance {
            rule_month: 10,
            ordinal: -1,
            weekday: 7,
            ..Observance::default()
        };
        assert_eq!(rule.day_in(2026), Some(25));
        // The second Sunday of March 2026 is the 8th, and the first is the 1st.
        let rule = Observance {
            rule_month: 3,
            ordinal: 2,
            weekday: 7,
            ..Observance::default()
        };
        assert_eq!(rule.day_in(2026), Some(8));
        assert_eq!(Observance { ordinal: 1, ..rule }.day_in(2026), Some(1));
        // The last Sunday of February in a leap year.
        let rule = Observance {
            rule_month: 2,
            ordinal: -1,
            weekday: 7,
            ..Observance::default()
        };
        assert_eq!(rule.day_in(2028), Some(27));
        assert_eq!(weekday_of(2026, 11, 2), 1);
        assert_eq!(weekday_of(2000, 1, 1), 6);
    }

    /// An event on 2 November 2026 in the zone `Custom`, which has two
    /// observances whose rules are given by the caller.
    fn two_observance_zone(standard: &str, daylight: &str) -> String {
        calendar(&format!(
            "BEGIN:VTIMEZONE\r\nTZID:Custom\r\n\
             BEGIN:STANDARD\r\n{standard}END:STANDARD\r\n\
             BEGIN:DAYLIGHT\r\n{daylight}END:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
             BEGIN:VEVENT\r\nDTSTART;TZID=Custom:20261102T090000\r\nEND:VEVENT\r\n"
        ))
    }

    #[test]
    fn a_hostile_weekday_rule_does_not_panic() {
        for number in [
            "-2147483648",
            "2147483647",
            "-6",
            "6",
            "0",
            "1,2",
            "--1",
            "+",
        ] {
            let ics = two_observance_zone(
                &format!(
                    "DTSTART:16010101T030000\r\nTZOFFSETTO:+0100\r\n\
                     RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY={number}SU\r\n"
                ),
                "DTSTART:16010101T020000\r\nTZOFFSETTO:+0200\r\n\
                 RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\n",
            );
            // No panic; the rule is ignored, so the zone has one changeover
            // and the event is read or dropped, never a crash.
            let _ = parse(&ics);
        }
        // An out of range ordinal is no rule at all.
        let rule = Observance {
            rule_month: 10,
            ordinal: 0,
            weekday: 7,
            ..Observance::default()
        };
        assert_eq!(rule.day_in(2026), None);
        let mut observance = Observance::default();
        for number in ["-2147483648", "-6", "6", "0"] {
            let line = split_line(&format!("RRULE:BYMONTH=10;BYDAY={number}SU")).unwrap();
            observance.take(&line);
            assert_eq!(observance.weekday, 0, "{number}");
            assert_eq!(observance.day_in(2026), None, "{number}");
        }
        let line = split_line("RRULE:BYMONTH=10;BYDAY=-5SU").unwrap();
        observance.take(&line);
        assert_eq!(observance.weekday, 7);
        // The extreme value must not panic when it reaches the lookup either.
        let rule = Observance {
            rule_month: 10,
            ordinal: i32::MIN,
            weekday: 7,
            ..Observance::default()
        };
        assert_eq!(rule.day_in(2026), None);
    }

    #[test]
    fn a_zone_rule_before_its_start_is_the_same_rule() {
        let rule_first = two_observance_zone(
            "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nDTSTART:16010101T030000\r\n\
             TZOFFSETTO:+0100\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nDTSTART:16010101T020000\r\n\
             TZOFFSETTO:+0200\r\n",
        );
        let start_first = two_observance_zone(
            "DTSTART:16010101T030000\r\nTZOFFSETTO:+0100\r\n\
             RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\n",
            "DTSTART:16010101T020000\r\nTZOFFSETTO:+0200\r\n\
             RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\n",
        );
        // November is after the October changeover: +01:00, so 08:00 UTC.
        assert_eq!(parse(&start_first).unwrap().start, NOV_2_0800Z);
        assert_eq!(parse(&rule_first).unwrap().start, NOV_2_0800Z);
        // The same for a July event, which is in daylight time.
        let summer = rule_first.replace("20261102T090000", "20260702T090000");
        let utc = glib::DateTime::from_unix_utc(parse(&summer).unwrap().start).unwrap();
        assert_eq!(utc.hour(), 7);

        // The rule's month and day also win over those of DTSTART.
        let mut observance = Observance::default();
        for text in [
            "RRULE:BYMONTH=10;BYDAY=-1SU",
            "DTSTART:16010101T030000",
            "TZOFFSETTO:+0100",
        ] {
            observance.take(&split_line(text).unwrap());
        }
        assert_eq!(observance.month(), 10);
        assert_eq!(observance.day_in(2026), Some(25));
    }

    #[test]
    fn offsets_and_durations_read() {
        assert_eq!(utc_offset("+0100"), Some(3600));
        assert_eq!(utc_offset("-043000"), Some(-16_200));
        assert_eq!(utc_offset("+1"), None);
        assert_eq!(utc_offset("+é100"), None);
        assert_eq!(duration_seconds("PT1H"), Some(3600));
        assert_eq!(duration_seconds("P2W"), Some(1_209_600));
        assert_eq!(duration_seconds("-PT15M"), Some(-900));
        assert_eq!(duration_seconds("PT15"), None);
        assert_eq!(duration_seconds("P99999999999999999999D"), None);
        assert_eq!(duration_seconds("P9999999999999999D"), None);
    }
}
