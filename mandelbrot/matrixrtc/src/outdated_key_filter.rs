// SPDX-License-Identifier: GPL-3.0-or-later

//! Detection of out-of-order (outdated) media keys.

use std::collections::{HashMap, VecDeque};

use tracing::warn;

use crate::key_transport::{CallMembershipIdentity, encryption_key_map_key};

/// An encryption key received from another participant.
#[derive(Clone, Debug)]
pub struct InboundEncryptionSession {
    /// The key material.
    pub key: Vec<u8>,
    /// The claimed identity of the sender.
    pub membership: CallMembershipIdentity,
    /// The index (id) of the key.
    pub key_index: u32,
    /// The creation timestamp of the key, in milliseconds.
    pub creation_ts: u64,
}

/// Maximum number of (participant, key index) timestamps an
/// [`OutdatedKeyFilter`] remembers.
///
/// The key index is chosen by the sender, so the buffer is capped. When it is
/// full, the timestamp that was recorded first is forgotten (with a warning),
/// which only means an out-of-order key for that slot is no longer detected.
pub const MAX_OUTDATED_KEY_FILTER_ENTRIES: usize = 1024;

/// Detects when a key for a given index is outdated.
///
/// There is a possibility that keys arrive in the wrong order. For example,
/// after a quick join/leave/join there will be two keys of index 0
/// distributed, and if they are received in the wrong order the stream won't
/// be decryptable. For that reason we keep a small buffer of key timestamps
/// to disambiguate.
#[derive(Debug, Default)]
pub struct OutdatedKeyFilter {
    /// Map of participant map key -> key index -> timestamp.
    ts_buffer: HashMap<String, HashMap<u32, u64>>,
    /// The (participant map key, key index) pairs in `ts_buffer`, oldest
    /// first.
    order: VecDeque<(String, u32)>,
}

impl OutdatedKeyFilter {
    /// Construct an empty filter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if there is a more recent key with the same key index and use
    /// the creation timestamp to decide what to do with the key. If the key
    /// received is older than the one already in the buffer, it is outdated
    /// and should be ignored.
    pub fn is_outdated(
        &mut self,
        membership: &CallMembershipIdentity,
        item: &InboundEncryptionSession,
    ) -> bool {
        let map_key = encryption_key_map_key(membership);

        if let Some(latest_timestamp) = self
            .ts_buffer
            .get(&map_key)
            .and_then(|buffer| buffer.get(&item.key_index))
        {
            if *latest_timestamp > item.creation_ts {
                // The existing key is more recent, ignore this one.
                return true;
            }
        } else {
            if self.order.len() >= MAX_OUTDATED_KEY_FILTER_ENTRIES {
                warn!("Outdated key filter is full, forgetting the oldest entry");
                self.evict_oldest();
            }
            self.order.push_back((map_key.clone(), item.key_index));
        }
        self.ts_buffer
            .entry(map_key)
            .or_default()
            .insert(item.key_index, item.creation_ts);
        false
    }

    fn evict_oldest(&mut self) {
        let Some((map_key, key_index)) = self.order.pop_front() else {
            return;
        };
        if let Some(buffer) = self.ts_buffer.get_mut(&map_key) {
            buffer.remove(&key_index);
            if buffer.is_empty() {
                self.ts_buffer.remove(&map_key);
            }
        }
    }
}
