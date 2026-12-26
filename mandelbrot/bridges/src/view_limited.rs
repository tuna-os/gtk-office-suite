//! GTK-free parsing and matching for `view_limited_types` file descriptors.
//!
//! This remains separate from [`crate::room::RoomFeatures`] and
//! [`crate::gate::FeatureGate`] until Mandelbrot can send view-once media.

use std::num::{NonZeroU32, NonZeroU64};

use serde_json::Value;

use crate::room::RoomFeatures;

/// A view-once limit advertised for an outbound file type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewLimitedType {
    /// The number of views.
    Count(NonZeroU32),
    /// The duration in milliseconds after opening.
    Time(NonZeroU64),
}

impl ViewLimitedType {
    /// Parses one `view_limited_types` descriptor, ignoring fields irrelevant
    /// to its `type`.
    pub fn from_value(value: &Value) -> Option<Self> {
        match value.get("type")?.as_str()? {
            "count" => u32::try_from(value.get("count")?.as_u64()?)
                .ok()
                .and_then(NonZeroU32::new)
                .map(Self::Count),
            "time" => value
                .get("time")?
                .as_u64()
                .and_then(NonZeroU64::new)
                .map(Self::Time),
            _ => None,
        }
    }

    /// Whether this outbound limit matches one of the advertised options.
    pub fn is_supported_by(&self, supported: &[Self]) -> bool {
        supported.contains(self)
    }
}

/// Reads the advertised options for `msgtype` from parsed room features.
///
/// Invalid and unknown descriptors, missing file features, and `null` all
/// produce no options. The result is a standalone protocol spike; it does not
/// imply that the room can currently send view-once messages.
pub fn supported_view_limited_types(
    room_features: &RoomFeatures,
    msgtype: &str,
) -> Vec<ViewLimitedType> {
    room_features
        .file
        .get(msgtype)
        .and_then(|features| features.other.get("view_limited_types"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(ViewLimitedType::from_value)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU32, NonZeroU64};

    use serde_json::json;

    use super::{ViewLimitedType, supported_view_limited_types};
    use crate::room::RoomFeatures;

    #[test]
    fn parses_and_matches_outbound_file_limit_descriptors() {
        let room_features: RoomFeatures = serde_json::from_value(json!({
            "file": {
                "m.image": {
                    "view_limited_types": [
                        {"type": "count", "count": 1, "time": "irrelevant"},
                        {"type": "time", "time": 30_000, "count": "irrelevant"},
                        {"type": "count", "count": 0},
                        {"type": "future", "count": 2}
                    ]
                }
            }
        }))
        .unwrap();
        let supported = supported_view_limited_types(&room_features, "m.image");
        let count = ViewLimitedType::Count(NonZeroU32::new(1).unwrap());
        let time = ViewLimitedType::Time(NonZeroU64::new(30_000).unwrap());
        let unsupported_count = ViewLimitedType::Count(NonZeroU32::new(2).unwrap());

        assert_eq!(supported, [count.clone(), time.clone()]);
        assert!(count.is_supported_by(&supported));
        assert!(time.is_supported_by(&supported));
        assert!(!unsupported_count.is_supported_by(&supported));
        assert_eq!(
            supported_view_limited_types(&room_features, "m.file"),
            Vec::new()
        );
        assert_eq!(
            serde_json::to_value(&room_features).unwrap()["file"]["m.image"]["view_limited_types"],
            json!([
                {"type": "count", "count": 1, "time": "irrelevant"},
                {"type": "time", "time": 30_000, "count": "irrelevant"},
                {"type": "count", "count": 0},
                {"type": "future", "count": 2}
            ])
        );
    }

    #[test]
    fn parses_null_and_invalid_descriptor_lists_as_unsupported() {
        let room_features: RoomFeatures = serde_json::from_value(json!({
            "file": {
                "m.image": {"view_limited_types": null},
                "m.video": {
                    "view_limited_types": [
                        {"type": "count", "count": 0},
                        {"type": "time", "time": 0},
                        {"type": "count"},
                        {"type": "future", "count": 1}
                    ]
                }
            }
        }))
        .unwrap();

        assert_eq!(
            supported_view_limited_types(&room_features, "m.image"),
            Vec::new()
        );
        assert_eq!(
            supported_view_limited_types(&room_features, "m.video"),
            Vec::new()
        );
    }
}
