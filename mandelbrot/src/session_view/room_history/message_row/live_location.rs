use std::time::{Duration, SystemTime};

use matrix_sdk_ui::timeline::LiveLocationState;

/// Maximum interval scheduled for a single `GLib` timeout, staying below
/// `u32::MAX` milliseconds (~49.7 days) so `glib::timeout_add_local_once` does
/// not truncate when casting to `u32`.
const MAX_TIMEOUT_STEP: Duration = Duration::from_hours(24);

/// Cushion added to the remaining duration so wall-clock checks in
/// [`LiveLocationState::is_live`] observe the expiry once the timer fires.
const TIMEOUT_CUSHION: Duration = Duration::from_millis(50);

/// Presentation state derived from a [`LiveLocationState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LiveLocationStatus {
    /// Sharing is active, waiting for the first `beacon` location update.
    Waiting {
        description: Option<String>,
        remaining: Duration,
    },
    /// Sharing is active and at least one location update has arrived.
    Live {
        geo_uri: String,
        description: Option<String>,
        remaining: Duration,
    },
    /// Sharing has ended (`live: false` or timeout elapsed).
    Ended {
        geo_uri: Option<String>,
        description: Option<String>,
    },
}

impl LiveLocationStatus {
    /// Compute the presentation state of `state` at `now`.
    pub(crate) fn from_state(state: &LiveLocationState, now: SystemTime) -> Self {
        let latest = state.latest_location();
        let geo_uri = latest.map(|loc| loc.geo_uri().to_owned());
        let description = latest
            .and_then(|loc| loc.description())
            .or_else(|| state.description())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let remaining = state
            .is_live()
            .then(|| {
                state
                    .ts()
                    .to_system_time()
                    .and_then(|start| start.checked_add(state.timeout()))
                    .and_then(|end| end.duration_since(now).ok())
            })
            .flatten()
            .filter(|duration| !duration.is_zero());

        match (remaining, geo_uri) {
            (Some(remaining), Some(geo_uri)) => Self::Live {
                geo_uri,
                description,
                remaining,
            },
            (Some(remaining), None) => Self::Waiting {
                description,
                remaining,
            },
            (None, geo_uri) => Self::Ended {
                geo_uri,
                description,
            },
        }
    }

    /// Whether the live location share is still active.
    pub(crate) fn is_live(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Live { .. })
    }

    /// Delay until the next expiry check when the share is still live.
    pub(crate) fn next_timeout_check(&self) -> Option<Duration> {
        match self {
            Self::Waiting { remaining, .. } | Self::Live { remaining, .. } => {
                Some(timeout_schedule_duration(*remaining))
            }
            Self::Ended { .. } => None,
        }
    }
}

/// Clamp `remaining` plus cushion so it fits safely in a `u32` millisecond
/// `GLib` timeout.
pub(crate) fn timeout_schedule_duration(remaining: Duration) -> Duration {
    remaining
        .min(MAX_TIMEOUT_STEP)
        .saturating_add(TIMEOUT_CUSHION)
}

#[cfg(test)]
pub(super) mod test_helpers {
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    use matrix_sdk::{
        Client, SessionMeta, SessionTokens, authentication::matrix::MatrixSession,
        config::SyncSettings, store::RoomLoadSettings, sync::RoomUpdates,
    };
    use ruma::{RoomId, owned_device_id, owned_user_id, room_id};
    use serde_json::{Value as JsonValue, json};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    pub(in super::super) const OWN_USER: &str = "@user:example.org";
    pub(in super::super) const ALICE: &str = "@alice:example.org";

