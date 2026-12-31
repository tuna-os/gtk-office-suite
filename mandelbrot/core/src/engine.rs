//! The Matrix client behind a front end: login, sync, rooms and timelines.

use std::{sync::Arc, thread, time::Duration};

use futures_util::StreamExt;
use matrix_sdk::{
    Client, Room, RoomState, SessionChange, SessionMeta,
    authentication::matrix::MatrixSession,
    config::SyncSettings,
    encryption::{BackupDownloadStrategy, EncryptionSettings},
    ruma::{
        OwnedRoomId, RoomId,
        api::FeatureFlag,
        events::room::message::{MessageType, RoomMessageEventContent},
    },
};
use matrix_sdk_ui::{
    eyeball_im::Vector,
    sync_service::{State as SyncState, SyncService},
    timeline::{
        EventSendState, MsgLikeKind, RoomExt, Timeline, TimelineDetails, TimelineItem,
        TimelineItemContent,
    },
};
use rand::distr::{Alphanumeric, SampleString};
use tokio::{sync::mpsc, task::JoinHandle, time::sleep};
use tracing::{debug, warn};

use crate::{
    Body, Delivery, Message, Paths, RoomSummary, Trust, VerificationStep, check_homeserver_url,
    sort_rooms,
    storage::{DataLock, PublicSession, Secrets, StoredSession},
    trust::{self, Flow},
};

/// The name the homeserver's session list shows for this device.
const DEVICE_NAME: &str = "Mandelbrot (Rune preview)";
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
    /// Signs out and deletes this front end's data.
    Logout,
    /// Follows a room's timeline, instead of any other.
    OpenRoom(String),
    /// Stops following the open room.
    CloseRoom,
    /// Loads older messages of the open room.
    LoadOlder,
    /// Sends Markdown to the open room. Nothing is sent if `room_id` isn't it.
    Send { room_id: String, body: String },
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
    /// A request for older messages of a room is over.
    Paginated {
        room_id: String,
        older: Older,
    },
    /// The open room's messages, oldest first.
    Timeline {
        room_id: String,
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
    _tasks: Vec<Task>,
}

impl Account {
    async fn stop(&mut self) {
        self.open = None;
        self.verification = None;
        if let Some(sync) = &self.sync {
            sync.stop().await;
        }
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

    let (expired_sender, mut expired) = mpsc::unbounded_channel();
    listener(Event::Session(SessionState::Restoring));
    let mut account = match restore(&paths).await {
        Ok(Some(client)) => Some(start_account(client, &listener, &expired_sender).await),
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

    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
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
                if account.is_some() {
                    continue;
                }
                listener(Event::Session(SessionState::LoggingIn));
                match login(&paths, &homeserver, &username, &password).await {
                    Ok(client) => {
                        account = Some(start_account(client, &listener, &expired_sender).await);
                    }
                    Err(error) => {
                        listener(Event::Error(error));
                        listener(Event::Session(SessionState::LoggedOut));
                    }
                }
            }
            Some(Command::Logout) => {
                let Some(mut old) = account.take() else {
                    continue;
                };
                old.stop().await;
                if let Err(error) = old.client.matrix_auth().logout().await {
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
                    open_room(account, &room_id, &listener).await;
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
                        open.timeline.clone(),
                        listener.clone(),
                    );
                }
            }
            Some(Command::Send { room_id, body }) => {
                let Some(account) = &account else { continue };
                let Some(open) = account.open.as_ref().filter(|o| o.room_id == *room_id) else {
                    listener(Event::Error("The message was not sent".into()));
                    continue;
                };
                // A failed send turns the queue off.
                account.client.send_queue().set_enabled(true).await;
                let content = RoomMessageEventContent::text_markdown(body);
                if let Err(error) = open.timeline.send(content.into()).await {
                    listener(Event::Error(format!("The message was not sent: {error}")));
                }
            }
        }
    }

    if let Some(mut account) = account {
        account.stop().await;
    }
}

/// The next request from another device to verify, while signed in.
async fn next_request(account: &mut Option<Account>) -> Option<String> {
    match account {
        Some(account) => account.requests.recv().await,
        None => std::future::pending().await,
    }
}

async fn build_client(paths: &Paths, homeserver: &str, passphrase: &str) -> Result<Client, String> {
    Client::builder()
        .server_name_or_homeserver_url(homeserver)
        .sqlite_store_with_cache_path(paths.store(), paths.cache_store(), Some(passphrase))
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
    client
        .restore_session(MatrixSession {
            meta: public.meta,
            tokens: secrets.tokens,
        })
        .await
        .map_err(|error| format!("Could not restore the session: {error}"))?;
    Ok(Some(client))
}

