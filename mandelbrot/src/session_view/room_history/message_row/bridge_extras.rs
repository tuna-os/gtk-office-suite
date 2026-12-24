//! What a bridge adds to a message, below its content
//! (`mandelbrot_bridges::message`): view-once and unresolved media cards, a
//! voice message transcript and link previews.
//!
//! Nothing here is fetched from the web by the app. Link previews come with the
//! message or, in rooms that are not encrypted, from the homeserver
//! (`Event::url_previews`). Transcripts are only shown when the bridge sends
//! them. Asking for a transcript is a Beeper Plus feature, so Mandelbrot never
//! does.

use adw::{prelude::*, subclass::prelude::*};
use futures_util::future::select_all;
use gettextrs::gettext;
use gtk::{gdk, glib, glib::clone};
use mandelbrot_bridges::{
    message::{
        BridgedImage, LinkPreview, MessageExtras, UnresolvedMedia, ViewLimitType, ViewLimited,
        disappearing_remaining_ms,
    },
    room::DisappearingTimer,
};
use ruma::{
    OwnedEventId,
    api::client::media::get_content_thumbnail::v3::Method,
    events::room::{ImageInfo, MediaSource as CommonMediaSource, message::MessageType},
};
use tracing::error;

use crate::{
    gettext_f, ngettext_f,
    prelude::*,
    session::{
        BridgeMediaRequest, Event, GlobalAccountData, JoinRule, Room, SessionSettings,
        UrlPreviewRequest,
    },
    session_view::room_details::disappearing_label,
    spawn, toast,
    utils::{
        BoundObjectWeakRef,
        media::{
            FrameDimensions,
            image::{ImageRequestPriority, ImageSource, ThumbnailDownloader, ThumbnailSettings},
        },
    },
};

