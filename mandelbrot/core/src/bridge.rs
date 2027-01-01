//! Which network a bridged room is on, from its `m.bridge` state (MSC2346).

use std::time::Duration;

use futures_util::StreamExt;
use mandelbrot_bridges::room::{BRIDGE_EVENT_TYPE, BridgeInfo, HALF_SHOT_BRIDGE_EVENT_TYPE};
use matrix_sdk::{
    Client, Room,
    deserialized_responses::RawAnySyncOrStrippedState,
    ruma::events::StateEventType,
    sliding_sync::{SlidingSyncList, SlidingSyncMode},
};
use serde_json::Value;
use tokio::time::sleep;
use tracing::warn;

use crate::{Network, engine::Task};

const LIST: &str = "bridge-state";

/// The SDK's room list doesn't ask for bridge state, so with sliding sync it
/// never arrives: a connection of its own fetches it, as the GTK app does.
/// `/sync` has everything already.
pub(crate) fn sync(client: Client) -> Task {
    Task::new(tokio::spawn(async move {
        let state = [BRIDGE_EVENT_TYPE, HALF_SHOT_BRIDGE_EVENT_TYPE]
            .map(|kind| (StateEventType::from(kind), "*".to_owned()));
        loop {
            let list = SlidingSyncList::builder(LIST)
                .sync_mode(SlidingSyncMode::new_growing(200))
                .timeline_limit(0)
                .required_state(state.to_vec());
            let built = match client.sliding_sync(LIST) {
                Ok(builder) => builder.add_list(list).build().await,
                Err(error) => Err(error),
            };
            match built {
                Ok(connection) => {
                    let mut responses = std::pin::pin!(connection.sync());
                    while let Some(response) = responses.next().await {
                        if let Err(error) = response {
                            warn!("Could not fetch bridge state: {error}");
                            break;
                        }
                    }
                }
                Err(error) => warn!("Could not set up the bridge state sync: {error}"),
            }
            sleep(Duration::from_secs(30)).await;
        }
    }))
}

/// The network of `room`, if it is bridged.
pub(crate) async fn network(room: &Room) -> Option<Network> {
    let contents = async |kind: &str| -> Vec<Value> {
        room.get_state_events(StateEventType::from(kind))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|event| match event {
                RawAnySyncOrStrippedState::Sync(raw) => {
                    raw.get_field::<Value>("content").ok().flatten()
                }
                RawAnySyncOrStrippedState::Stripped(_) => None,
            })
            .collect()
    };
    let bridge = contents(BRIDGE_EVENT_TYPE).await;
    let half_shot = contents(HALF_SHOT_BRIDGE_EVENT_TYPE).await;
    let info = BridgeInfo::select(&bridge, &half_shot)?;
    let section = info.network.as_ref().unwrap_or(&info.protocol);
    Some(Network {
        name: info.network_name().to_owned(),
        icon: section
            .avatar_url
            .as_ref()
            .or(info.protocol.avatar_url.as_ref())
            .map(ToString::to_string),
    })
}
