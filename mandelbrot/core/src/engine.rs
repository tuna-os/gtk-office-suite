//! The Matrix client behind a front end: login, sync, rooms and timelines.

use std::{path::PathBuf, pin::pin, sync::Arc, thread, time::Duration};

use matrix_sdk::{
    Client, Room, RoomState, SessionChange, SessionMeta, ThreadingSupport,
    authentication::{
        matrix::MatrixSession,
        oauth::{ClientId, OAuthSession, UserSession},
    },
    config::SyncSettings,
    encryption::{BackupDownloadStrategy, EncryptionSettings},
    ruma::{
        EventId, OwnedRoomId, RoomId, UserId,
        api::{FeatureFlag, client::receipt::create_receipt::v3::ReceiptType},
    },
    store::RoomLoadSettings,
};
use matrix_sdk_ui::{
    sync_service::{State as SyncState, SyncService},
    timeline::{RoomExt, Timeline, TimelineFocus},
};
use tokio::{
    sync::mpsc,
    task::JoinHandle,
    time::{sleep, timeout},
};
use tracing::{debug, warn};

use crate::{
    LoginStep, Message, Notice, Paths, RoomSummary, Settings, StorageError, Trust,
    VerificationStep, bridge,
    login::{self, Method},
    media, notify, sort_rooms,
    storage::{DataLock, StoredSession},
    timeline::{self, Action},
    trust::{self, Flow},
};

/// How many events to ask for when a room opens, and on each request for more.
const PAGE: u16 = 40;

/// What a front end asks for.
pub enum Command {
    /// Signs in with a password. `homeserver` is a server name or a URL.
    Login {
        homeserver: String,
        username: String,
        password: String,
    },
    /// Signs in on the homeserver's own page: see [`Event::Login`].
    LoginInBrowser { homeserver: String },
    /// Shows a QR code for a signed-in device to scan: see [`Event::Login`].
    LoginWithQrCode { homeserver: String },
    /// The two digits the other device shows.
    CheckCode(u8),
    /// Gives up on the login under way.
    CancelLogin,
    /// Keeps the user's choices for next time.
    SaveSettings(Settings),
    /// Pins a chat to the top, or unpins it.
    Pin { room_id: String, pinned: bool },
    /// Replaces the open room's messages with the thread that starts at the
    /// event `root`. Opening the room again leaves the thread.
    OpenThread { room_id: String, root: String },
    /// Signs out and deletes this front end's data.
    Logout,
    /// Follows a room's timeline, instead of any other.
    OpenRoom(String),
    /// Stops following the open room.
    CloseRoom,
    /// Loads older messages of the open room.
    LoadOlder,
    /// Sends Markdown to the open room. Nothing is sent if `room_id` isn't it;
    /// the same goes for every command here that names a room.
    Send {
        room_id: String,
        body: String,
        /// The key of the message this answers.
        reply_to: Option<String>,
    },
    /// Replaces the text of our message `key`.
    Edit {
        room_id: String,
        key: String,
        body: String,
    },
    /// Adds our reaction to a message, or takes it back.
    React {
        room_id: String,
        key: String,
        reaction: String,
    },
    /// Removes a message for everyone.
    Delete { room_id: String, key: String },
    /// Says the open room has been read to its end.
    MarkRead { room_id: String },
    /// Asks for an image message's picture: see [`Event::Picture`].
    FetchPicture { room_id: String, key: String },
    /// Writes a message's file into `folder`.
    SaveFile {
        room_id: String,
        key: String,
        folder: PathBuf,
    },
    /// Sends the file at `path`.
    SendFile { room_id: String, path: PathBuf },
    /// Unlocks the account's secrets with its recovery key or passphrase,
    /// which also verifies this device.
    Recover(String),
    /// Creates a recovery key for an account that has none.
    SetUpRecovery,
    /// Asks the account's other devices to verify this one.
    RequestVerification,
    /// Agrees to verify with the device that asked.
    AcceptVerification,
    /// The emoji are the same on both devices, or not.
    ConfirmVerification(bool),
    /// Gives up on the verification under way.
    CancelVerification,
    /// Stops the engine.
    Shutdown,
}

/// Whether there is an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Looking for a saved session.
    Restoring,
    /// Nobody is signed in.
    LoggedOut,
    /// A login is under way.
    LoggingIn,
    /// Signed in.
    LoggedIn { user_id: String },
    /// The data directory can't be used; nothing else will happen.
    Unavailable,
}

