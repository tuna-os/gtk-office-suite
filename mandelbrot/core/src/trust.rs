//! Device verification and recovery: what makes a session safe to rely on.

use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use matrix_sdk::{
    Client,
    encryption::{
        VerificationState,
        recovery::RecoveryState,
        verification::{
            SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState,
        },
    },
    ruma::events::key::verification::{
        VerificationMethod, request::ToDeviceKeyVerificationRequestEvent,
    },
};
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::warn;

use crate::{
    Event,
    engine::{Listener, Task},
};

/// Whether the account's secrets are backed up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recovery {
    #[default]
    Unknown,
    /// There is a recovery key and this device has the secrets.
    Enabled,
    /// There is no recovery key: losing every device loses the history.
    Disabled,
    /// There is one, but this device lacks secrets it unlocks.
    Incomplete,
}

/// How far this device and the account can be relied on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trust {
    /// Signed by the account's identity. `None` until known.
    pub verified: Option<bool>,
    pub recovery: Recovery,
}

/// One of the seven pictures compared in a verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Emoji {
    pub symbol: String,
    pub description: String,
}

/// How a verification is going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerificationStep {
    /// Another of our devices asks to verify with this one.
    Requested,
    /// Waiting for the other device.
    Waiting,
    /// Compare these with the other device's.
    Emoji(Vec<Emoji>),
    /// Both devices agreed.
    Done,
    /// It was given up, here or there.
    Cancelled,
}

type Sas = Arc<Mutex<Option<SasVerification>>>;

/// A verification under way.
pub(crate) struct Flow {
    request: VerificationRequest,
    sas: Sas,
    _task: Task,
}

impl Flow {
    pub(crate) fn is_over(&self) -> bool {
        self.request.is_done() || self.request.is_cancelled()
    }

    pub(crate) async fn accept(&self, listener: &Listener) {
        let methods = vec![VerificationMethod::SasV1];
        match self.request.accept_with_methods(methods).await {
            Ok(()) => listener(Event::Verification(VerificationStep::Waiting)),
            Err(error) => listener(Event::Error(format!("Could not verify: {error}"))),
        }
    }

    pub(crate) async fn confirm(&self, matches: bool, listener: &Listener) {
        let sas = self.sas.lock().expect("not poisoned").clone();
        let Some(sas) = sas else { return };
        let result = if matches {
            listener(Event::Verification(VerificationStep::Waiting));
            sas.confirm().await
        } else {
            sas.mismatch().await
        };
        if let Err(error) = result {
            listener(Event::Error(format!("Could not verify: {error}")));
        }
    }

    pub(crate) async fn cancel(&self) {
        if let Err(error) = self.request.cancel().await {
            warn!("Could not cancel the verification: {error}");
        }
    }
}

/// Passes on the flow IDs of requests from our own other devices. Requests from
/// other people aren't handled yet.
pub(crate) fn listen(client: &Client, requests: mpsc::UnboundedSender<String>) {
    client.add_event_handler(
        move |event: ToDeviceKeyVerificationRequestEvent, client: Client| {
            let requests = requests.clone();
            async move {
                if client.user_id() == Some(&*event.sender) {
                    let _ = requests.send(event.content.transaction_id.to_string());
                }
            }
        },
    );
}

/// Says how trusted we are, now and whenever it changes.
pub(crate) fn watch(client: Client, listener: Listener) -> JoinHandle<()> {
    tokio::spawn(async move {
        let encryption = client.encryption();
        let mut verification = encryption.verification_state();
        let mut recovery = std::pin::pin!(encryption.recovery().state_stream());
        encryption.wait_for_e2ee_initialization_tasks().await;
        let mut last = None;
        loop {
            let trust = Trust {
                verified: match verification.get() {
                    VerificationState::Unknown => None,
                    VerificationState::Verified => Some(true),
                    VerificationState::Unverified => Some(false),
                },
                recovery: match encryption.recovery().state() {
                    RecoveryState::Unknown => Recovery::Unknown,
                    RecoveryState::Enabled => Recovery::Enabled,
                    RecoveryState::Disabled => Recovery::Disabled,
                    RecoveryState::Incomplete => Recovery::Incomplete,
                },
            };
            if last != Some(trust) {
                listener(Event::Trust(trust));
                last = Some(trust);
            }
            tokio::select! {
                Some(_) = verification.next() => {}
                Some(_) = recovery.next() => {}
                else => break,
            }
        }
    })
}

