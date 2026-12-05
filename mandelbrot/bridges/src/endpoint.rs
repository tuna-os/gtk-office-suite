//! Validation of user-supplied API endpoints.

use url::{Host, Url};

use crate::{Error, Result};

/// Checks that `url` is safe to send credentials to: `https`, or plain `http`
/// only to a loopback host (a bridge on the same machine during development).
///
/// Returns the URL with any trailing slash removed from its path, so callers
/// can append path segments without doubling it.
pub fn validate(url: &str) -> Result<Url> {
    let mut url = Url::parse(url.trim()).map_err(|e| Error::InvalidEndpoint(e.to_string()))?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        "http" => {
            return Err(Error::InvalidEndpoint(
                "plain http is only allowed for localhost".to_owned(),
            ));
        }
        other => {
            return Err(Error::InvalidEndpoint(format!(
                "unsupported scheme {other}"
            )));
        }
    }
    if url.cannot_be_a_base() || url.host().is_none() {
        return Err(Error::InvalidEndpoint("URL has no host".to_owned()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::InvalidEndpoint(
            "URL must not contain credentials".to_owned(),
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    let trimmed = url.path().trim_end_matches('/').to_owned();
    url.set_path(&trimmed);
    Ok(url)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// `base` with `segments` appended as escaped path segments.
pub(crate) fn join(base: &Url, segments: &[&str]) -> Url {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .expect("validated URLs can be a base");
        path.pop_if_empty();
        path.extend(segments);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_and_loopback_http() {
        assert_eq!(
            validate("https://bridge.example.org/whatsapp/")
                .unwrap()
                .as_str(),
            "https://bridge.example.org/whatsapp"
        );
        assert!(validate("http://localhost:29318").is_ok());
        assert!(validate("http://127.0.0.1:29318").is_ok());
        assert!(validate("http://[::1]:29318").is_ok());
    }

    #[test]
    fn rejects_unsafe_urls() {
        assert!(validate("http://bridge.example.org").is_err());
        assert!(validate("ftp://bridge.example.org").is_err());
        assert!(validate("https://user:pw@bridge.example.org").is_err());
        assert!(validate("not a url").is_err());
    }

    #[test]
    fn join_escapes_segments() {
        let base = validate("https://hs.example.org/prefix").unwrap();
        let url = join(&base, &["v3", "resolve_identifier", "+1 555/0100"]);
        assert_eq!(
            url.as_str(),
            "https://hs.example.org/prefix/v3/resolve_identifier/+1%20555%2F0100"
        );
    }
}