/// The size of the image of a link preview.
const PREVIEW_IMAGE_SIZE: i32 = 64;
/// The most link previews to show on one message.
const MAX_LINK_PREVIEWS: usize = 3;

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_row/bridge_extras.ui"
    )]
    pub struct MessageBridgeExtras {
        #[template_child]
        view_once: TemplateChild<gtk::Box>,
        #[template_child]
        view_once_icon: TemplateChild<gtk::Image>,
        #[template_child]
        view_once_title: TemplateChild<gtk::Label>,
        #[template_child]
        view_once_subtitle: TemplateChild<gtk::Label>,
        #[template_child]
        view_once_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        view_once_button: TemplateChild<gtk::Button>,
        #[template_child]
        unresolved: TemplateChild<gtk::Box>,
        #[template_child]
        unresolved_label: TemplateChild<gtk::Label>,
        #[template_child]
        unresolved_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        disappearing: TemplateChild<gtk::Box>,
        #[template_child]
        disappearing_label: TemplateChild<gtk::Label>,
        #[template_child]
        transcript: TemplateChild<gtk::Box>,
        #[template_child]
        transcript_label: TemplateChild<gtk::Label>,
        #[template_child]
        link_previews: TemplateChild<gtk::Box>,
        /// The event that is presented.
        event: BoundObjectWeakRef<Event>,
        /// The room of the event, to know when link previews are allowed.
        room: BoundObjectWeakRef<Room>,
        /// The settings of the session, to know when link previews are allowed.
        settings: BoundObjectWeakRef<SessionSettings>,
        /// The join rule of the room, to know when media previews are allowed.
        join_rule: BoundObjectWeakRef<JoinRule>,
        /// The account data of the session, to know when media previews are
        /// allowed.
        global_account_data: BoundObjectWeakRef<GlobalAccountData>,
        /// The task that waits for link previews from the homeserver.
        url_previews_handle: RefCell<Option<glib::JoinHandle<()>>>,
        /// The ID of the event that is presented.
        event_id: RefCell<Option<OwnedEventId>>,
        /// The unresolved media of the event, to send back to the bridge.
        unresolved_media: RefCell<Option<UnresolvedMedia>>,
        /// The view limit of the event, to send back to the bridge.
        view_limited: RefCell<Option<ViewLimited>>,
        /// Whether the media of the event must stay hidden until it is opened.
        pub(super) hides_content: Cell<bool>,
        /// The link previews shown, to avoid rebuilding them.
        shown_previews: RefCell<Vec<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageBridgeExtras {
        const NAME: &'static str = "ContentMessageBridgeExtras";
        type Type = super::MessageBridgeExtras;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MessageBridgeExtras {
        fn dispose(&self) {
            if let Some(handle) = self.url_previews_handle.take() {
                handle.abort();
            }
        }
    }

    impl WidgetImpl for MessageBridgeExtras {}
    impl BinImpl for MessageBridgeExtras {}

    #[gtk::template_callbacks]
    impl MessageBridgeExtras {
        /// Present what the bridge added to `event`.
        pub(super) fn update_for_event(&self, event: &Event) {
            self.event.set(event, vec![]);
            let event_id = event.event_id();
            self.event_id.replace(event_id.clone());
            let room = event.room();
            self.watch_previews_allowed(&room);

            // Local echoes have nothing from a bridge.
            let extras = if event_id.is_some() {
                event.bridge_extras()
            } else {
                MessageExtras::default()
            };

            let pending = event_id
                .as_deref()
                .is_some_and(|id| room.is_bridge_request_pending(id));

            self.update_view_once(event, &room, extras.view_limited, pending);
            self.update_unresolved(extras.unresolved_media, pending);
            self.update_disappearing(event, extras.disappearing);
            self.update_transcript(
                event_id
                    .as_deref()
                    .and_then(|id| room.transcript(id))
                    .as_deref(),
            );
            let link_previews = if extras.has_bundled_link_previews {
                self.wait_for_url_previews(vec![]);
                extras.link_previews
            } else {
                self.homeserver_link_previews(event, &room)
            };
            self.update_link_previews(&room, link_previews);

            // `get_visible`, not `is_visible`: this widget itself may be
            // hidden, and `is_visible` is false for children of hidden widgets.
            let visible = self.view_once.get_visible()
                || self.unresolved.get_visible()
                || self.disappearing.get_visible()
                || self.transcript.get_visible()
                || self.link_previews.get_visible();
            self.obj().set_visible(visible);
        }

        /// Show a placeholder for view-once media that wasn't opened yet.
        fn update_view_once(
            &self,
            event: &Event,
            room: &Room,
            limit: Option<ViewLimited>,
            pending: bool,
        ) {
            let event_id = self.event_id.borrow().clone();
            // Our own view-once media is ours to see.
            let limit = limit.filter(|_| !event.sender().is_own_user()).filter(|_| {
                event_id
                    .as_deref()
                    .is_some_and(|id| !room.is_view_once_open(id))
            });

            let Some(limit) = limit else {
                self.view_once.set_visible(false);
                self.view_limited.take();
                self.hides_content.set(false);
                return;
            };

            let is_video = matches!(
                event.message().map(|m| m.msgtype().clone()),
                Some(MessageType::Video(_))
            );
            self.view_once_title.set_label(&if is_video {
                gettext("View-once video")
            } else {
                gettext("View-once photo")
            });

            let remaining = event_id
                .as_deref()
                .and_then(|id| room.view_once_remaining(id))
                .unwrap_or(limit.count);
            let subtitle = match limit.kind {
                ViewLimitType::Count if remaining > 1 => Some(ngettext_f(
                    // Translators: Do NOT translate the content between '{' and '}',
                    // this is a variable name. About view-once media.
                    "Can be opened {n} time",
                    "Can be opened {n} times",
                    remaining,
                    &[("n", &remaining.to_string())],
                )),
                ViewLimitType::Time => {
                    let seconds = u32::try_from(limit.time_ms.div_ceil(1000)).unwrap_or(u32::MAX);
                    Some(ngettext_f(
                        // Translators: Do NOT translate the content between '{' and '}',
                        // this is a variable name. About view-once media.
                        "Visible for {n} second after opening",
                        "Visible for {n} seconds after opening",
                        seconds,
                        &[("n", &seconds.to_string())],
                    ))
                }
                _ => None,
            };
            self.view_once_subtitle.set_visible(subtitle.is_some());
            self.view_once_subtitle
                .set_label(subtitle.as_deref().unwrap_or_default());
            self.view_once_icon
                .set_icon_name(Some("view-reveal-symbolic"));
            self.view_once_button.set_tooltip_text(Some(&if is_video {
                gettext("Open the Video Once")
            } else {
                gettext("Open the Photo Once")
            }));
            self.view_once_stack
                .set_visible_child_name(if pending { "spinner" } else { "button" });

            self.view_limited.replace(Some(limit));
            self.view_once.set_visible(true);
            self.hides_content.set(true);
        }

        /// Offer to load media the bridge left on the network.
        fn update_unresolved(&self, media: Option<UnresolvedMedia>, pending: bool) {
            let Some(media) = media else {
                self.unresolved.set_visible(false);
                self.unresolved_media.take();
                return;
            };

            let text = match media.media_type() {
                Some("image") => gettext("The full image is still on the network"),
                Some("video") => gettext("The video is still on the network"),
                _ => gettext("The media is still on the network"),
            };
            self.unresolved_label.set_label(&text);
            self.unresolved_stack.set_visible_child_name(if pending {
                "spinner"
            } else {
                "button"
            });
            self.unresolved_media.replace(Some(media));
            self.unresolved.set_visible(true);
        }

        /// Show the transcript of a voice message, if the bridge sent one.
        fn update_transcript(&self, transcript: Option<&str>) {
            self.transcript.set_visible(transcript.is_some());
            self.transcript_label
                .set_label(transcript.unwrap_or_default());
        }

        /// Show the icon and the time left of a disappearing message.
        fn update_disappearing(&self, event: &Event, timer: Option<DisappearingTimer>) {
            self.disappearing.set_visible(timer.is_some());
            let Some(timer) = timer else {
                return;
            };
            let total = disappearing_label(timer.timer);
            let sent = event.origin_server_ts().0.into();
            let now = glib::real_time().cast_unsigned() / 1000;
            let (label, tooltip) = match disappearing_remaining_ms(&timer, sent, now) {
                Some(0) => (
                    gettext("Disappearing"),
                    gettext("This message is about to disappear"),
                ),
                Some(left) => (
                    disappearing_label(round_up_ms(left)),
                    gettext_f(
                        // Translators: Do NOT translate the content between '{' and '}', this
                        // is a variable name.
                        "This message disappears {time} after it was sent",
                        &[("time", &total)],
                    ),
                ),
                None => (
                    total.clone(),
                    gettext_f(
                        // Translators: Do NOT translate the content between '{' and '}', this
                        // is a variable name.
                        "This message disappears {time} after it is read",
                        &[("time", &total)],
                    ),
                ),
            };
            self.disappearing_label.set_label(&label);
            self.disappearing.set_tooltip_text(Some(&tooltip));
        }

        /// Present the event again when link previews or their images become
        /// allowed or forbidden.
        fn watch_previews_allowed(&self, room: &Room) {
            if self.room.obj().as_ref() == Some(room) {
                return;
            }

            let handler = room.connect_is_unencrypted_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.refresh();
                }
            ));
            self.room.set(room, vec![handler]);

            let join_rule = room.join_rule();
            let handler = join_rule.connect_value_notify(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_| {
                    imp.refresh();
                }
            ));
            self.join_rule.set(&join_rule, vec![handler]);

            self.settings.disconnect_signals();
            self.global_account_data.disconnect_signals();
            if let Some(session) = room.session() {
                let settings = session.settings();
                let handler = settings.connect_url_previews_enabled_notify(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.refresh();
                    }
                ));
                self.settings.set(&settings, vec![handler]);

                let global_account_data = session.global_account_data();
                let handler = global_account_data.connect_media_previews_enabled_changed(clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move |_| {
                        imp.refresh();
                    }
                ));
                self.global_account_data
                    .set(&global_account_data, vec![handler]);
            }
        }

        /// Present the current event again.
        fn refresh(&self) {
            if let Some(event) = self.event.obj() {
                self.update_for_event(&event);
            }
        }

        /// The link previews that the homeserver made for the event.
        ///
        /// Those that are not loaded yet are added when they are.
        fn homeserver_link_previews(&self, event: &Event, room: &Room) -> Vec<LinkPreview> {
            let (ready, pending): (Vec<_>, Vec<_>) = event
                .url_previews()
                .into_iter()
                .partition(|request| request.peek().is_some());
            self.wait_for_url_previews(pending);

            let show_images = room.session().is_some_and(|session| {
                session
                    .global_account_data()
                    .should_room_show_media_previews(room)
            });
            ready
                .iter()
                .filter_map(|request| request.peek().cloned().flatten())
                .map(|mut preview| {
                    if !show_images {
                        preview.image_url = None;
                    }
                    preview
                })
                .filter(LinkPreview::has_content)
                .collect()
        }

        /// Present the event again when one of the given requests is done,
        /// instead of waiting for the previous ones.
        fn wait_for_url_previews(&self, requests: Vec<UrlPreviewRequest>) {
            if let Some(handle) = self.url_previews_handle.take() {
                handle.abort();
            }
            if requests.is_empty() {
                return;
            }

            let handle = spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    select_all(requests).await;
                    // This task is done, it must not be aborted.
                    imp.url_previews_handle.take();
                    imp.refresh();
                }
            ));
            self.url_previews_handle.replace(Some(handle));
        }

        /// Show the given link previews.
        fn update_link_previews(&self, room: &Room, mut previews: Vec<LinkPreview>) {
            previews.truncate(MAX_LINK_PREVIEWS);
            let keys: Vec<String> = previews
                .iter()
                .map(|p| {
                    format!(
                        "{:?}{:?}{:?}{:?}",
                        p.url(),
                        p.title,
                        p.description,
                        p.image().map(|i| i.uri().clone())
                    )
                })
                .collect();
            if *self.shown_previews.borrow() == keys {
                return;
            }

            while let Some(child) = self.link_previews.first_child() {
                self.link_previews.remove(&child);
            }
            for preview in &previews {
                self.link_previews
                    .append(&link_preview_card(preview, room, &*self.obj()));
            }
            self.link_previews.set_visible(!previews.is_empty());
            self.shown_previews.replace(keys);
        }

        /// Ask the bridge to download the media.
        #[template_callback]
        fn resolve_media(&self) {
            let Some(media) = self.unresolved_media.borrow().clone() else {
                return;
            };
            self.send_request(BridgeMediaRequest::Resolve(media));
        }

        /// Use one view of the view-once media, then show it.
        #[template_callback]
        fn open_view_once(&self) {
            let Some(limit) = self.view_limited.borrow().clone() else {
                return;
            };
            self.send_request(BridgeMediaRequest::ViewOnce(limit));
        }

        /// Send a request about the event to the bridge of its room.
        fn send_request(&self, request: BridgeMediaRequest) {
            let Some(event) = self.event.obj() else {
                return;
            };
            let Some(event_id) = self.event_id.borrow().clone() else {
                return;
            };
            let room = event.room();
            let obj = self.obj();
            spawn!(clone!(
                #[weak]
                obj,
                async move {
                    if let Err(message) = room.send_bridge_media_request(event_id, request).await {
                        toast!(obj, message);
                    }
                }
            ));
        }
    }
}