    pub(in super::super) fn test_room_id() -> &'static RoomId {
        room_id!("!room:example.org")
    }

    /// What to do with the requests to send an event.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum Fault {
        /// Answer with this error status.
        Status(u16),
        /// Close the connection without answering, like a network failure.
        Disconnect,
        /// Do not answer until the fault is removed.
        Hold,
        /// Accept the event, then close the connection without answering.
        LoseReply,
        /// Like [`Fault::LoseReply`], for the next request only.
        LoseReplyOnce,
        /// Accept the event, then answer 504, like a reverse proxy that gave up
        /// waiting for the server.
        GatewayTimeout,
    }

    #[derive(Clone, Default)]
    pub(in super::super) struct MockHomeserver {
        /// The fault of the requests whose path contains the string.
        fault: Arc<Mutex<Option<(&'static str, Fault)>>>,
        /// The paths of all the requests to send an event, accepted or not.
        attempts: Arc<Mutex<Vec<String>>>,
        update: Arc<Mutex<JsonValue>>,
        /// The paths and bodies of the events that were sent.
        sent: Arc<Mutex<Vec<(String, JsonValue)>>>,
    }

    impl MockHomeserver {
        /// The paths and bodies of the events that were sent, in order.
        pub(in super::super) fn sent(&self) -> Vec<(String, JsonValue)> {
            self.sent.lock().unwrap().clone()
        }

        /// Make the requests to send an event, whose path contains `path`,
        /// fail.
        pub(in super::super) fn set_fault(&self, path: &'static str, fault: Fault) {
            *self.fault.lock().unwrap() = Some((path, fault));
        }

        /// Answer normally again.
        pub(in super::super) fn remove_fault(&self) {
            *self.fault.lock().unwrap() = None;
        }

        /// The number of requests to send an event whose path contains `path`.
        pub(in super::super) fn attempts(&self, path: &str) -> usize {
            let attempts = self.attempts.lock().unwrap();
            attempts.iter().filter(|a| a.contains(path)).count()
        }

        fn fault_of(&self, target: &str) -> Option<Fault> {
            let fault = *self.fault.lock().unwrap();
            fault.and_then(|(path, fault)| target.contains(path).then_some(fault))
        }

        fn respond(&self, method: &str, target: &str, body: &[u8]) -> (u16, JsonValue) {
            let url = url::Url::parse(&format!("http://localhost{target}")).unwrap();
            let path = url.path();

            if method == "PUT" {
                let mut sent = self.sent.lock().unwrap();
                sent.push((
                    path.to_owned(),
                    serde_json::from_slice(body).unwrap_or_default(),
                ));
                return (200, json!({ "event_id": format!("$sent{}", sent.len()) }));
            }

            if path == "/_matrix/client/versions" {
                return (200, json!({ "versions": ["v1.11"] }));
            }
            if path == "/_matrix/client/v3/sync" {
                if let Some((_, since)) = url.query_pairs().find(|(key, _)| key == "since") {
                    let mut update = self.update.lock().unwrap().clone();
                    update["next_batch"] = format!("{since}1").into();
                    return (200, update);
                }
                return (
                    200,
                    json!({
                        "next_batch": "1",
                        "rooms": { "join": { test_room_id().as_str(): {
                            "state": { "events": [
                                {
                                    "event_id": "$create",
                                    "origin_server_ts": 1,
                                    "sender": ALICE,
                                    "type": "m.room.create",
                                    "state_key": "",
                                    "content": { "room_version": "10" }
                                },
                                {
                                    "event_id": "$member_self",
                                    "origin_server_ts": 1,
                                    "sender": OWN_USER,
                                    "type": "m.room.member",
                                    "state_key": OWN_USER,
                                    "content": { "membership": "join" }
                                },
                                {
                                    "event_id": "$member_alice",
                                    "origin_server_ts": 1,
                                    "sender": ALICE,
                                    "type": "m.room.member",
                                    "state_key": ALICE,
                                    "content": { "membership": "join" }
                                }
                            ]},
                            "timeline": { "events": [], "limited": true, "prev_batch": "0" }
                        }}}
                    }),
                );
            }
            if path.ends_with("/messages") {
                return (200, json!({ "start": "0", "chunk": [] }));
            }

            (404, json!({ "errcode": "M_NOT_FOUND", "error": "" }))
        }

        pub(in super::super) async fn sync_timeline_events(
            &self,
            client: &Client,
            events: Vec<JsonValue>,
        ) {
            *self.update.lock().unwrap() = json!({
                "rooms": { "join": { test_room_id().as_str(): {
                    "timeline": { "events": events }
                }}}
            });
            client.sync_once(SyncSettings::default()).await.unwrap();
        }

        /// Sync that our user was removed from the room.
        pub(in super::super) async fn sync_leave(&self, client: &Client) {
            *self.update.lock().unwrap() = json!({
                "rooms": { "leave": { test_room_id().as_str(): {
                    "timeline": { "events": [{
                        "event_id": "$kick",
                        "origin_server_ts": 3,
                        "sender": ALICE,
                        "type": "m.room.member",
                        "state_key": OWN_USER,
                        "content": { "membership": "leave" }
                    }]}
                }}}
            });
            client.sync_once(SyncSettings::default()).await.unwrap();
        }

        pub(in super::super) async fn serve(self) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let hs = self.clone();
                    tokio::spawn(async move {
                        let Some((method, target, body)) = read_request(&mut stream).await else {
                            return;
                        };
                        if method == "PUT" {
                            hs.attempts.lock().unwrap().push(target.clone());
                        }
                        while method == "PUT" && hs.fault_of(&target) == Some(Fault::Hold) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        let (status, body) = match hs.fault_of(&target) {
                            Some(Fault::Disconnect) if method == "PUT" => return,
                            Some(fault @ (Fault::LoseReply | Fault::LoseReplyOnce))
                                if method == "PUT" =>
                            {
                                if fault == Fault::LoseReplyOnce {
                                    hs.remove_fault();
                                }
                                hs.respond(&method, &target, &body);
                                return;
                            }
                            Some(Fault::GatewayTimeout) if method == "PUT" => {
                                hs.respond(&method, &target, &body);
                                (504, json!({ "errcode": "M_UNKNOWN", "error": "" }))
                            }
                            Some(Fault::Status(status)) if method == "PUT" => {
                                let errcode = if status == 403 {
                                    "M_FORBIDDEN"
                                } else {
                                    "M_UNKNOWN"
                                };
                                (status, json!({ "errcode": errcode, "error": "" }))
                            }
                            _ => hs.respond(&method, &target, &body),
                        };
                        let body = body.to_string();
                        let response = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
            url
        }
    }

    /// Read the method, target and body of a request.
    async fn read_request(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
        let mut request = Vec::new();
        loop {
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            request.extend_from_slice(&buf[..n]);
            let Some(head_len) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&request[..head_len]).into_owned();
            let body_len = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0);
            if request.len() >= head_len + 4 + body_len {
                let mut words = head.split_whitespace();
                let method = words.next()?.to_owned();
                let target = words.next()?.to_owned();
                return Some((method, target, request.split_off(head_len + 4)));
            }
        }
    }

    pub(in super::super) fn beacon_info_event(
        event_id: &str,
        origin_server_ts: u64,
        start_ts: u64,
        timeout_ms: u64,
        live: bool,
        description: Option<&str>,
    ) -> JsonValue {
        let mut content = json!({
            "live": live,
            "timeout": timeout_ms,
            "org.matrix.msc3488.ts": start_ts,
            "org.matrix.msc3488.asset": { "type": "m.self" }
        });
        if let Some(description) = description {
            content["description"] = json!(description);
        }
        json!({
            "event_id": event_id,
            "origin_server_ts": origin_server_ts,
            "sender": ALICE,
            "type": "org.matrix.msc3672.beacon_info",
            "state_key": ALICE,
            "content": content,
        })
    }

    pub(in super::super) fn beacon_event(
        event_id: &str,
        beacon_info_id: &str,
        ts: u64,
        geo_uri: &str,
    ) -> JsonValue {
        json!({
            "event_id": event_id,
            "origin_server_ts": ts,
            "sender": ALICE,
            "type": "org.matrix.msc3672.beacon",
            "content": {
                "m.relates_to": {
                    "rel_type": "m.reference",
                    "event_id": beacon_info_id,
                },
                "org.matrix.msc3488.location": { "uri": geo_uri },
                "org.matrix.msc3488.ts": ts,
            }
        })
    }

    pub(in super::super) async fn create_test_client(hs: MockHomeserver) -> (Client, RoomUpdates) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = Client::builder()
            .homeserver_url(hs.serve().await)
            .build()
            .await
            .unwrap();
        client
            .matrix_auth()
            .restore_session(
                MatrixSession {
                    meta: SessionMeta {
                        user_id: owned_user_id!("@user:example.org"),
                        device_id: owned_device_id!("DEVICE"),
                    },
                    tokens: SessionTokens {
                        access_token: "token".to_owned(),
                        refresh_token: None,
                    },
                },
                RoomLoadSettings::default(),
            )
            .await
            .unwrap();
        let response = client.sync_once(SyncSettings::default()).await.unwrap();
        (client, response.rooms)
    }
}

