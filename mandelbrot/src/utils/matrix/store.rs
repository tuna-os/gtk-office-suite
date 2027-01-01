//! The SQLite stores of a session.
//!
//! Every cached media read is also a write: the media store updates the row's
//! `last_access` in its own transaction. With SQLite's `synchronous=FULL`, the
//! SDK's default, each of those costs an `fdatasync` (#3508). Setting
//! [`MEDIA_SYNC_NORMAL_ENV`] to `1` opens the media database, and only that
//! one, with `synchronous=NORMAL`: a power cut can then lose the most recent
//! cache entries.
//!
//! Every database also gets a smaller page cache and write-ahead log limit than
//! the SDK's defaults, to use less memory (#3507).

use std::path::Path;

use matrix_sdk::{
    ClientBuildError, ClientBuilder, SqliteCryptoStore, SqliteEventCacheStore, SqliteMediaStore,
    SqliteStateStore, SqliteStoreConfig, Synchronous, config::StoreConfig,
    cross_process_lock::CrossProcessLockConfig,
};

/// The environment variable that opts in to `synchronous=NORMAL` for the media
/// database.
pub(crate) const MEDIA_SYNC_NORMAL_ENV: &str = "MANDELBROT_MEDIA_SYNC_NORMAL";

/// The holder name of the cross-process store locks, the same as the SDK's
/// own default.
const LOCK_HOLDER_NAME: &str = "main";

/// The page cache of each database connection, in bytes. The SDK's default is
/// 2 000 000.
const CACHE_SIZE: u32 = 500_000;

/// The size to truncate a write-ahead log to, in bytes. The SDK's default is
/// 10 000 000.
const JOURNAL_SIZE_LIMIT: u32 = 2_000_000;

/// The configurations to open the stores of a session with.
struct StoreConfigs {
    /// For the state and crypto databases.
    data: SqliteStoreConfig,
    /// For the event cache database.
    event_cache: SqliteStoreConfig,
    /// For the media database.
    media: SqliteStoreConfig,
}

impl StoreConfigs {
    fn new(data_path: &Path, cache_path: &Path, passphrase: &str, media_sync_normal: bool) -> Self {
        // Not `with_low_memory_config`: it also shrinks the connection pool,
        // on which the rooms queue when they all load at startup.
        let data = SqliteStoreConfig::new(data_path)
            .passphrase(Some(passphrase))
            .cache_size(CACHE_SIZE)
            .journal_size_limit(JOURNAL_SIZE_LIMIT);
        let event_cache = data.clone().path(cache_path);
        let media = event_cache.clone().synchronous(if media_sync_normal {
            Synchronous::Normal
        } else {
            Synchronous::Full
        });

        Self {
            data,
            event_cache,
            media,
        }
    }
}