pub(crate) async fn recover(client: &Client, key: &str, listener: &Listener) {
    if let Err(error) = client.encryption().recovery().recover(key.trim()).await {
        listener(Event::Error(format!("Could not recover: {error}")));
    }
}

/// Only for an account without recovery: replacing an existing key would lock
/// its other users out of what it protects.
pub(crate) async fn set_up_recovery(client: &Client, listener: &Listener) {
    let recovery = client.encryption().recovery();
    if recovery.state() != RecoveryState::Disabled {
        listener(Event::Error(
            "This account already has a recovery key".into(),
        ));
        return;
    }
    match recovery.enable().wait_for_backups_to_upload().await {
        Ok(key) => listener(Event::RecoveryKey(key)),
        Err(error) => listener(Event::Error(format!("Could not set up recovery: {error}"))),
    }
}

/// Asks our other devices to verify this one.
pub(crate) async fn request(client: &Client, listener: &Listener) -> Option<Flow> {
    let user_id = client.user_id()?.to_owned();
    let request = async {
        let identity = client
            .encryption()
            .request_user_identity(&user_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("this account has no verification identity yet")?;
        identity
            .request_verification_with_methods(vec![VerificationMethod::SasV1])
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    match request {
        Ok(request) => {
            listener(Event::Verification(VerificationStep::Waiting));
            Some(follow(request, true, listener.clone()))
        }
        Err(error) => {
            listener(Event::Error(format!("Could not verify: {error}")));
            None
        }
    }
}

/// A request that arrived from another device.
pub(crate) async fn incoming(client: &Client, flow_id: &str, listener: &Listener) -> Option<Flow> {
    let request = client
        .encryption()
        .get_verification_request(client.user_id()?, flow_id)
        .await?;
    listener(Event::Verification(VerificationStep::Requested));
    Some(follow(request, false, listener.clone()))
}

/// Drives a request to its end. The side that asked starts the emoji exchange.
fn follow(request: VerificationRequest, ours: bool, listener: Listener) -> Flow {
    let sas = Sas::default();
    let (watched, slot) = (request.clone(), sas.clone());
    let task = Task::new(tokio::spawn(async move {
        let mut states = watched.changes();
        // Where it is now, then every change.
        let mut state = Some(watched.state());
        while let Some(current) = state {
            match current {
                VerificationRequestState::Ready { .. } if ours => {
                    if let Err(error) = watched.start_sas().await {
                        warn!("Could not start the emoji comparison: {error}");
                    }
                }
                VerificationRequestState::Transitioned {
                    verification: Verification::SasV1(sas),
                } => {
                    *slot.lock().expect("not poisoned") = Some(sas.clone());
                    compare(sas, &listener).await;
                    return;
                }
                VerificationRequestState::Cancelled(_) => {
                    listener(Event::Verification(VerificationStep::Cancelled));
                    return;
                }
                VerificationRequestState::Done => {
                    listener(Event::Verification(VerificationStep::Done));
                    return;
                }
                _ => {}
            }
            state = states.next().await;
        }
    }));
    Flow {
        request,
        sas,
        _task: task,
    }
}

async fn compare(sas: SasVerification, listener: &Listener) {
    let mut states = sas.changes();
    let mut state = Some(sas.state());
    if !sas.we_started()
        && let Err(error) = sas.accept().await
    {
        warn!("Could not accept the emoji comparison: {error}");
    }
    while let Some(current) = state {
        match current {
            SasState::KeysExchanged {
                emojis: Some(emojis),
                ..
            } => {
                let emoji = emojis
                    .emojis
                    .iter()
                    .map(|e| Emoji {
                        symbol: e.symbol.to_owned(),
                        description: e.description.to_owned(),
                    })
                    .collect();
                listener(Event::Verification(VerificationStep::Emoji(emoji)));
            }
            SasState::Done { .. } => {
                listener(Event::Verification(VerificationStep::Done));
                return;
            }
            SasState::Cancelled(_) => {
                listener(Event::Verification(VerificationStep::Cancelled));
                return;
            }
            _ => {}
        }
        state = states.next().await;
    }
}
