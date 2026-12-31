//! The `com.beeper.bridge.is_bridge_bot` and `is_network_bot` fields of the
//! profiles of the other members of direct chats.
//!
//! An account with many bridged chats asks this for thousands of users at every
//! start. So the answers are kept in the state store, the requests are limited,
//! and a rate limit of the homeserver is waited out.
//!
//! Only the answer for a bot changes anything on screen. Accounts that look
//! like a bot are therefore asked again in every session, with their own
//! requests so that they never wait behind all the other users.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use mandelbrot_bridges::ghost::bot_flag;
use matrix_sdk::{Client, HttpError, config::RequestConfig};
use ruma::{
    UserId,
    api::{
        client::profile::get_profile,
        error::{ErrorKind, RetryAfter},
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Mutex, Semaphore},
    time::sleep,
};
use tracing::warn;

/// The prefix of the keys of the answers in the state store.
const KEY_PREFIX: &str = "bridge_bot_flag.";
/// How long an answer is used before asking again, for accounts that don't look
/// like a bot.
const TTL: Duration = Duration::from_hours(24);
/// The number of profiles requested at the same time.
const CONCURRENT_REQUESTS: usize = 4;
/// The number of profiles of likely bots requested at the same time, on top of
/// the others.
const CONCURRENT_BOT_REQUESTS: usize = 2;
/// The attempts for one user while the homeserver limits the rate.
const MAX_RATE_LIMITED_ATTEMPTS: u32 = 20;
/// The attempts for one user while the homeserver can't be reached.
const MAX_NETWORK_ATTEMPTS: u32 = 3;
/// The wait after a rate limit that doesn't say how long to wait.
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(5);
/// The longest wait after a rate limit.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(60);

/// An answer of the homeserver, as kept in the state store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BridgeBotAnswer {
    /// Whether either field marks a bot, `None` if the profile has neither.
    pub(super) is_bridge_bot: Option<bool>,
    /// When the homeserver answered, in seconds since the Unix epoch.
    fetched_at: u64,
}