#[cfg(test)]
mod tests {
    use matrix_sdk::Client;
    use matrix_sdk_ui::timeline::{MsgLikeKind, RoomExt, TimelineItemContent};
    use ruma::{
        MilliSecondsSinceUnixEpoch, events::beacon_info::BeaconInfoEventContent, owned_user_id,
    };

    use super::{test_helpers::*, *};
    use crate::session::show_in_timeline;

    #[test]
    fn status_waiting_live_and_ended_states() {
        let now = SystemTime::now();
        let start = MilliSecondsSinceUnixEpoch::from_system_time(now).unwrap();
        let info = BeaconInfoEventContent::new(
            Some("  Evening walk  ".to_owned()),
            Duration::from_secs(600),
            true,
            Some(start),
        );
        let state = LiveLocationState::new(info);

        let waiting = LiveLocationStatus::from_state(&state, now);
        assert!(waiting.is_live());
        assert!(matches!(
            waiting,
            LiveLocationStatus::Waiting {
                description: Some(ref desc),
                ..
            } if desc == "Evening walk"
        ));
        assert!(waiting.next_timeout_check().is_some());

        // Past the session expiry, the state reports Ended even if `live` is still
        // true.
        let after_expiry = now + Duration::from_secs(601);
        let ended = LiveLocationStatus::from_state(&state, after_expiry);
        assert!(!ended.is_live());
        assert_eq!(
            ended,
            LiveLocationStatus::Ended {
                geo_uri: None,
                description: Some("Evening walk".to_owned()),
            }
        );
        assert_eq!(ended.next_timeout_check(), None);
    }