/// What is left to load of a room after asking for more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Older {
    More,
    /// The first message of the room is loaded.
    None,
    /// The request failed; there may be more.
    Failed,
}

/// What the engine has to say.
#[derive(Clone, Debug)]
pub enum Event {
    Session(SessionState),
    /// Something went wrong, in words for the user.
    Error(String),
    /// Every joined room, ordered as [`sort_rooms`] does.
    Rooms(Vec<RoomSummary>),
    /// The saved choices, sent once at the start.
    Settings(Settings),
    /// What the user has to do for the login under way.
    Login(LoginStep),
    /// Something new arrived that the user wants to hear about.
    Notice(Notice),
    /// The encoded picture of an image message of the open room, or none if it
    /// can't be had.
    Picture {
        room_id: String,
        key: String,
        data: Option<Arc<Vec<u8>>>,
    },
    /// A file was saved.
    Saved(PathBuf),
    /// The picture with this address is in this file.
    Avatar {
        uri: String,
        path: PathBuf,
    },
    /// A request for older messages of a room is over.
    Paginated {
        room_id: String,
        thread: Option<String>,
        older: Older,
    },
    /// The open room's messages, oldest first.
    Timeline {
        room_id: String,
        /// The root of the thread these are, if they are one.
        thread: Option<String>,
        messages: Vec<Message>,
    },
    /// Whether sync is reaching the homeserver.
    Online(bool),
    /// Whether this device is verified and the account can be recovered.
    Trust(Trust),
    /// How a verification between two devices is going.
    Verification(VerificationStep),
    /// The new recovery key, to be written down. It is not kept.
    RecoveryKey(String),
}

