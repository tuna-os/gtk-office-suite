//! The popover to choose a sticker from the packs of the user and the room.
//!
//! Which packs are offered, and in which order, is decided by
//! [`sticker_packs`].

use std::rc::Rc;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone};
use mandelbrot_bridges::image_pack::{
    ENABLED_PACKS_TYPES, PackImage, ROOM_PACK_TYPES, RoomPackEvent, StickerPack, USER_PACK_TYPE,
    enabled_room_packs, sticker_packs,
};
use matrix_sdk::{RoomState, deserialized_responses::RawAnySyncOrStrippedState};
use ruma::{
    OwnedRoomId,
    api::client::media::get_content_thumbnail::v3::Method,
    events::{GlobalAccountDataEventType, StateEventType},
};
use serde_json::Value;
use tracing::warn;

use crate::{
    prelude::*,
    session::Room,
    spawn, spawn_tokio,
    utils::media::{
        FrameDimensions,
        image::{ImageRequestPriority, ImageSource, ThumbnailDownloader, ThumbnailSettings},
    },
};

/// The size of the thumbnail of a sticker, in logical pixels.
const THUMBNAIL_SIZE: i32 = 72;

/// What to do with the chosen image.
pub(super) type OnChosen = Rc<dyn Fn(PackImage)>;

/// Read the sticker packs to offer in the given room from the store.
pub(super) async fn load_packs(room: &Room) -> Vec<StickerPack> {
    let matrix_room = room.matrix_room().clone();
    let handle = spawn_tokio!(async move {
        let client = matrix_room.client();
        let account_data = async |event_type: &str| {
            let raw = client
                .account()
                .account_data_raw(GlobalAccountDataEventType::from(event_type))
                .await
                .inspect_err(|error| warn!("Could not read {event_type}: {error}"))
                .ok()??;
            serde_json::from_str::<Value>(raw.json().get()).ok()
        };

        let user = account_data(USER_PACK_TYPE).await;

        let mut current = Vec::new();
        for event_type in ROOM_PACK_TYPES {
            match matrix_room
                .get_state_events(StateEventType::from(event_type))
                .await
            {
                Ok(events) => current.extend(
                    events
                        .into_iter()
                        .filter_map(|raw| pack_event(matrix_room.room_id(), event_type, &raw)),
                ),
                Err(error) => warn!("Could not read {event_type}: {error}"),
            }
        }

        // The stable type first: the other one may be out of date.
        let mut enabled_content = None;
        for event_type in ENABLED_PACKS_TYPES {
            enabled_content = account_data(event_type).await;
            if enabled_content.is_some() {
                break;
            }
        }

        let mut enabled = Vec::new();
        for (room_id, state_key) in enabled_content
            .as_ref()
            .map(enabled_room_packs)
            .unwrap_or_default()
        {
            // The images of rooms we have left can't be accessed, and their
            // packs aren't updated anymore.
            let Some(pack_room) = client
                .get_room(&room_id)
                .filter(|room| room.state() == RoomState::Joined)
            else {
                continue;
            };
            for event_type in ROOM_PACK_TYPES {
                match pack_room
                    .get_state_event(StateEventType::from(event_type), &state_key)
                    .await
                {
                    Ok(raw) => {
                        enabled.extend(raw.and_then(|raw| pack_event(&room_id, event_type, &raw)));
                    }
                    Err(error) => warn!("Could not read {event_type}: {error}"),
                }
            }
        }

        sticker_packs(user.as_ref(), current, enabled)
    });

    handle.await.expect("task was not aborted")
}

/// The pack event in the given state event.
fn pack_event(
    room_id: &ruma::RoomId,
    event_type: &str,
    raw: &RawAnySyncOrStrippedState,
) -> Option<RoomPackEvent> {
    let RawAnySyncOrStrippedState::Sync(raw) = raw else {
        return None;
    };

    Some(RoomPackEvent {
        room_id: room_id.to_owned(),
        event_type: event_type.to_owned(),
        state_key: raw.get_field("state_key").ok()??,
        content: raw.get_field("content").ok()??,
    })
}

/// Show that the packs are being read.
pub(super) fn show_loading(popover: &gtk::Popover) {
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    popover.set_child(Some(&spinner));
}