    #[test]
    fn status_ended_when_live_flag_is_false() {
        let now = SystemTime::now();
        let start = MilliSecondsSinceUnixEpoch::from_system_time(now).unwrap();
        let info = BeaconInfoEventContent::new(None, Duration::from_secs(600), false, Some(start));
        let state = LiveLocationState::new(info);

        let status = LiveLocationStatus::from_state(&state, now);
        assert!(!status.is_live());
        assert_eq!(
            status,
            LiveLocationStatus::Ended {
                geo_uri: None,
                description: None,
            }
        );
    }

    #[test]
    fn timeout_schedule_duration_clamps_to_safe_glib_range() {
        let huge = Duration::from_hours(8760);
        let scheduled = timeout_schedule_duration(huge);
        assert_eq!(scheduled, MAX_TIMEOUT_STEP + TIMEOUT_CUSHION);
        assert!(u32::try_from(scheduled.as_millis()).is_ok());
    }

    async fn build_filtered_timeline(client: &Client) -> matrix_sdk_ui::timeline::Timeline {
        let room = client.get_room(test_room_id()).unwrap();
        let own_user_id = owned_user_id!("@user:example.org");
        room.timeline_builder()
            .event_filter(move |any, rules| show_in_timeline(any, rules, &own_user_id))
            .build()
            .await
            .unwrap()
    }

    #[test]
    fn timeline_aggregates_other_users_beacon_updates_and_stop() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let hs = MockHomeserver::default();
            let (client, _) = create_test_client(hs.clone()).await;
            let timeline = build_filtered_timeline(&client).await;

