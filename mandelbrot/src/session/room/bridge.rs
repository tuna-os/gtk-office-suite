//! What a bridged room is bridged to (`m.bridge` / `uk.half-shot.bridge`,
//! spec R2 in `docs/design/bridges-and-beeper.md`).

use gtk::{glib, prelude::*, subclass::prelude::*};
use mandelbrot_bridges::{
    message::{UnresolvedMedia, ViewLimited},
    room::BridgeInfo,
};
use ruma::{OwnedMxcUri, UserId};

use crate::{
    components::{AvatarData, AvatarImage, AvatarUriSource},
    session::Session,
};

mod imp {
    use std::cell::RefCell;

    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::RoomBridge)]
    pub struct RoomBridge {
        /// The parsed bridge info.
        pub(super) info: RefCell<Option<BridgeInfo>>,
        /// The name of the remote network, e.g. `WhatsApp` or `Libera.Chat`.
        #[property(get)]
        network_name: RefCell<String>,
        /// The icon of the remote network.
        #[property(get)]
        network_avatar: AvatarData,
        /// The name of the remote chat.
        #[property(get)]
        channel_name: RefCell<String>,
        /// The remote account receiving this chat, if the bridge says.
        #[property(get)]
        receiver: RefCell<Option<String>>,
        /// A link to the chat or network on the web.
        #[property(get)]
        external_url: RefCell<Option<String>>,
        /// The Matrix ID of the bridge bot.
        #[property(get)]
        bot_id: RefCell<String>,
        /// Whether the remote chat is a message request the user hasn't
        /// accepted.
        #[property(get)]
        is_message_request: std::cell::Cell<bool>,
        /// Whether the user blocked the other side.
        #[property(get)]
        is_blocked: std::cell::Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RoomBridge {
        const NAME: &'static str = "RoomBridge";
        type Type = super::RoomBridge;
    }

    #[glib::derived_properties]
    impl ObjectImpl for RoomBridge {}

    impl RoomBridge {
        /// Replace the bridge info, notifying the properties that changed.
        pub(super) fn set_info(&self, session: &Session, info: BridgeInfo) {
            if self.info.borrow().as_ref() == Some(&info) {
                return;
            }
            let obj = self.obj();

            let network_name = info.network_name().to_owned();
            if *self.network_name.borrow() != network_name {
                self.network_avatar.set_display_name(network_name.clone());
                self.network_name.replace(network_name);
                obj.notify_network_name();
            }

            let icon = info
                .network
                .as_ref()
                .and_then(|n| n.avatar_url.clone())
                .or_else(|| info.protocol.avatar_url.clone())
                .map(OwnedMxcUri::from)
                .filter(|uri| uri.is_valid());
            let current_icon = self.network_avatar.image().and_then(|i| i.uri());
            if current_icon != icon {
                self.network_avatar.set_image(
                    icon.map(|uri| {
                        AvatarImage::new(session, AvatarUriSource::Room, Some(uri), None)
                    }),
                );
            }

            let channel_name = info.channel.name().to_owned();
            if *self.channel_name.borrow() != channel_name {
                self.channel_name.replace(channel_name);
                obj.notify_channel_name();
            }

            if *self.receiver.borrow() != info.channel.receiver {
                self.receiver.replace(info.channel.receiver.clone());
                obj.notify_receiver();
            }

            let external_url = info
                .channel
                .external_url
                .clone()
                .or_else(|| info.protocol.external_url.clone())
                .filter(|url| url.starts_with("https://") || url.starts_with("http://"));
            if *self.external_url.borrow() != external_url {
                self.external_url.replace(external_url);
                obj.notify_external_url();
            }

            let bot_id = info.bridge_bot.to_string();
            if *self.bot_id.borrow() != bot_id {
                self.bot_id.replace(bot_id);
                obj.notify_bot_id();
            }

            if self.is_message_request.get() != info.channel.message_request {
                self.is_message_request.set(info.channel.message_request);
                obj.notify_is_message_request();
            }
            if self.is_blocked.get() != info.channel.user_blocked {
                self.is_blocked.set(info.channel.user_blocked);
                obj.notify_is_blocked();
            }

            self.info.replace(Some(info));
        }
    }
}

glib::wrapper! {
    /// What a room is bridged to.
    pub struct RoomBridge(ObjectSubclass<imp::RoomBridge>);
}

impl RoomBridge {
    /// A bridge object for `info`.
    pub(crate) fn new(session: &Session, info: BridgeInfo) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().set_info(session, info);
        obj
    }

    /// Update with new bridge info.
    pub(crate) fn set_info(&self, session: &Session, info: BridgeInfo) {
        self.imp().set_info(session, info);
    }

    /// The parsed bridge info.
    pub(crate) fn info(&self) -> Option<BridgeInfo> {
        self.imp().info.borrow().clone()
    }

    /// Whether `user` is one of the bridge's own users
    /// (`BridgeInfo::is_bridge_user`).
    pub(crate) fn is_bridge_user(&self, user: &UserId) -> bool {
        self.imp()
            .info
            .borrow()
            .as_ref()
            .is_some_and(|info| info.is_bridge_user(user))
    }
}

/// A request to a room's bridge about one of its messages.
#[derive(Debug, Clone)]
pub(crate) enum BridgeMediaRequest {
    /// Fetch media the bridge left on the network
    /// (`com.beeper.unresolved_media`).
    Resolve(UnresolvedMedia),
    /// Use one view of view-once media (`com.beeper.view_limited`).
    ViewOnce(ViewLimited),
}
