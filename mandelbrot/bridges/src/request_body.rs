//! Reading fields from the body of a request that the sign-in page sends, for
//! the `request_body` source of a cookie login.
//!
//! The body and its values hold the user's credentials: nothing here logs them
//! or keeps them.

use std::collections::BTreeMap;

use serde_json::Value;

/// The largest request body that is looked at, in bytes.
pub(crate) const MAX_REQUEST_BODY: usize = 64 * 1024;

/// The longest multipart boundary (RFC 2046).
const MAX_BOUNDARY: usize = 70;

/// The fields of `body`: the members of a JSON object that are strings,
/// numbers or booleans, or the fields of a URL-encoded or multipart form,
/// without its files. The first of several fields with one name wins.
///
/// `None` if the body is larger than [`MAX_REQUEST_BODY`], of another content
/// type, or malformed.
pub(crate) fn fields(content_type: &str, body: &[u8]) -> Option<BTreeMap<String, String>> {
    if body.len() > MAX_REQUEST_BODY {
        return None;
    }
    let mut params = split_params(content_type).into_iter();
    let essence = params.next()?.to_ascii_lowercase();
    match essence.as_str() {
        "application/json" => json_fields(body),
        "application/x-www-form-urlencoded" => form_fields(body),
        "multipart/form-data" => {
            let boundary = param(params, "boundary")?;
            multipart_fields(&boundary, body)
        }
        _ => None,
    }
}

fn json_fields(body: &[u8]) -> Option<BTreeMap<String, String>> {
    let object: BTreeMap<String, Value> = serde_json::from_slice(body).ok()?;
    Some(
        object
            .into_iter()
            .filter_map(|(name, value)| match value {
                Value::String(value) => Some((name, value)),
                Value::Number(_) | Value::Bool(_) => Some((name, value.to_string())),
                Value::Null | Value::Array(_) | Value::Object(_) => None,
            })
            .collect(),
    )
}

fn form_fields(body: &[u8]) -> Option<BTreeMap<String, String>> {
    // A URL-encoded form is ASCII; anything beyond UTF-8 is no form.
    std::str::from_utf8(body).ok()?;
    let mut fields = BTreeMap::new();
    for (name, value) in url::form_urlencoded::parse(body) {
        fields
            .entry(name.into_owned())
            .or_insert_with(|| value.into_owned());
    }
    Some(fields)
}

fn multipart_fields(boundary: &str, body: &[u8]) -> Option<BTreeMap<String, String>> {
    if boundary.is_empty() || boundary.len() > MAX_BOUNDARY {
        return None;
    }
    // Every delimiter starts a line; the first may also start the body.
    let delimiter = format!("\r\n--{boundary}");
    let delimiter = delimiter.as_bytes();
    let mut rest = match body.strip_prefix(&delimiter[2..]) {
        Some(rest) => rest,
        None => &body[find(body, delimiter)? + delimiter.len()..],
    };

    let mut fields = BTreeMap::new();
    // The last delimiter is followed by `--`.
    while !rest.starts_with(b"--") {
        let part = rest.strip_prefix(b"\r\n")?;
        let end = find(part, delimiter)?;
        rest = &part[end + delimiter.len()..];
        if let Some((name, value)) = form_data_field(&part[..end]) {
            fields.entry(name).or_insert(value);
        }
    }
    Some(fields)
}

/// The name and value of one part of a multipart form, unless it is a file,
/// has no name, or is not text.
fn form_data_field(part: &[u8]) -> Option<(String, String)> {
    let headers_end = find(part, b"\r\n\r\n")?;
    let headers = std::str::from_utf8(&part[..headers_end]).ok()?;
    let disposition = headers.split("\r\n").find_map(|header| {
        let (name, value) = header.split_once(':')?;
        name.eq_ignore_ascii_case("content-disposition")
            .then_some(value)
    })?;
    let params = split_params(disposition);
    if param(params.iter().copied(), "filename").is_some() {
        return None;
    }
    let name = param(params, "name")?;
    let value = std::str::from_utf8(&part[headers_end + 4..]).ok()?;
    Some((name, value.to_owned()))
}

/// Splits a header value at the semicolons outside quotes.
fn split_params(value: &str) -> Vec<&str> {
    let mut quoted = false;
    value
        .split(|c| {
            quoted ^= c == '"';
            c == ';' && !quoted
        })
        .map(str::trim)
        .collect()
}

/// The value of the parameter `name`, without its quotes.
fn param<'a>(params: impl IntoIterator<Item = &'a str>, name: &str) -> Option<String> {
    params.into_iter().find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().trim_matches('"').to_owned())
    })
}

/// Where `needle`, which must not be empty, first occurs in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