async fn login(
    paths: &Paths,
    homeserver: &str,
    username: &str,
    password: &str,
) -> Result<Client, String> {
    let homeserver = homeserver.trim();
    // Refuse before anything is requested over plain HTTP.
    if homeserver.contains("://")
        && !url::Url::parse(homeserver).is_ok_and(|u| check_homeserver_url(&u))
    {
        return Err("The homeserver must use HTTPS".into());
    }
    paths
        .check_secret_store()
        .await
        .map_err(|e| e.to_string())?;
    // What is left of an earlier account can't be used by a new device.
    paths.clear().await.map_err(|e| e.to_string())?;
    let passphrase = Alphanumeric.sample_string(&mut rand::rng(), 32);

    let result = async {
        let client = build_client(paths, homeserver, &passphrase).await?;
        // Discovery can lead to another URL than the one typed.
        if !check_homeserver_url(&client.homeserver()) {
            return Err("The homeserver must use HTTPS".to_owned());
        }
        client
            .matrix_auth()
            .login_username(username.trim(), password)
            .initial_device_display_name(DEVICE_NAME)
            .await
            .map_err(|error| format!("Could not sign in: {error}"))?;
        let session = client
            .matrix_auth()
            .session()
            .ok_or("The server did not give a session")?;
        paths
            .save(&StoredSession {
                public: PublicSession {
                    homeserver: client.homeserver().to_string(),
                    meta: session.meta,
                    client_id: None,
                },
                secrets: Secrets {
                    passphrase: passphrase.clone(),
                    tokens: session.tokens,
                },
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(client)
    }
    .await;

    if result.is_err()
        && let Err(error) = paths.clear().await
    {
        warn!("Could not clean up after a failed login: {error}");
    }
    result
}

async fn start_account(
    client: Client,
    listener: &Listener,
    expired: &mpsc::UnboundedSender<()>,
) -> Account {
    let user_id = client
        .session_meta()
        .map(|SessionMeta { user_id, .. }| user_id.to_string())
        .unwrap_or_default();
    listener(Event::Session(SessionState::LoggedIn { user_id }));

    let mut tasks = vec![watch_rooms(client.clone(), listener.clone())];

    let mut changes = client.subscribe_to_session_changes();
    let expired = expired.clone();
    tasks.push(Task(tokio::spawn(async move {
        while let Ok(change) = changes.recv().await {
            if matches!(change, SessionChange::UnknownToken(_)) {
                let _ = expired.send(());
            }
        }
    })));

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
        is_favourite: room.is_favourite(),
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
    }
}

async fn open_room(account: &mut Account, room_id: &str, listener: &Listener) {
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
    let timeline = match room.timeline().await {
        Ok(timeline) => Arc::new(timeline),
        Err(error) => {
            listener(Event::Error(format!("Could not open the room: {error}")));
            return;
        }
    };

    let (mut items, mut diffs) = timeline.subscribe().await;
    let (id, out) = (room_id.to_string(), listener.clone());
    let updates = Task(tokio::spawn(async move {
        let emit = |items: &Vector<Arc<TimelineItem>>| {
            out(Event::Timeline {
                room_id: id.clone(),
                messages: items.iter().filter_map(|item| message(item)).collect(),
            });
        };
        emit(&items);
        while let Some(batch) = diffs.next().await {
            for diff in batch {
                diff.apply(&mut items);
            }
            emit(&items);
        }
    }));

    paginate(room_id.to_string(), timeline.clone(), listener.clone());
    account.open = Some(Open {
        room_id,
        timeline,
        _updates: updates,
    });
}

fn paginate(room_id: String, timeline: Arc<Timeline>, listener: Listener) {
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
        listener(Event::Paginated { room_id, older });
    });
}

/// A timeline item as a message. State changes and dividers are left out.
fn message(item: &TimelineItem) -> Option<Message> {
    let event = item.as_event()?;
    let TimelineItemContent::MsgLike(content) = event.content() else {
        return None;
    };
    let mut edited = false;
    let body = match &content.kind {
        MsgLikeKind::Message(message) => {
            edited = message.is_edited();
            match message.msgtype() {
                MessageType::Text(t) => Body::Text(t.body.clone()),
                MessageType::Notice(t) => Body::Text(t.body.clone()),
                MessageType::Emote(t) => Body::Text(format!("* {}", t.body)),
                MessageType::Image(_) => Body::Placeholder("Image".into()),
                MessageType::Video(_) => Body::Placeholder("Video".into()),
                MessageType::Audio(_) => Body::Placeholder("Audio".into()),
                MessageType::File(_) => Body::Placeholder("File".into()),
                MessageType::Location(_) => Body::Placeholder("Location".into()),
                _ => Body::Text(message.body().to_owned()),
            }
        }
        MsgLikeKind::Sticker(_) => Body::Placeholder("Sticker".into()),
        MsgLikeKind::Poll(_) => Body::Placeholder("Poll".into()),
        MsgLikeKind::Redacted => Body::Redacted,
        MsgLikeKind::UnableToDecrypt(_) => Body::UnableToDecrypt,
        _ => Body::Placeholder("Unsupported message".into()),
    };
    let sender = event.sender().to_string();
    let sender_name = match event.sender_profile() {
        TimelineDetails::Ready(profile) => profile.display_name.clone(),
        _ => None,
    }
    .unwrap_or_else(|| sender.clone());
    Some(Message {
        key: item.unique_id().0.clone(),
        sender,
        sender_name,
        own: event.is_own(),
        body,
        edited,
        timestamp: u64::from(event.timestamp().get()),
        delivery: match event.send_state() {
            Some(EventSendState::NotSentYet { .. }) => Delivery::Sending,
            Some(EventSendState::SendingFailed { .. }) => Delivery::Failed,
            Some(EventSendState::Sent { .. }) | None => Delivery::Sent,
        },
    })
}
