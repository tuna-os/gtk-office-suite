//! What a mail worker says, turned into AppMsg.

use crate::worker::WorkerEvent;

use super::msg::AppMsg;

/// Whether what a replaced worker said is still taken. Messages tied to an
/// account slot are dropped unless they carry the origin account's address.
pub(super) fn outlives_worker(msg: &AppMsg) -> bool {
    matches!(
        msg,
        AppMsg::SendDone { .. }
            | AppMsg::Unsent { .. }
            | AppMsg::SentFiledHere
            | AppMsg::BulkComplete
            | AppMsg::CopyProgress { .. }
            | AppMsg::RawExported { .. }
            | AppMsg::RawImported { .. }
            | AppMsg::Notice(_)
            // Fork-only: keyed by address, and the session before it is spent.
            | AppMsg::HelperSessionRotated { .. }
    )
}

/// Find the current slot for a worker's account after settings may have
/// reordered or removed accounts.
pub(super) fn account_id_for_email<'a>(
    account_emails: impl IntoIterator<Item = &'a str>,
    email: &str,
) -> Option<u32> {
    account_emails
        .into_iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(email))
        .map(|index| index as u32 + 1)
}

pub(super) fn map_event(
    account_id: u32,
    event: WorkerEvent,
    account_email: Option<&str>,
) -> AppMsg {
    match event {
        WorkerEvent::AttachmentsScanned {
            folder_path,
            added,
            remaining,
        } => AppMsg::AttachmentsScanned {
            account_id,
            folder_path,
            added,
            remaining,
        },
        WorkerEvent::BulkComplete => AppMsg::BulkComplete,
        WorkerEvent::BulkSettled { path, uids, ok } => AppMsg::BulkSettled {
            account_id,
            path,
            uids,
            ok,
        },
        WorkerEvent::Related {
            message_id,
            messages,
        } => AppMsg::Related {
            account_id,
            message_id,
            messages,
        },
        WorkerEvent::ThreadSummaries { summaries } => AppMsg::ThreadSummaries {
            account_id,
            summaries,
        },
        WorkerEvent::Account(a) => AppMsg::SetAccount(a),
        WorkerEvent::Identities(identities) => AppMsg::ServerIdentities {
            account_id,
            identities,
        },
        WorkerEvent::Folders(folders) => AppMsg::SetFolders {
            account_id,
            folders,
        },
        WorkerEvent::Hierarchy(hierarchy) => AppMsg::SetHierarchy {
            account_id,
            hierarchy,
        },
        WorkerEvent::FolderMadeAt { asked, made } => AppMsg::FolderMadeAt {
            account_id,
            asked,
            made,
        },
        WorkerEvent::Messages {
            folder_id,
            messages,
        } => AppMsg::Messages {
            account_id,
            folder_id,
            messages,
        },
        WorkerEvent::TextFound { gen, hits, done } => AppMsg::TextFound {
            account_id,
            gen,
            hits,
            done,
        },
        WorkerEvent::BodyHits { folder_id, hits } => AppMsg::BodyHits {
            account_id,
            folder_id,
            hits,
        },
        WorkerEvent::MessagesAppend {
            folder_id,
            messages,
        } => AppMsg::MessagesAppend {
            account_id,
            folder_id,
            messages,
        },
        WorkerEvent::Located { message_id, hit } => AppMsg::MidLocated {
            account_id,
            message_id,
            hit,
        },
        WorkerEvent::KeywordsFound(findings) => AppMsg::KeywordsFound {
            account_id,
            findings,
        },
        WorkerEvent::Quota(quota) => AppMsg::QuotaFound { account_id, quota },
        WorkerEvent::FolderCounted { path, count } => AppMsg::FolderCounted {
            account_id,
            path,
            count,
        },
        WorkerEvent::KeywordsSynced { paths } => AppMsg::KeywordsSynced { account_id, paths },
        WorkerEvent::FlagsSynced { paths } => AppMsg::FlagsSynced { account_id, paths },
        WorkerEvent::Restored {
            folder_id,
            message_ids,
        } => AppMsg::UndoRestored {
            account_id,
            folder_id,
            message_ids,
        },
        WorkerEvent::Unsnoozed { message_ids, done } => AppMsg::Unsnoozed {
            account_id,
            message_ids,
            done,
        },
        WorkerEvent::BackfillDone { folder_id } => AppMsg::BackfillDone {
            account_id,
            folder_id,
        },
        WorkerEvent::FolderSynced { folder_id } => AppMsg::FolderSynced {
            account_id,
            folder_id,
        },
        WorkerEvent::FolderUnread {
            folder_id,
            unread,
            total,
        } => AppMsg::FolderUnread {
            account_id,
            folder_id,
            unread,
            total,
        },
        WorkerEvent::SnoozedCount { path, count } => AppMsg::SnoozedCount {
            account_id,
            path,
            count,
        },
        WorkerEvent::FolderUnreadByPath {
            path,
            unread,
            total,
        } => AppMsg::FolderUnreadByPath {
            account_id,
            path,
            unread,
            total,
        },
        WorkerEvent::SeenSettled { path, uid } => AppMsg::SeenSettled {
            account_id,
            path,
            uid,
        },
        WorkerEvent::FlagsSettled {
            path,
            uids,
            flag,
            ok,
        } => AppMsg::FlagsSettled {
            account_id,
            path,
            uids,
            flag,
            ok,
        },
        WorkerEvent::Answered {
            path,
            uid,
            forwarded,
        } => AppMsg::Answered {
            account_id,
            path,
            uid,
            forwarded,
        },
        WorkerEvent::TagsSettled {
            path,
            uids,
            keyword,
            ok,
        } => AppMsg::TagsSettled {
            account_id,
            path,
            uids,
            keyword,
            ok,
        },
        WorkerEvent::TagSettled { path, uid, keyword } => AppMsg::TagSettled {
            account_id,
            path,
            uid,
            keyword,
        },
        WorkerEvent::MovesSettled { path, uids } => AppMsg::MovesSettled {
            account_id,
            path,
            uids,
        },
        WorkerEvent::RawExported { token, raw } => AppMsg::RawExported { token, raw },
        WorkerEvent::RawImported { token, result } => AppMsg::RawImported { token, result },
        WorkerEvent::AttachmentDeleted {
            message_id,
            path,
            uid,
            new_uid,
            name,
            size,
        } => AppMsg::AttachmentDeleted {
            account_id,
            message_id,
            path,
            uid,
            new_uid,
            name,
            size,
        },
        WorkerEvent::AttachmentNotDeleted {
            message_id,
            name,
            size,
        } => AppMsg::AttachmentNotDeleted {
            account_id,
            message_id,
            name,
            size,
        },
        WorkerEvent::Gone {
            message_id,
            path,
            uid,
        } => AppMsg::MessageGone {
            account_id,
            message_id,
            path,
            uid,
        },
        WorkerEvent::RefsRepaired { folder_id } => AppMsg::RefsRepaired {
            account_id,
            folder_id,
        },
        WorkerEvent::Body {
            message_id,
            path,
            body,
        } => {
            let body = crate::desktop::legacy::current_markup(body);
            AppMsg::Body {
                account_id,
                message_id,
                path,
                body,
            }
        }
        WorkerEvent::SenderChecked {
            path,
            message_id,
            check,
        } => AppMsg::SenderChecked {
            account_id,
            path,
            message_id,
            check: Box::new(check),
        },
        WorkerEvent::Source { message_id, text } => AppMsg::Source {
            account_id,
            message_id,
            text,
        },
        WorkerEvent::Attachments {
            path,
            message_id,
            items,
        } => AppMsg::Attachments {
            account_id,
            path,
            message_id,
            items,
        },
        WorkerEvent::AttachmentsPending { path, message_id } => AppMsg::AttachmentsPending {
            account_id,
            path,
            message_id,
        },
        WorkerEvent::NoAttachments { path, message_id } => AppMsg::NoAttachments {
            account_id,
            path,
            message_id,
        },
        WorkerEvent::HasAttachments { path, message_id } => AppMsg::HasAttachments {
            account_id,
            path,
            message_id,
        },
        WorkerEvent::Sent => AppMsg::Sent { account_id },
        WorkerEvent::SendDone { ticket, sent } => AppMsg::SendDone { ticket, sent },
        WorkerEvent::Stopped => AppMsg::WorkerStopped { account_id },
        WorkerEvent::Unsent(message) => AppMsg::Unsent {
            account_email: account_email.map(str::to_owned),
            message,
        },
        WorkerEvent::EditQueued { id } => AppMsg::EditQueuedOutbox { account_id, id },
        WorkerEvent::Outbox { items } => AppMsg::OutboxItems { account_id, items },
        WorkerEvent::Notice(text) => AppMsg::Notice(text),
        WorkerEvent::DraftSaved {
            autosave,
            message_id,
            template,
        } => AppMsg::DraftSaved {
            account_id,
            autosave,
            message_id,
            template,
        },
        WorkerEvent::Status(text) => AppMsg::Status { account_id, text },
        WorkerEvent::CopyProgress { left } => AppMsg::CopyProgress { left },
        WorkerEvent::SentFiledHere => AppMsg::SentFiledHere,
        WorkerEvent::Keyring(read) => AppMsg::KeyringRead { account_id, read },
        WorkerEvent::HelperSession { email } => AppMsg::HelperSessionRotated { email },
        WorkerEvent::Error {
            text,
            connectivity,
            stays,
        } => AppMsg::Error {
            account_id,
            text,
            connectivity,
            stays,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A replaced worker's word on mail is not taken: its account id may be
    /// another account's now. The end of a send still is.
    #[test]
    fn a_replaced_worker_is_heard_only_on_what_outlives_it() {
        let body = map_event(
            1,
            WorkerEvent::Body {
                message_id: 7,
                path: "INBOX".into(),
                body: "<p>a's mail</p>".into(),
            },
            None,
        );
        assert!(!outlives_worker(&body));
        assert!(!outlives_worker(&map_event(1, WorkerEvent::Stopped, None)));
        assert!(outlives_worker(&map_event(
            1,
            WorkerEvent::SendDone {
                ticket: 4,
                sent: false
            },
            None,
        )));
        assert!(outlives_worker(&map_event(
            1,
            WorkerEvent::BulkComplete,
            None
        )));
        assert!(outlives_worker(&map_event(
            1,
            WorkerEvent::SentFiledHere,
            None
        )));
    }

    #[test]
    fn a_replaced_workers_unsent_message_resolves_by_origin_after_account_changes() {
        let reordered = ["other@example.com", "origin@example.com"];
        assert_eq!(
            account_id_for_email(reordered, "ORIGIN@example.com"),
            Some(2)
        );

        let removed = ["other@example.com"];
        assert_eq!(account_id_for_email(removed, "origin@example.com"), None);
    }

    /// A helper's rotated session is kept by address, not account id, and the
    /// one before it is spent: a replaced worker's word on it is still taken.
    #[test]
    fn a_replaced_workers_rotated_helper_session_is_kept() {
        let rotated = WorkerEvent::HelperSession {
            email: "a@x".into(),
        };
        assert!(outlives_worker(&map_event(1, rotated, None)));
    }
}
