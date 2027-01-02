# Decision record: keep the manual room-directory request

* Status: accepted (issue #1963, part of #1962)
* Compared against: `matrix-sdk-ui` 0.21.0, pinned in `Cargo.lock`.

## Question

Should Mandelbrot replace its `get_public_rooms_filtered` request in
`src/session_view/explore/search.rs` with the SDK's `RoomDirectorySearch`?

## Decision

No. Keep the existing `get_public_rooms_filtered` request. Do not adopt
`RoomDirectorySearch`.

The namespace in this decision matters: `matrix-sdk-ui` 0.21.0 does not expose
a `room_directory_search` module. The `RoomDirectorySearch` API is in the
paired `matrix-sdk` 0.21.0 crate as
`matrix_sdk::room_directory_search::RoomDirectorySearch`.

## Reasons

1. **The SDK search API cannot express the current filters.** Its exact method
   signature is:

   ```rust
   pub async fn search(
       &mut self,
       filter: Option<String>,
       batch_size: u32,
       via_server: Option<OwnedServerName>,
   ) -> Result<()>
   ```

   (`matrix-sdk-0.21.0/src/room_directory_search.rs:147–156`). The SDK
   implementation builds a `Filter` with only `generic_search_term`, then
   sets the server, batch limit and pagination token
   (`matrix-sdk-0.21.0/src/room_directory_search.rs:168–177`).

2. **It cannot select third-party networks.** The explore view's server list
   loads third-party protocols and exposes their instances
   ([`server_list.rs`](../src/session_view/explore/server_list.rs),
   [`server.rs`](../src/session_view/explore/server.rs)). The request uses
   `RoomNetwork::ThirdParty` for those selections
   ([`search.rs`](../src/session_view/explore/search.rs)). `RoomDirectorySearch`
   has no network parameter, so adopting it would remove this picker behavior.

3. **It cannot keep spaces out of the results.** The current request sets
   `room_types: vec![RoomTypeFilter::Default]`
   ([`search.rs`](../src/session_view/explore/search.rs)). `RoomDirectorySearch`
   exposes no room-type filter, so adopting it would lose that constraint.

## Revisit if

* an SDK release exposes a network or room-type filter, or
* the third-party network picker is dropped.
