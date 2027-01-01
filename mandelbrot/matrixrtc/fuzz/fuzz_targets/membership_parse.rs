// SPDX-License-Identifier: GPL-3.0-or-later

//! Feeds arbitrary bytes, as untrusted remote `m.call.member` content, through
//! the membership parser and the expiry/transport helpers.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mandelbrot_matrixrtc::{
    CallMembership, MemberStateEvent, membership_data::parse_session_membership_data,
};
use serde_json::Value;

fuzz_target!(|data: &[u8]| {
    let Ok(content) = serde_json::from_slice::<Value>(data) else {
        return;
    };

    // The raw parser.
    let _ = parse_session_membership_data(&content);

    // The event-level parser, with timestamps derived from the input so the
    // arithmetic sees extreme values too.
    let ts = data
        .iter()
        .take(8)
        .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
    let event = MemberStateEvent {
        event_id: "$event".to_owned(),
        sender: "@alice:example.org".to_owned(),
        origin_server_ts: ts,
        state_key: "_@alice:example.org_DEVICE".to_owned(),
        content,
    };
    let Ok(membership) = CallMembership::parse_from_event(&event) else {
        return;
    };

    for now in [0, 1, ts, u64::MAX / 2, u64::MAX] {
        let _ = membership.get_absolute_expiry();
        let _ = membership.get_ms_until_expiry(now);
        let _ = membership.is_expired(now);
    }
    let _ = membership.membership_id();
    let _ = membership.get_transport(&membership);
});