            let start = MilliSecondsSinceUnixEpoch::from_system_time(SystemTime::now()).unwrap();
            let start_ms = u64::from(start.get());
            let now = start.to_system_time().unwrap();

            hs.sync_timeline_events(
                &client,
                vec![beacon_info_event(
                    "$beacon_info_start",
                    start_ms,
                    start_ms,
                    600_000,
                    true,
                    Some("Alice's walk"),
                )],
            )
            .await;

            let live_state = latest_live_location_state(&timeline).await;
            assert!(matches!(
                LiveLocationStatus::from_state(&live_state, now),
                LiveLocationStatus::Waiting { .. }
            ));

            hs.sync_timeline_events(
                &client,
                vec![
                    beacon_event(
                        "$beacon_1",
                        "$beacon_info_start",
                        start_ms + 1_000,
                        "geo:51.5008,-0.1247",
                    ),
                    beacon_event(
                        "$beacon_2",
                        "$beacon_info_start",
                        start_ms + 3_000,
                        "geo:48.8584,2.2945",
                    ),
                    beacon_event(
                        "$beacon_stale",
                        "$beacon_info_start",
                        start_ms + 2_000,
                        "geo:40.7128,-74.0060",
                    ),
                ],
            )
            .await;

            let live_state = latest_live_location_state(&timeline).await;
            assert_eq!(
                LiveLocationStatus::from_state(&live_state, now),
                LiveLocationStatus::Live {
                    geo_uri: "geo:48.8584,2.2945".to_owned(),
                    description: Some("Alice's walk".to_owned()),
                    remaining: Duration::from_secs(600),
                }
            );

            hs.sync_timeline_events(
                &client,
                vec![beacon_info_event(
                    "$beacon_info_stop",
                    start_ms + 5_000,
                    start_ms,
                    600_000,
                    false,
                    Some("Alice's walk"),
                )],
            )
            .await;

            let stopped_state = latest_live_location_state(&timeline).await;
            assert_eq!(
                LiveLocationStatus::from_state(&stopped_state, now),
                LiveLocationStatus::Ended {
                    geo_uri: Some("geo:48.8584,2.2945".to_owned()),
                    description: Some("Alice's walk".to_owned()),
                }
            );
        });
    }

    #[test]
    fn timeline_marks_expired_beacon_info_as_ended() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let hs = MockHomeserver::default();
            let (client, _) = create_test_client(hs.clone()).await;
            let timeline = build_filtered_timeline(&client).await;

            let now = SystemTime::now();
            let expired_start_ms = u64::from(
                MilliSecondsSinceUnixEpoch::from_system_time(now - Duration::from_secs(120))
                    .unwrap()
                    .get(),
            );
            hs.sync_timeline_events(
                &client,
                vec![
                    beacon_info_event(
                        "$beacon_info_expired",
                        expired_start_ms,
                        expired_start_ms,
                        10_000,
                        true,
                        None,
                    ),
                    beacon_event(
                        "$beacon_expired_loc",
                        "$beacon_info_expired",
                        expired_start_ms + 1_000,
                        "geo:35.6762,139.6503",
                    ),
                ],
            )
            .await;

            let expired_state = latest_live_location_state(&timeline).await;
            assert_eq!(
                LiveLocationStatus::from_state(&expired_state, SystemTime::now()),
                LiveLocationStatus::Ended {
                    geo_uri: Some("geo:35.6762,139.6503".to_owned()),
                    description: None,
                }
            );
        });
    }

    async fn latest_live_location_state(
        timeline: &matrix_sdk_ui::timeline::Timeline,
    ) -> LiveLocationState {
        let items = timeline.items().await;
        items
            .iter()
            .rev()
            .filter_map(|item| item.as_event())
            .find_map(|event| match event.content() {
                TimelineItemContent::MsgLike(msg_like) => match &msg_like.kind {
                    MsgLikeKind::LiveLocation(state) => Some(state.clone()),
                    _ => None,
                },
                _ => None,
            })
            .expect("timeline should contain a live location item")
    }
}