impl BridgeBotAnswer {
    fn new(is_bridge_bot: Option<bool>) -> Self {
        Self {
            is_bridge_bot,
            fetched_at: now(),
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn key(user_id: &UserId) -> Vec<u8> {
    format!("{KEY_PREFIX}{user_id}").into_bytes()
}

/// The bridge bot flags of the users of one session.
#[derive(Debug)]
pub(super) struct BridgeBotFlags {
    requests: Semaphore,
    bot_requests: Semaphore,
    /// Whether the homeserver has limited the rate of these requests.
    rate_limited: AtomicBool,
    /// Held by each request for another user once the rate is limited, so that
    /// they don't all try at once.
    one_at_a_time: Mutex<()>,
    started_at: u64,
}

impl Default for BridgeBotFlags {
    fn default() -> Self {
        Self {
            requests: Semaphore::new(CONCURRENT_REQUESTS),
            bot_requests: Semaphore::new(CONCURRENT_BOT_REQUESTS),
            rate_limited: AtomicBool::new(false),
            one_at_a_time: Mutex::new(()),
            started_at: now(),
        }
    }
}

impl BridgeBotFlags {
    /// Whether the given answer is recent enough to not ask again.
    pub(super) fn is_fresh(&self, answer: BridgeBotAnswer, likely_bot: bool) -> bool {
        if likely_bot {
            answer.fetched_at >= self.started_at
        } else {
            now()
                .checked_sub(answer.fetched_at)
                .is_some_and(|age| age < TTL.as_secs())
        }
    }

    /// The answer for the given user that is in the state store, if any.
    pub(super) async fn cached(client: &Client, user_id: &UserId) -> Option<BridgeBotAnswer> {
        match client.state_store().get_custom_value(&key(user_id)).await {
            Ok(bytes) => serde_json::from_slice(&bytes?).ok(),
            Err(error) => {
                warn!("Could not load the bridge bot flag: {error}");
                None
            }
        }
    }

    /// Whether the profile of the given user marks it as a bot, asking
    /// the homeserver unless a recent answer is in the state store.
    ///
    /// `likely_bot` is whether the account looks like a bot.
    pub(super) async fn fetch(
        &self,
        client: &Client,
        user_id: &UserId,
        likely_bot: bool,
    ) -> Result<Option<bool>, HttpError> {
        let requests = if likely_bot {
            &self.bot_requests
        } else {
            &self.requests
        };
        let _permit = requests
            .acquire()
            .await
            .expect("the semaphore is never closed");
        let _turn = if !likely_bot && self.rate_limited.load(Ordering::Relaxed) {
            Some(self.one_at_a_time.lock().await)
        } else {
            None
        };

        // Another chat with this user may have asked while we were waiting.
        if let Some(answer) = Self::cached(client, user_id).await
            && self.is_fresh(answer, likely_bot)
        {
            return Ok(answer.is_bridge_bot);
        }

        let is_bridge_bot = self.request(client, user_id).await?;

        match serde_json::to_vec(&BridgeBotAnswer::new(is_bridge_bot)) {
            Ok(bytes) => {
                if let Err(error) = client
                    .state_store()
                    .set_custom_value(&key(user_id), bytes)
                    .await
                {
                    warn!("Could not store the bridge bot flag: {error}");
                }
            }
            Err(error) => warn!("Could not serialize the bridge bot flag: {error}"),
        }

        Ok(is_bridge_bot)
    }

    async fn request(&self, client: &Client, user_id: &UserId) -> Result<Option<bool>, HttpError> {
        let mut attempt = 1;

        loop {
            // The retries are done here, to wait out a rate limit for longer
            // than the SDK would.
            let result = client
                .send(get_profile::v3::Request::new(user_id.to_owned()))
                .with_request_config(RequestConfig::new().disable_retry().force_auth())
                .await;

            let error = match result {
                Ok(response) => {
                    return Ok(bot_flag(|key| response.get(key)));
                }
                Err(error) => error,
            };

            let delay = match error.client_api_error_kind() {
                // There is no profile to show to us, this is an answer too.
                Some(ErrorKind::NotFound | ErrorKind::Forbidden) => return Ok(None),
                Some(ErrorKind::LimitExceeded(data)) if attempt < MAX_RATE_LIMITED_ATTEMPTS => {
                    self.rate_limited.store(true, Ordering::Relaxed);
                    match data.retry_after {
                        Some(RetryAfter::Delay(delay)) => delay,
                        Some(RetryAfter::DateTime(time)) => {
                            time.duration_since(SystemTime::now()).unwrap_or_default()
                        }
                        _ => DEFAULT_RETRY_DELAY,
                    }
                }
                None if matches!(error, HttpError::Reqwest(_))
                    && attempt < MAX_NETWORK_ATTEMPTS =>
                {
                    Duration::from_secs(u64::from(attempt))
                }
                _ => return Err(error),
            };

            sleep(delay.min(MAX_RETRY_DELAY)).await;
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use matrix_sdk::{
        SessionMeta, SessionTokens, authentication::matrix::MatrixSession, store::RoomLoadSettings,
    };
    use ruma::{owned_device_id, owned_user_id, user_id};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    type Responses = Arc<Mutex<VecDeque<(&'static str, &'static str)>>>;

    /// A client of a homeserver that answers profile requests with the given
    /// responses, in order, and the number of profile requests it received.
    async fn client(responses: &[(&'static str, &'static str)]) -> (Client, Arc<Mutex<usize>>) {
        // The app does this at startup.
        let _ = rustls::crypto::ring::default_provider().install_default();

        let responses: Responses = Arc::new(Mutex::new(responses.iter().copied().collect()));
        let count = Arc::new(Mutex::new(0));
        let server_count = count.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);

                let (status, body) = if head.contains("/profile/") {
                    *server_count.lock().unwrap() += 1;
                    responses
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("unexpected profile request")
                } else {
                    ("200 OK", r#"{"versions":["v1.11"]}"#)
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = Client::builder().homeserver_url(url).build().await.unwrap();
        client
            .matrix_auth()
            .restore_session(
                MatrixSession {
                    meta: SessionMeta {
                        user_id: owned_user_id!("@user:matrix.example"),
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

        (client, count)
    }

    const BOT: &str = r#"{"com.beeper.bridge.is_bridge_bot":true}"#;
    const PERSON: &str = r#"{"displayname":"Alice"}"#;

    #[tokio::test]
    async fn a_network_bot_is_a_bot_too() {
        let network_bot = r#"{"com.beeper.bridge.is_network_bot":true}"#;
        let both =
            r#"{"com.beeper.bridge.is_bridge_bot":false,"com.beeper.bridge.is_network_bot":true}"#;
        let (client, _) = client(&[("200 OK", network_bot), ("200 OK", both)]).await;
        let flags = BridgeBotFlags::default();

        for user in [
            user_id!("@status:matrix.example"),
            user_id!("@other:matrix.example"),
        ] {
            assert_eq!(flags.fetch(&client, user, false).await.unwrap(), Some(true));
        }
    }

    #[tokio::test]
    async fn answers_are_kept_including_the_negative_ones() {
        let (client, count) = client(&[("200 OK", BOT), ("200 OK", PERSON)]).await;
        let bot = user_id!("@bot:matrix.example");
        let person = user_id!("@alice:matrix.example");
        let flags = BridgeBotFlags::default();

        assert_eq!(flags.fetch(&client, bot, false).await.unwrap(), Some(true));
        assert_eq!(flags.fetch(&client, person, false).await.unwrap(), None);
        // A new session over the same store, as after a restart.
        let flags = BridgeBotFlags::default();
        assert_eq!(flags.fetch(&client, bot, false).await.unwrap(), Some(true));
        assert_eq!(flags.fetch(&client, person, false).await.unwrap(), None);
        assert_eq!(*count.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn a_rate_limit_is_waited_out() {
        let limited = r#"{"errcode":"M_LIMIT_EXCEEDED","error":"slow down","retry_after_ms":10}"#;
        let (client, count) = client(&[
            ("429 Too Many Requests", limited),
            ("429 Too Many Requests", limited),
            ("429 Too Many Requests", limited),
            ("429 Too Many Requests", limited),
            ("200 OK", BOT),
        ])
        .await;
        let flags = BridgeBotFlags::default();

        let answer = flags
            .fetch(&client, user_id!("@bot:matrix.example"), false)
            .await;

        assert_eq!(answer.unwrap(), Some(true));
        assert_eq!(*count.lock().unwrap(), 5);
    }

    #[tokio::test]
    async fn a_missing_profile_is_an_answer_but_an_error_is_not() {
        let (client, count) = client(&[
            ("404 Not Found", r#"{"errcode":"M_NOT_FOUND","error":"no"}"#),
            (
                "500 Internal Server Error",
                r#"{"errcode":"M_UNKNOWN","error":"no"}"#,
            ),
            ("200 OK", BOT),
        ])
        .await;
        let gone = user_id!("@gone:matrix.example");
        let bot = user_id!("@bot:matrix.example");
        let flags = BridgeBotFlags::default();

        assert_eq!(flags.fetch(&client, gone, false).await.unwrap(), None);
        assert_eq!(flags.fetch(&client, gone, false).await.unwrap(), None);
        assert!(flags.fetch(&client, bot, false).await.is_err());
        assert_eq!(BridgeBotFlags::cached(&client, bot).await, None);
        assert_eq!(flags.fetch(&client, bot, false).await.unwrap(), Some(true));
        assert_eq!(*count.lock().unwrap(), 3);
    }

    #[tokio::test]
    async fn an_old_answer_is_asked_again() {
        let (client, count) = client(&[("200 OK", PERSON)]).await;
        let user = user_id!("@bot:matrix.example");
        let old = BridgeBotAnswer {
            is_bridge_bot: Some(true),
            fetched_at: now() - TTL.as_secs(),
        };
        client
            .state_store()
            .set_custom_value(&key(user), serde_json::to_vec(&old).unwrap())
            .await
            .unwrap();
        let flags = BridgeBotFlags::default();
        assert!(!flags.is_fresh(old, false));

        let answer = flags.fetch(&client, user, false).await;

        assert_eq!(answer.unwrap(), None);
        assert_eq!(*count.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_likely_bot_is_asked_again_once_in_every_session() {
        let (client, count) = client(&[("200 OK", BOT)]).await;
        let bot = user_id!("@bot:matrix.example");
        let earlier = BridgeBotAnswer {
            is_bridge_bot: None,
            fetched_at: now() - 60,
        };
        client
            .state_store()
            .set_custom_value(&key(bot), serde_json::to_vec(&earlier).unwrap())
            .await
            .unwrap();
        let flags = BridgeBotFlags::default();
        assert!(flags.is_fresh(earlier, false));
        assert!(!flags.is_fresh(earlier, true));

        assert_eq!(flags.fetch(&client, bot, true).await.unwrap(), Some(true));
        assert_eq!(flags.fetch(&client, bot, true).await.unwrap(), Some(true));
        assert_eq!(*count.lock().unwrap(), 1);
    }
}