glib::wrapper! {
    /// What a bridge adds to a message, below its content.
    pub struct MessageBridgeExtras(ObjectSubclass<imp::MessageBridgeExtras>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageBridgeExtras {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Present what the bridge added to `event`.
    pub(crate) fn update_for_event(&self, event: &Event) {
        self.imp().update_for_event(event);
    }

    /// Whether the message's own content must stay hidden: view-once media
    /// that wasn't opened yet.
    pub(crate) fn hides_content(&self) -> bool {
        self.imp().hides_content.get()
    }
}

impl Default for MessageBridgeExtras {
    fn default() -> Self {
        Self::new()
    }
}

/// A card for a link preview. Opens the link when it is a web link.
fn link_preview_card(
    preview: &LinkPreview,
    room: &Room,
    parent: &impl IsA<gtk::Widget>,
) -> gtk::Widget {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);

    if let Some(image) = preview.image() {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_shrink(true)
            .width_request(PREVIEW_IMAGE_SIZE)
            .height_request(PREVIEW_IMAGE_SIZE)
            .valign(gtk::Align::Start)
            .overflow(gtk::Overflow::Hidden)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .css_classes(["link-preview-image"])
            .build();
        load_preview_image(&picture, room, image, preview);
        content.append(&picture);
    }

    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let site = preview.site_name.as_deref().or_else(|| preview.host());
    if let Some(site) = site {
        text.append(&label(site, &["caption", "dimmed"], 1));
    }
    if let Some(title) = &preview.title {
        text.append(&label(title, &["heading"], 2));
    }
    if let Some(description) = &preview.description {
        text.append(&label(description, &[], 3));
    }
    content.append(&text);

    let Some(url) = preview.url().map(ToOwned::to_owned) else {
        content.add_css_class("card");
        content.add_css_class("bridge-card");
        return content.upcast();
    };

    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text(&url)
        .css_classes(["card", "bridge-card", "link-preview"])
        .build();
    let name = preview
        .title
        .clone()
        .or_else(|| site.map(ToOwned::to_owned))
        .unwrap_or_else(|| url.clone());
    button.update_property(&[gtk::accessible::Property::Label(&gettext_f(
        // Translators: Do NOT translate the content between '{' and '}', this is a
        // variable name. The accessible name of a link preview.
        "Open {link}",
        &[("link", &name)],
    ))]);
    let parent = parent.clone().upcast::<gtk::Widget>();
    button.connect_clicked(move |button| {
        let url = url.clone();
        let window = button.root().and_downcast::<gtk::Window>();
        let parent = parent.clone();
        spawn!(async move {
            if let Err(error) = gtk::UriLauncher::new(&url)
                .launch_future(window.as_ref())
                .await
            {
                error!("Could not open link preview: {error}");
                toast!(parent, gettext("Could not open the link"));
            }
        });
    });
    button.upcast()
}

/// A wrapping label for a link preview card.
fn label(text: &str, css_classes: &[&str], lines: i32) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .lines(lines)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(
            css_classes
                .iter()
                .copied()
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>(),
        )
        .build()
}