/// Show the given packs.
///
/// Without `show_previews` the images are only named, until the user asks to
/// see them.
pub(super) fn show_packs(
    popover: &gtk::Popover,
    room: &Room,
    packs: &Rc<Vec<StickerPack>>,
    show_previews: bool,
    on_chosen: &OnChosen,
) {
    if packs.is_empty() {
        let status = adw::StatusPage::builder()
            .title(gettext("No Stickers"))
            .description(gettext(
                "There are no sticker packs for you or for this room",
            ))
            .width_request(300)
            .build();
        status.add_css_class("compact");
        popover.set_child(Some(&status));
        return;
    }

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();

    if !show_previews {
        let button = gtk::Button::with_label(&gettext("Show Previews"));
        button.connect_clicked(clone!(
            #[weak]
            popover,
            #[weak]
            room,
            #[strong]
            packs,
            #[strong]
            on_chosen,
            move |_| {
                show_packs(&popover, &room, &packs, true, &on_chosen);
            }
        ));
        content.append(&button);
    }

    for pack in packs.iter() {
        let title = gtk::Label::builder()
            .label(pack_title(room, pack))
            .xalign(0.0)
            .wrap(true)
            .build();
        title.add_css_class("heading");
        content.append(&title);

        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            // Few enough to fit the narrowest window.
            .min_children_per_line(2)
            .max_children_per_line(if show_previews { 4 } else { 2 })
            .homogeneous(true)
            .build();
        for image in &pack.images {
            let button = image_button(room, image, show_previews);
            button.connect_clicked(clone!(
                #[strong]
                on_chosen,
                #[strong]
                image,
                move |_| {
                    on_chosen(image.clone());
                }
            ));
            grid.append(&button);
            // The button takes the focus, not the cell around it.
            if let Some(cell) = button.parent() {
                cell.set_focusable(false);
            }
        }
        content.append(&grid);
    }

    let scrolled_window = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(360)
        .child(&content)
        .build();
    popover.set_child(Some(&scrolled_window));
}

/// The title of the given pack, shown in the given room.
fn pack_title(room: &Room, pack: &StickerPack) -> String {
    if let Some(name) = &pack.name {
        return name.clone();
    }

    let Some(room_id) = &pack.room_id else {
        return gettext("Your Stickers");
    };
    pack_room_name(room, room_id).unwrap_or_else(|| gettext("Stickers"))
}

/// The name of the room of an unnamed pack.
fn pack_room_name(room: &Room, room_id: &OwnedRoomId) -> Option<String> {
    if room.room_id() == room_id {
        return Some(room.display_name());
    }

    let pack_room = room.session()?.room_list().get(room_id)?;
    Some(pack_room.display_name())
}

/// The button to choose the given image.
fn image_button(room: &Room, image: &PackImage, show_preview: bool) -> gtk::Button {
    let button = gtk::Button::builder().tooltip_text(&image.body).build();
    button.add_css_class("flat");
    button.update_property(&[gtk::accessible::Property::Label(&image.body)]);

    if !show_preview {
        let label = gtk::Label::builder()
            .label(&image.body)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(12)
            .build();
        button.set_child(Some(&label));
        return button;
    }

    let thumbnail = gtk::Image::builder()
        .icon_name("image-x-generic-symbolic")
        .pixel_size(THUMBNAIL_SIZE)
        .build();
    button.set_child(Some(&thumbnail));
    load_thumbnail(room, image.clone(), &thumbnail);

    button
}

/// Load the thumbnail of the given image into the widget.
fn load_thumbnail(room: &Room, image: PackImage, thumbnail: &gtk::Image) {
    let Some(session) = room.session() else {
        return;
    };
    let client = session.client();

    let size = THUMBNAIL_SIZE.unsigned_abs();
    let scale = thumbnail.scale_factor().unsigned_abs().max(1);

    spawn!(clone!(
        #[weak]
        thumbnail,
        async move {
            let downloader = ThumbnailDownloader {
                main: ImageSource {
                    source: (&image.url).into(),
                    info: image.info.as_ref().map(Into::into),
                },
                alt: None,
            };
            let settings = ThumbnailSettings {
                dimensions: FrameDimensions {
                    width: size,
                    height: size,
                }
                .scale(scale),
                method: Method::Scale,
                animated: true,
                prefer_thumbnail: true,
            };

            match downloader
                .download(client, settings, ImageRequestPriority::Default)
                .await
            {
                Ok(image) => thumbnail.set_paintable(Some(&gdk::Paintable::from(image))),
                Err(error) => warn!("Could not load sticker thumbnail: {error}"),
            }
        }
    ));
}
