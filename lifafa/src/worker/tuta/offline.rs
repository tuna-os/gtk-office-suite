//! Mail kept offline (#536) on a Tuta account: once the background index is
//! in, the period's messages are decrypted and stored one a step, so a
//! request waits behind one message at most.

use crate::cache::Cache;
use crate::config::{AccountConfig, OfflineMail};
use crate::worker::offline::{keep, Offline, RECHECK};
use crate::worker::tuta::index::{run, TutaState};
use crate::worker::tuta::mime::mime_message;
use crate::worker::tuta::wire::message;

/// The account as Tuta's offline step sees it (#2535): "Newest messages"
/// keeps the last week. Tuta's list brings no bodies, so with no period
/// nothing was ever on disk and every message opened cost a helper sign-in
/// of two to three seconds, one per message of a conversation. An account
/// that names its own period keeps that.
pub(super) fn kept(account: &AccountConfig) -> std::borrow::Cow<'_, AccountConfig> {
    if account.offline_mail == OfflineMail::Newest {
        let mut week = account.clone();
        week.offline_mail = OfflineMail::Week;
        std::borrow::Cow::Owned(week)
    } else {
        std::borrow::Cow::Borrowed(account)
    }
}

/// The pause when the account has no usable sign-in, before the next try.
const NO_SESSION: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// One step: queue what the period lacks if nothing is, then download the
/// next message.
pub(super) async fn tuta_offline_step(
    account: &AccountConfig,
    account_id: u32,
    cache: Option<&Cache>,
    state: &TutaState,
    offline: &mut Offline,
) {
    let account = &*kept(account);
    let Some(c) = cache else {
        offline.rest(RECHECK);
        return;
    };
    if !offline.fill(c, account_id, account) {
        return;
    }
    let Some((path, uid)) = offline.next() else {
        return;
    };
    // The index listed every id; mail it did not name is gone from the
    // server since the cache had it.
    let Some(id) = state.uids.get(&uid).cloned() else {
        offline.not_kept(&path, uid);
        return;
    };
    // A sign-in that needs renewing is said by the next request the user
    // makes, not by a background download.
    let Ok(client) = state.client(account) else {
        offline.restore(&path, &[uid]);
        offline.rest(NO_SESSION);
        return;
    };
    match run(move || message(&client, &id).and_then(|reply| mime_message(&reply))).await {
        Ok(raw) => {
            offline.succeeded();
            if !keep(c, account_id, &path, uid, &raw, account.offline_attachments) {
                offline.not_kept(&path, uid);
            }
        }
        Err(e) => offline.failed(&path, &[uid], &e.code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::offline::Offline;

    /// #2535: under "Newest messages" a Tuta account keeps its last week,
    /// so its offline step has work; a period of its own is left as it is.
    #[test]
    fn newest_messages_keeps_a_week_of_tuta_mail() {
        let mut account = crate::config::blank_account();
        account.offline_mail = OfflineMail::Newest;
        assert!(
            !Offline::wanted(&account),
            "on its own, Newest keeps nothing"
        );
        assert_eq!(kept(&account).offline_mail, OfflineMail::Week);
        assert!(Offline::wanted(&kept(&account)));
        account.offline_mail = OfflineMail::Year;
        assert_eq!(kept(&account).offline_mail, OfflineMail::Year);
    }
}