pub(crate) type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// A running client. Dropping it stops it and releases the data directory.
pub struct Engine {
    commands: mpsc::UnboundedSender<Command>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Engine {
    /// Starts on its own threads, restoring the session saved in `paths` if
    /// there is one. `listener` is called from those threads.
    pub fn start(paths: Paths, listener: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self::spawn(paths, Arc::new(listener))
    }

    /// Not generic, so that the engine's futures are compiled here and not in
    /// every crate that starts one.
    fn spawn(paths: Paths, listener: Listener) -> Self {
        // As the GTK app does: matrix-sdk and reqwest are built without a
        // provider. An error means one is installed already.
        let _ = rustls::crypto::ring::default_provider().install_default();

        let (commands, receiver) = mpsc::unbounded_channel();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(run(paths, listener, receiver));
        });
        Self {
            commands,
            thread: Some(thread),
        }
    }

    /// Queues a command.
    pub fn send(&self, command: Command) {
        // Fails only once the engine has stopped.
        let _ = self.commands.send(command);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A task that ends when this is dropped.
pub(crate) struct Task(JoinHandle<()>);

impl Task {
    pub(crate) fn new(handle: JoinHandle<()>) -> Self {
        Self(handle)
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Open {
    thread: Option<String>,
    room_id: OwnedRoomId,
    timeline: Arc<Timeline>,
    _updates: Task,
}

struct Account {
    client: Client,
    sync: Option<Arc<SyncService>>,
    open: Option<Open>,
    verification: Option<Flow>,
    /// Requests to verify from our other devices, by flow ID.
    requests: mpsc::UnboundedReceiver<String>,
    /// The listener for what has pictures to fetch: rooms and timelines.
    show: Listener,
    _tasks: Vec<Task>,
}

impl Account {
    async fn stop(&mut self) {
        self.open = None;
        self.verification = None;
        if let Some(sync) = &self.sync {
            stop_sync(sync).await;
        }
    }
}

/// [`SyncService::stop`], which waits for ever if it is called just after the
/// sync started: the room list loses a stop signal sent before it listens. So
/// the signal is repeated, and the wait is bounded.
async fn stop_sync(service: &SyncService) {
    let stopped = async {
        let mut stop = pin!(service.stop());
        loop {
            tokio::select! {
                () = &mut stop => break,
                () = sleep(Duration::from_millis(100)) => {
                    // An error only says that nothing is syncing.
                    let _ = service.room_list_service().stop_sync();
                }
            }
        }
    };
    if timeout(Duration::from_secs(5), stopped).await.is_err() {
        warn!("Sync did not stop in time");
    }
}

async fn run(paths: Paths, listener: Listener, mut commands: mpsc::UnboundedReceiver<Command>) {
    let _lock: DataLock = match paths.lock() {
        Ok(lock) => lock,
        Err(error) => {
            listener(Event::Error(error.to_string()));
            listener(Event::Session(SessionState::Unavailable));
            return;
        }
    };

    listener(Event::Settings(paths.settings()));
    let (expired_sender, mut expired) = mpsc::unbounded_channel();
    listener(Event::Session(SessionState::Restoring));
    let mut account = match restore(&paths).await {
        Ok(Some(client)) => Some(start_account(client, &paths, &listener, &expired_sender).await),
        Ok(None) => {
            listener(Event::Session(SessionState::LoggedOut));
            None
        }
        Err(error) => {
            // The data is kept: signing in again replaces it.
            listener(Event::Error(error));
            listener(Event::Session(SessionState::LoggedOut));
            None
        }
    };

    // The login under way, and where it reports.
    let mut signing_in: Option<Task> = None;
    let (done, mut finished) = mpsc::unbounded_channel::<Result<Client, String>>();
    let mut code_sender: Option<mpsc::UnboundedSender<u8>> = None;

    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            Some(result) = finished.recv() => {
                signing_in = None;
                match result {
                    Ok(client) => {
                        account =
                            Some(start_account(client, &paths, &listener, &expired_sender).await);
                    }
                    Err(error) => {
                        listener(Event::Error(error));
                        listener(Event::Session(SessionState::LoggedOut));
                    }
                }
                continue;
            }
            Some(flow_id) = next_request(&mut account) => {
                if let Some(account) = &mut account {
                    // One at a time: a newer request waits until this one ends.
                    if account.verification.as_ref().is_none_or(Flow::is_over) {
                        account.verification =
                            trust::incoming(&account.client, &flow_id, &listener).await;
                    }
                }
                continue;
            }
            Some(()) = expired.recv() => {
                if let Some(mut account) = account.take() {
                    account.stop().await;
                    drop(account);
                    if let Err(error) = paths.clear().await {
                        warn!("Could not delete the expired session: {error}");
                    }
                    listener(Event::Error("You have been signed out by the server".into()));
                    listener(Event::Session(SessionState::LoggedOut));
                }
                continue;
            }
        };

        match command {
            None | Some(Command::Shutdown) => break,
            Some(Command::Recover(key)) => {
                if let Some(account) = &account {
                    trust::recover(&account.client, &key, &listener).await;
                }
            }
            Some(Command::SetUpRecovery) => {
                if let Some(account) = &account {
                    trust::set_up_recovery(&account.client, &listener).await;
                }
            }
            Some(Command::RequestVerification) => {
                if let Some(account) = &mut account {
                    account.verification = trust::request(&account.client, &listener).await;
                }
            }
            Some(Command::AcceptVerification) => {
                if let Some(flow) = account.as_ref().and_then(|a| a.verification.as_ref()) {
                    flow.accept(&listener).await;
                }
            }
            Some(Command::ConfirmVerification(matches)) => {
                if let Some(flow) = account.as_ref().and_then(|a| a.verification.as_ref()) {
                    flow.confirm(matches, &listener).await;
                }
            }
            Some(Command::CancelVerification) => {
                if let Some(flow) = account.as_mut().and_then(|a| a.verification.take()) {
                    flow.cancel().await;
                    listener(Event::Verification(VerificationStep::Cancelled));
                }
            }
            Some(Command::Login {
                homeserver,
                username,
                password,
            }) => {
                if account.is_none() && signing_in.is_none() {
                    let method = Method::Password { username, password };
                    signing_in = Some(sign_in(&paths, homeserver, method, &listener, &done));
                }
            }
            Some(Command::LoginInBrowser { homeserver }) => {
                if account.is_none() && signing_in.is_none() {
                    let method = Method::Browser;
                    signing_in = Some(sign_in(&paths, homeserver, method, &listener, &done));
                }
            }
            Some(Command::LoginWithQrCode { homeserver }) => {
                if account.is_none() && signing_in.is_none() {
                    let (sender, check_code) = mpsc::unbounded_channel();
                    code_sender = Some(sender);
                    let method = Method::Qr { check_code };
                    signing_in = Some(sign_in(&paths, homeserver, method, &listener, &done));
                }
            }
            Some(Command::CheckCode(code)) => {
                if let Some(sender) = &code_sender {
                    let _ = sender.send(code);
                }
            }
            Some(Command::CancelLogin) => {
                if signing_in.take().is_some() {
                    login::clean_up(&paths).await;
                    // It may have finished while the news was on its way.
                    while finished.try_recv().is_ok() {}
                    listener(Event::Session(SessionState::LoggedOut));
                }
            }
            Some(Command::Logout) => {
                let Some(mut old) = account.take() else {
                    continue;
                };
                old.stop().await;
                if let Err(error) = old.client.logout().await {
                    listener(Event::Error(format!(
                        "Signed out here, but the server was not told: {error}"
                    )));
                }
                drop(old);
                if let Err(error) = paths.clear().await {
                    listener(Event::Error(error.to_string()));
                }
                listener(Event::Session(SessionState::LoggedOut));
            }
            Some(Command::OpenRoom(room_id)) => {
                if let Some(account) = &mut account {
                    open_room(account, &room_id, None, &listener).await;
                }
            }
            Some(Command::OpenThread { room_id, root }) => {
                if let Some(account) = &mut account {
                    open_room(account, &room_id, Some(root), &listener).await;
                }
            }
            Some(Command::SaveSettings(settings)) => {
                if let Err(error) = paths.save_settings(settings) {
                    listener(Event::Error(format!("Could not save the setting: {error}")));
                }
            }
            Some(Command::Pin { room_id, pinned }) => {
                let room = account
                    .as_ref()
                    .and_then(|account| account.client.get_room(&RoomId::parse(&room_id).ok()?));
                if let Some(room) = room
                    && let Err(error) = room.set_is_favourite(pinned, None).await
                {
                    listener(Event::Error(format!("Could not pin the chat: {error}")));
                }
            }
            Some(Command::CloseRoom) => {
                if let Some(account) = &mut account {
                    account.open = None;
                }
            }
            Some(Command::LoadOlder) => {
                if let Some(open) = account.as_ref().and_then(|a| a.open.as_ref()) {
                    paginate(
                        open.room_id.to_string(),
                        open.thread.clone(),
                        open.timeline.clone(),
                        listener.clone(),
                    );
                }
            }
            Some(Command::Send {
                room_id,
                body,
                reply_to,
            }) => {
                let Some((client, timeline)) = in_room(&account, &room_id, &listener) else {
                    continue;
                };
                // A failed send turns the queue off.
                client.send_queue().set_enabled(true).await;
                report(timeline::send(&timeline, body, reply_to).await, &listener);
            }
            Some(Command::Edit { room_id, key, body }) => {
                if let Some((_, timeline)) = in_room(&account, &room_id, &listener) {
                    let done = timeline::act(&timeline, &key, Action::Edit(body)).await;
                    report(done, &listener);
                }
            }
            Some(Command::React {
                room_id,
                key,
                reaction,
            }) => {
                if let Some((_, timeline)) = in_room(&account, &room_id, &listener) {
                    let done = timeline::act(&timeline, &key, Action::React(reaction)).await;
                    report(done, &listener);
                }
            }
            Some(Command::Delete { room_id, key }) => {
                if let Some((_, timeline)) = in_room(&account, &room_id, &listener) {
                    report(
                        timeline::act(&timeline, &key, Action::Delete).await,
                        &listener,
                    );
                }
            }
            Some(Command::MarkRead { room_id }) => {
                if let Some((_, timeline)) = in_room(&account, &room_id, &listener) {
                    tokio::spawn(async move {
                        if let Err(error) = timeline.mark_as_read(ReceiptType::Read).await {
                            warn!("Could not mark the room as read: {error}");
                        }
                    });
                }
            }
            Some(Command::FetchPicture { room_id, key }) => {
                if let Some((client, timeline)) = in_room(&account, &room_id, &listener) {
                    let listener = listener.clone();
                    tokio::spawn(async move {
                        let data = media::picture(&client, &timeline, &key)
                            .await
                            .inspect_err(|error| debug!("No picture: {error}"))
                            .ok()
                            .map(Arc::new);
                        listener(Event::Picture { room_id, key, data });
                    });
                }
            }
            Some(Command::SaveFile {
                room_id,
                key,
                folder,
            }) => {
                if let Some((client, timeline)) = in_room(&account, &room_id, &listener) {
                    let listener = listener.clone();
                    tokio::spawn(async move {
                        match media::save(&client, &timeline, &key, &folder).await {
                            Ok(path) => listener(Event::Saved(path)),
                            Err(error) => listener(Event::Error(error)),
                        }
                    });
                }
            }
            Some(Command::SendFile { room_id, path }) => {
                if let Some((client, timeline)) = in_room(&account, &room_id, &listener) {
                    client.send_queue().set_enabled(true).await;
                    let listener = listener.clone();
                    tokio::spawn(async move {
                        report(media::send_file(&timeline, path).await, &listener);
                    });
                }
            }
        }
    }

    if let Some(mut account) = account {
        account.stop().await;
    }
}

/// `listener`, asking on the way for the pictures that events mention.
fn with_avatars(listener: Listener, wanted: mpsc::UnboundedSender<String>) -> Listener {
    Arc::new(move |event| {
        let uris: Vec<&String> = match &event {
            Event::Rooms(rooms) => rooms
                .iter()
                .flat_map(|r| {
                    let mark = r.network.as_ref().and_then(|n| n.icon.as_ref());
                    r.avatar.iter().chain(mark)
                })
                .collect(),
            Event::Timeline { messages, .. } => messages
                .iter()
                .filter_map(|m| m.sender_avatar.as_ref())
                .collect(),
            _ => Vec::new(),
        };
        for uri in uris {
            let _ = wanted.send(uri.clone());
        }
        listener(event);
    })
}

/// The open room's client and timeline, if it is `room_id`.
fn in_room(
    account: &Option<Account>,
    room_id: &str,
    listener: &Listener,
) -> Option<(Client, Arc<Timeline>)> {
    let account = account.as_ref()?;
    let Some(open) = account.open.as_ref().filter(|o| o.room_id == room_id) else {
        listener(Event::Error("That room is no longer open".into()));
        return None;
    };
    Some((account.client.clone(), open.timeline.clone()))
}

fn report(done: Result<(), String>, listener: &Listener) {
    if let Err(error) = done {
        listener(Event::Error(error));
    }
}

/// The next request from another device to verify, while signed in.
async fn next_request(account: &mut Option<Account>) -> Option<String> {
    match account {
        Some(account) => account.requests.recv().await,
        None => std::future::pending().await,
    }
}

pub(crate) async fn build_client(
    paths: &Paths,
    homeserver: &str,
    passphrase: &str,
) -> Result<Client, String> {
    Client::builder()
        .server_name_or_homeserver_url(homeserver)
        .sqlite_store_with_cache_path(paths.store(), paths.cache_store(), Some(passphrase))
        // Access tokens from OAuth 2.0 are short-lived.
        .handle_refresh_tokens()
        // Threads are summed up on their first message.
        .with_threading_support(ThreadingSupport::Enabled {
            with_subscriptions: false,
        })
        .with_encryption_settings(EncryptionSettings {
            auto_enable_cross_signing: true,
            backup_download_strategy: BackupDownloadStrategy::AfterDecryptionFailure,
            auto_enable_backups: false,
        })
        .build()
        .await
        .map_err(|error| format!("Could not reach the homeserver: {error}"))
}

async fn restore(paths: &Paths) -> Result<Option<Client>, String> {
    let Some(stored) = paths.load().await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let StoredSession { public, secrets } = stored;
    let client = build_client(paths, &public.homeserver, &secrets.passphrase).await?;
    let restored = match public.client_id {
        Some(client_id) => {
            let session = OAuthSession {
                client_id: ClientId::new(client_id),
                user: UserSession {
                    meta: public.meta,
                    tokens: secrets.tokens,
                },
            };
            client
                .oauth()
                .restore_session(session, RoomLoadSettings::default())
                .await
        }
        None => {
            client
                .restore_session(MatrixSession {
                    meta: public.meta,
                    tokens: secrets.tokens,
                })
                .await
        }
    };
    restored.map_err(|error| format!("Could not restore the session: {error}"))?;
    Ok(Some(client))
}

async fn keep_tokens(paths: &Paths, client: &Client) -> Result<(), StorageError> {
    let (Some(mut stored), Some(tokens)) = (paths.load().await?, client.session_tokens()) else {
        return Ok(());
    };
    stored.secrets.tokens = tokens;
    paths.save(&stored).await
}

/// Signs in on a task of its own, which is stopped if dropped.
fn sign_in(
    paths: &Paths,
    homeserver: String,
    method: Method,
    listener: &Listener,
    done: &mpsc::UnboundedSender<Result<Client, String>>,
) -> Task {
    listener(Event::Session(SessionState::LoggingIn));
    let (paths, listener, done) = (paths.clone(), listener.clone(), done.clone());
    Task(tokio::spawn(async move {
        let _ = done.send(login::run(paths, homeserver, method, listener).await);
    }))
}

async fn start_account(
    client: Client,
    paths: &Paths,
    listener: &Listener,
    expired: &mpsc::UnboundedSender<()>,
) -> Account {
    let user_id = client
        .session_meta()
        .map(|SessionMeta { user_id, .. }| user_id.to_string())
        .unwrap_or_default();
    listener(Event::Session(SessionState::LoggedIn { user_id }));

    let (wanted, fetcher) = media::avatars(client.clone(), paths.avatar_cache(), listener.clone());
    let show = with_avatars(listener.clone(), wanted);
    let mut tasks = vec![fetcher, watch_rooms(client.clone(), show.clone())];

    let mut changes = client.subscribe_to_session_changes();
    let expired = expired.clone();
    let (stored, refreshed) = (paths.clone(), client.clone());
    tasks.push(Task(tokio::spawn(async move {
        while let Ok(change) = changes.recv().await {
            match change {
                SessionChange::UnknownToken(_) => {
                    let _ = expired.send(());
                }
                // The old tokens stop working: the next start needs these.
                SessionChange::TokensRefreshed => {
                    if let Err(error) = keep_tokens(&stored, &refreshed).await {
                        warn!("Could not save the new tokens: {error}");
                    }
                }
            }
        }
    })));
    notify::listen(&client, show.clone()).await;

    // Before sync starts, so that no request is missed.
    let (request_sender, requests) = mpsc::unbounded_channel();
    trust::listen(&client, request_sender);
    tasks.push(Task::new(trust::watch(client.clone(), listener.clone())));

    let sync = start_sync(&client, listener, &mut tasks).await;

    Account {
        client,
        sync,
        open: None,
        verification: None,
        requests,
        show,
        _tasks: tasks,
    }
}

/// Uses simplified sliding sync where the homeserver has it, and `/sync` where
/// it doesn't.
async fn start_sync(
    client: &Client,
    listener: &Listener,
    tasks: &mut Vec<Task>,
) -> Option<Arc<SyncService>> {
    let sliding = client
        .supported_versions()
        .await
        .is_ok_and(|v| v.features.contains(&FeatureFlag::Msc4186));

    if sliding {
        match SyncService::builder(client.clone()).build().await {
            Ok(service) => {
                let service = Arc::new(service);
                let mut states = service.state();
                service.start().await;
                tasks.push(bridge::sync(client.clone()));
                let (watched, listener) = (Arc::downgrade(&service), listener.clone());
                tasks.push(Task(tokio::spawn(async move {
                    while let Some(state) = states.next().await {
                        match state {
                            SyncState::Running => listener(Event::Online(true)),
                            SyncState::Error(error) => {
                                warn!("Sync failed: {error}");
                                listener(Event::Online(false));
                                sleep(Duration::from_secs(5)).await;
                                let Some(service) = watched.upgrade() else {
                                    break;
                                };
                                service.start().await;
                            }
                            SyncState::Offline => listener(Event::Online(false)),
                            SyncState::Idle | SyncState::Terminated => {}
                        }
                    }
                })));
                return Some(service);
            }
            Err(error) => warn!("Could not start sliding sync: {error}"),
        }
    }

    let (client, listener) = (client.clone(), listener.clone());
    tasks.push(Task(tokio::spawn(async move {
        let mut settings = SyncSettings::new().timeout(Duration::from_secs(30));
        loop {
            match client.sync_once(settings.clone()).await {
                Ok(response) => {
                    listener(Event::Online(true));
                    settings = settings.token(response.next_batch);
                }
                Err(error) => {
                    warn!("Sync failed: {error}");
                    listener(Event::Online(false));
                    sleep(Duration::from_secs(5)).await;
                }
            }
        }
    })));
    None
}

/// Sends the room list now, and again after anything changes.
fn watch_rooms(client: Client, listener: Listener) -> Task {
    let mut updates = client.room_info_notable_update_receiver();
    let mut syncs = client.subscribe_to_all_room_updates();
    Task(tokio::spawn(async move {
        let mut last = None;
        loop {
            let rooms = room_summaries(&client).await;
            if last.as_ref() != Some(&rooms) {
                listener(Event::Rooms(rooms.clone()));
                last = Some(rooms);
            }
            // A lagging receiver is as good as an update: everything is reread.
            tokio::select! {
                _ = updates.recv() => {}
                _ = syncs.recv() => {}
            }
            // One pass for a burst of changes.
            sleep(Duration::from_millis(200)).await;
            updates = updates.resubscribe();
            syncs = syncs.resubscribe();
        }
    }))
}

async fn room_summaries(client: &Client) -> Vec<RoomSummary> {
    let mut rooms = Vec::new();
    for room in client.joined_rooms() {
        if !room.is_space() {
            rooms.push(summary(&room).await);
        }
    }
    sort_rooms(&mut rooms);
    rooms
}

/// The room's picture, or for a direct chat without one, the other person's.
async fn avatar(room: &Room) -> Option<String> {
    if let Some(uri) = room.avatar_url() {
        return Some(uri.to_string());
    }
    if !room.is_direct().await.unwrap_or_default() {
        return None;
    }
    let other = room.direct_targets().into_iter().next()?;
    let member = room
        .get_member_no_sync(<&UserId>::try_from(other.as_str()).ok()?)
        .await
        .ok()??;
    member.avatar_url().map(ToString::to_string)
}

async fn summary(room: &Room) -> RoomSummary {
    let name = match room.display_name().await {
        Ok(name) => name.to_string(),
        Err(error) => {
            debug!("Could not name a room: {error}");
            room.room_id().to_string()
        }
    };
    let counts = room.unread_notification_counts();
    RoomSummary {
        id: room.room_id().to_string(),
        name,
        is_direct: room.is_direct().await.unwrap_or_default(),
        is_favourite: room.is_favourite() && !room.is_low_priority(),
        network: bridge::network(room).await,
        in_call: room.has_active_room_call(),
        is_encrypted: room.encryption_state().is_encrypted(),
        // Sliding sync has no counts on some homeservers (Synapse), so take the
        // SDK's own where the server's is lower, as the GTK app does.
        unread: counts
            .notification_count
            .max(room.num_unread_notifications()),
        mentions: counts.highlight_count.max(room.num_unread_mentions()),
        last_activity: room
            .latest_event_timestamp()
            .map_or(0, |t| u64::from(t.get())),
        avatar: avatar(room).await,
    }
}

async fn open_room(
    account: &mut Account,
    room_id: &str,
    thread: Option<String>,
    listener: &Listener,
) {
    account.open = None;
    let Ok(room_id) = RoomId::parse(room_id) else {
        return;
    };
    let Some(room) = account
        .client
        .get_room(&room_id)
        .filter(|r| r.state() == RoomState::Joined)
    else {
        listener(Event::Error("You are not in this room".into()));
        return;
    };
    if let Some(sync) = &account.sync {
        sync.room_list_service()
            .set_room_subscriptions(&[&room_id])
            .await;
    }
    let focus = match &thread {
        None => TimelineFocus::Live {
            hide_threaded_events: true,
        },
        Some(root) => match EventId::parse(root) {
            Ok(thread_id) => TimelineFocus::Thread { thread_id },
            Err(_) => return,
        },
    };
    let timeline = match room.timeline_builder().with_focus(focus).build().await {
        Ok(timeline) => Arc::new(timeline),
        Err(error) => {
            listener(Event::Error(format!("Could not open the room: {error}")));
            return;
        }
    };

    let own = account
        .client
        .user_id()
        .map(ToString::to_string)
        .unwrap_or_default();
    let updates = timeline::watch(
        room_id.to_string(),
        thread.clone(),
        timeline.clone(),
        own,
        account.show.clone(),
    )
    .await;

    paginate(
        room_id.to_string(),
        thread.clone(),
        timeline.clone(),
        listener.clone(),
    );
    account.open = Some(Open {
        thread,
        room_id,
        timeline,
        _updates: updates,
    });
}

fn paginate(room_id: String, thread: Option<String>, timeline: Arc<Timeline>, listener: Listener) {
    tokio::spawn(async move {
        let older = match timeline.paginate_backwards(PAGE).await {
            Ok(true) => Older::None,
            Ok(false) => Older::More,
            Err(error) => {
                listener(Event::Error(format!(
                    "Could not load older messages: {error}"
                )));
                Older::Failed
            }
        };
        listener(Event::Paginated {
            room_id,
            thread,
            older,
        });
    });
}