/// Download the image of a link preview into `picture`, decrypting it if it
/// is encrypted. The image comes from the homeserver, never from the linked
/// site.
fn load_preview_image(
    picture: &gtk::Picture,
    room: &Room,
    image: BridgedImage,
    preview: &LinkPreview,
) {
    let Some(session) = room.session() else {
        picture.set_visible(false);
        return;
    };
    let client = session.client();

    let mut info = ImageInfo::new();
    info.mimetype.clone_from(&preview.image_type);
    info.width = preview.image_width.and_then(|w| w.try_into().ok());
    info.height = preview.image_height.and_then(|h| h.try_into().ok());
    info.size = preview.image_size.and_then(|s| s.try_into().ok());
    let source = match image {
        BridgedImage::Plain(uri) => CommonMediaSource::Plain(uri),
        BridgedImage::Encrypted(file) => CommonMediaSource::Encrypted(file),
    };
    let scale = u32::try_from(picture.scale_factor()).unwrap_or(1).max(1);

    spawn!(clone!(
        #[weak]
        picture,
        async move {
            let size = u32::try_from(PREVIEW_IMAGE_SIZE).unwrap_or(64);
            let downloader = ThumbnailDownloader {
                main: ImageSource {
                    source: (&source).into(),
                    info: Some((&info).into()),
                },
                alt: None,
            };
            let settings = ThumbnailSettings {
                dimensions: FrameDimensions {
                    width: size,
                    height: size,
                }
                .scale(scale),
                method: Method::Crop,
                animated: false,
                prefer_thumbnail: true,
            };
            match downloader
                .download(client, settings, ImageRequestPriority::Default)
                .await
            {
                Ok(image) => picture.set_paintable(Some(&gdk::Paintable::from(image))),
                Err(error) => {
                    error!("Could not load link preview image: {error}");
                    picture.set_visible(false);
                }
            }
        }
    ));
}

/// Round `ms` up to a whole second, minute, hour or day, whichever is the
/// largest that leaves under a unit's worth of error, so the time left reads
/// as "3 hours" rather than "10799 seconds".
fn round_up_ms(ms: u64) -> u64 {
    const UNITS: [u64; 4] = [86_400_000, 3_600_000, 60_000, 1_000];
    let unit = UNITS.into_iter().find(|u| ms >= *u).unwrap_or(1_000);
    ms.div_ceil(unit) * unit
}
