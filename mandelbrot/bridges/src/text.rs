//! Localizable text from bridges.

use serde::{Deserialize, Deserializer, Serialize};

/// Human-readable text sent by a bridge.
///
/// Provisioning API v3 sends plain strings; v4 sends mautrix `l10n.Message`
/// objects (`{"key": …, "text": …, "params": …}`) whose `text` is already
/// rendered in English. Both deserialize into this type; the `key` is kept so a
/// future translation catalog can look it up.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LocalizedText {
    /// The rendered text.
    pub text: String,
    /// The translation key, if the bridge sent one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl LocalizedText {
    /// Text without a translation key.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            key: None,
        }
    }

    /// Whether there is no text to show.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl std::fmt::Display for LocalizedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for LocalizedText {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Plain(String),
            Message {
                #[serde(default)]
                key: Option<String>,
                #[serde(default)]
                text: String,
            },
        }
        Ok(match Wire::deserialize(d)? {
            Wire::Plain(text) => Self { text, key: None },
            Wire::Message { key, text } => Self {
                text,
                key: key.filter(|k| !k.is_empty()),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_v3_string_and_v4_object() {
        let v3: LocalizedText = serde_json::from_str(r#""Scan the QR code""#).unwrap();
        assert_eq!(v3, LocalizedText::plain("Scan the QR code"));

        let v4: LocalizedText = serde_json::from_str(
            r#"{"key":"login.qr.instructions","text":"Scan the QR code","params":{}}"#,
        )
        .unwrap();
        assert_eq!(v4.text, "Scan the QR code");
        assert_eq!(v4.key.as_deref(), Some("login.qr.instructions"));
    }
}