/// Set up the stores of a session on the given client builder: state and crypto
/// in `data_path`, event cache and media in `cache_path`.
pub(crate) async fn set_up_stores(
    builder: ClientBuilder,
    data_path: &Path,
    cache_path: &Path,
    passphrase: &str,
    media_sync_normal: bool,
) -> Result<ClientBuilder, ClientBuildError> {
    let configs = StoreConfigs::new(data_path, cache_path, passphrase, media_sync_normal);

    if !media_sync_normal {
        return Ok(builder.sqlite_store_with_config_and_cache_path(configs.data, Some(cache_path)));
    }

    // The SDK's helper shares one configuration between the event cache and the
    // media stores, so open them one by one.
    let (state, event_cache, media, crypto) = tokio::try_join!(
        SqliteStateStore::open_with_config(&configs.data),
        SqliteEventCacheStore::open_with_config(&configs.event_cache),
        SqliteMediaStore::open_with_config(&configs.media),
        SqliteCryptoStore::open_with_config(&configs.data),
    )?;

    let lock_config = CrossProcessLockConfig::multi_process(LOCK_HOLDER_NAME);

    Ok(builder.store_config(
        StoreConfig::new(lock_config)
            .state_store(state)
            .event_cache_store(event_cache)
            .media_store(media)
            .crypto_store(crypto),
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    use matrix_sdk::{
        Client,
        media::{MediaFormat, MediaRequestParameters},
        ruma::{events::room::MediaSource, owned_mxc_uri},
    };
    use matrix_sdk_base::media::store::IgnoreMediaRetentionPolicy;

    use super::*;

    const PASSPHRASE: &str = "passphrase";

    fn avatar(index: usize) -> MediaRequestParameters {
        let mut uri = owned_mxc_uri!("mxc://example.org/avatar").to_string();
        uri.push_str(&index.to_string());

        MediaRequestParameters {
            source: MediaSource::Plain(uri.into()),
            format: MediaFormat::File,
        }
    }

    /// A client on the stores in `dir`, with `count` avatars in its media
    /// cache.
    async fn seeded_client(dir: &Path, media_sync_normal: bool, count: usize) -> Client {
        // `main` does this for the app.
        let _ = rustls::crypto::ring::default_provider().install_default();

        let builder = Client::builder().homeserver_url("http://localhost:1");
        let client = set_up_stores(
            builder,
            &dir.join("data"),
            &dir.join("cache"),
            PASSPHRASE,
            media_sync_normal,
        )
        .await
        .expect("stores open")
        .build()
        .await
        .expect("client builds");

        let store = client.media_store().lock().await.expect("store locks");
        for index in 0..count {
            store
                .add_media_content(
                    &avatar(index),
                    vec![0; 8 * 1024],
                    IgnoreMediaRetentionPolicy::No,
                )
                .await
                .expect("media is cached");
        }

        client
    }

    async fn read_avatar(client: &Client, index: usize) {
        client
            .media()
            .get_media_content(&avatar(index), true)
            .await
            .expect("media is read from the cache");
    }

    #[test]
    fn only_the_media_database_may_relax_synchronous() {
        for (media_sync_normal, media) in [(false, "Full"), (true, "Normal")] {
            let configs = StoreConfigs::new(
                Path::new("data"),
                Path::new("cache"),
                PASSPHRASE,
                media_sync_normal,
            );
            let synchronous = |config: &SqliteStoreConfig, value: &str| {
                format!("{config:?}").contains(&format!("synchronous: {value}"))
            };

            assert!(synchronous(&configs.data, "Full"));
            assert!(synchronous(&configs.event_cache, "Full"));
            assert!(synchronous(&configs.media, media), "{:?}", configs.media);
        }
    }

    #[test]
    fn every_database_uses_less_memory_with_the_default_pool() {
        for media_sync_normal in [false, true] {
            let configs = StoreConfigs::new(
                Path::new("data"),
                Path::new("cache"),
                PASSPHRASE,
                media_sync_normal,
            );
            let pool = |config: &SqliteStoreConfig| {
                let debug = format!("{config:?}");
                let start = debug.find("pool_config").expect("pool configuration");
                let end = debug.find("runtime_config").expect("runtime configuration");
                debug[start..end].to_owned()
            };
            let default_pool = pool(&SqliteStoreConfig::new("data"));

            for config in [&configs.data, &configs.event_cache, &configs.media] {
                let debug = format!("{config:?}");
                assert!(debug.contains("cache_size: 500000,"), "{debug}");
                assert!(debug.contains("journal_size_limit: 2000000,"), "{debug}");
                assert_eq!(pool(config), default_pool);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn media_reads_still_update_last_access() {
        for media_sync_normal in [false, true] {
            let dir = tempfile::tempdir().expect("temporary directory");
            let client = seeded_client(dir.path(), media_sync_normal, 1).await;

            let database = rusqlite::Connection::open(
                dir.path()
                    .join("cache")
                    .join(matrix_sdk::MEDIA_STORE_DATABASE_NAME),
            )
            .expect("media database opens");
            database.busy_timeout(Duration::from_secs(2)).unwrap();
            database
                .execute("UPDATE media SET last_access = 0", [])
                .expect("last access is reset");

            read_avatar(&client, 0).await;

            let last_access: i64 = database
                .query_row("SELECT last_access FROM media", [], |row| row.get(0))
                .expect("last access is read");
            assert!(last_access > 0);
        }
    }

    /// Reads 50 cached avatars with each setting of the media database.
    ///
    /// `build-aux/media-sync-probe.sh` runs it as a measurement: it counts the
    /// `fdatasync` calls and takes the median time of 5 runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn media_sync_probe() {
        const AVATARS: usize = 50;

        let log = std::env::var_os("FDATASYNC_LOG");
        let runs = if log.is_some() { 5 } else { 1 };
        // One byte for each call.
        let syncs = || {
            log.as_ref()
                .map(|log| fs::metadata(log).map_or(0, |metadata| metadata.len()))
        };

        for media_sync_normal in [false, true] {
            let mut times = Vec::new();
            let mut counts = Vec::new();

            for _ in 0..runs {
                // Next to the build output, not in `/tmp`, which may be a
                // `tmpfs` where syncing costs nothing.
                let exe = std::env::current_exe().expect("test binary path");
                let dir = tempfile::tempdir_in(exe.parent().unwrap()).expect("temporary directory");
                let client = seeded_client(dir.path(), media_sync_normal, AVATARS).await;

                let before = syncs();
                let start = Instant::now();
                for index in 0..AVATARS {
                    read_avatar(&client, index).await;
                }
                times.push(start.elapsed());
                counts.push(syncs().zip(before).map(|(after, before)| after - before));
            }

            times.sort();
            println!(
                "media synchronous={}: {AVATARS} reads, median of {runs} runs {:?}, fdatasync per run {counts:?}",
                if media_sync_normal { "NORMAL" } else { "FULL" },
                times[runs / 2],
            );
        }
    }
}
