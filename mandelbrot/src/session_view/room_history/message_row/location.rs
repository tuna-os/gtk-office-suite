use std::time::{Duration, SystemTime};

use adw::{prelude::*, subclass::prelude::*};
use geo_uri::GeoUri;
use gettextrs::gettext;
use gtk::glib::{self, clone};
use matrix_sdk_ui::timeline::LiveLocationState;
use tracing::warn;

use super::{ContentFormat, live_location::LiveLocationStatus};
use crate::{components::LocationViewer, i18n::gettext_f};

/// The minimum height of the map widget when rendered normally.
const MIN_HEIGHT_NORMAL: i32 = 250;
/// The maximum height of the map widget when rendered normally.
const MAX_HEIGHT_NORMAL: i32 = 300;
/// The minimum width of the map widget when rendered normally.
const MIN_WIDTH_NORMAL: i32 = 250;
/// The maximum width of the map widget when rendered normally.
const MAX_WIDTH_NORMAL: i32 = 300;
/// The minimum height of the map widget when compact.
const HEIGHT_COMPACT: i32 = 50;
/// The minimum width of the map widget when compact.
const WIDTH_COMPACT: i32 = 75;

mod imp {
    use std::cell::RefCell;

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(
        resource = "/org/tunaos/mandelbrot/ui/session_view/room_history/message_row/location.ui"
    )]
    pub struct MessageLocation {
        #[template_child]
        pub(super) overlay: TemplateChild<gtk::Overlay>,
        #[template_child]
        pub(super) location: TemplateChild<LocationViewer>,
        #[template_child]
        pub(super) status_badge: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) status_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) waiting_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) waiting_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub(super) waiting_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) overlay_error: TemplateChild<gtk::Image>,
        live_location: RefCell<Option<(LiveLocationState, ContentFormat)>>,
        timeout_source: RefCell<Option<glib::SourceId>>,
        #[cfg(test)]
        pub(super) accessible_label: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageLocation {
        const NAME: &'static str = "ContentMessageLocation";
        type Type = super::MessageLocation;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);

            klass.set_css_name("message-location");
            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MessageLocation {
        fn dispose(&self) {
            self.cancel_timeout();
            self.overlay.unparent();
        }
    }

    impl WidgetImpl for MessageLocation {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            // When the map is shown compact use a constant small size.
            if self.location.compact() {
                if orientation == gtk::Orientation::Horizontal {
                    (WIDTH_COMPACT, WIDTH_COMPACT, -1, -1)
                } else {
                    (HEIGHT_COMPACT, HEIGHT_COMPACT, -1, -1)
                }
            }
            // When rendered normally set a reasonable preferred size, scaling down to the minimum
            // gracefully.
            else {
                if orientation == gtk::Orientation::Horizontal {
                    (MIN_WIDTH_NORMAL, MAX_WIDTH_NORMAL, -1, -1)
                } else {
                    let height = if for_size >= 0 {
                        for_size.clamp(MIN_HEIGHT_NORMAL, MAX_HEIGHT_NORMAL)
                    } else {
                        MIN_HEIGHT_NORMAL
                    };
                    (height, height, -1, -1)
                }
            }
        }

        fn request_mode(&self) -> gtk::SizeRequestMode {
            if self.location.compact() {
                gtk::SizeRequestMode::ConstantSize
            } else {
                gtk::SizeRequestMode::HeightForWidth
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let width = if self.location.compact() {
                width.min(WIDTH_COMPACT)
            } else {
                width
            };
            self.overlay
                .size_allocate(&gtk::Allocation::new(0, 0, width, height), baseline);
        }
    }

    impl MessageLocation {
        /// Cancel any pending live-location timeout timer.
        fn cancel_timeout(&self) {
            if let Some(source) = self.timeout_source.take() {
                source.remove();
            }
        }

        /// Apply compact/natural layout mode to the widget and map viewer.
        fn apply_format(&self, format: ContentFormat) -> bool {
            let compact = matches!(format, ContentFormat::Compact | ContentFormat::Ellipsized);
            self.location.set_compact(compact);
            self.waiting_icon.set_icon_size(if compact {
                gtk::IconSize::Normal
            } else {
                gtk::IconSize::Large
            });

            let obj = self.obj();
            if compact {
                obj.set_halign(gtk::Align::Start);
                obj.add_css_class("compact");
            } else {
                obj.set_halign(gtk::Align::Fill);
                obj.remove_css_class("compact");
            }

            compact
        }

        /// Update the accessible label of the widget.
        fn set_accessible_label(&self, label: &str) {
            self.obj()
                .update_property(&[gtk::accessible::Property::Label(label)]);
            #[cfg(test)]
            {
                *self.accessible_label.borrow_mut() = label.to_owned();
            }
        }

        /// Parse `uri` and display it in `location`, or show the error overlay.
        fn display_geo_uri(&self, uri: &str) {
            self.waiting_box.set_visible(false);

            match GeoUri::parse(uri) {
                Ok(geo_uri) => {
                    self.location.set_location(&geo_uri);
                    self.location.set_visible(true);
                    self.overlay_error.set_tooltip_text(None);
                    self.overlay_error.set_visible(false);
                }
                Err(error) => {
                    warn!("Encountered invalid geo URI: {error}");
                    self.location.set_visible(false);
                    self.overlay_error.set_tooltip_text(Some(&gettext(
                        "Location is invalid and cannot be displayed",
                    )));
                    self.overlay_error.set_visible(true);
                }
            }
        }

        /// Set the `geo:` URI to display for a static location message.
        pub(super) fn set_geo_uri(&self, uri: &str, format: ContentFormat) {
            self.cancel_timeout();
            self.live_location.take();
            self.status_badge.set_visible(false);
            self.status_badge.remove_css_class("live");
            self.status_badge.remove_css_class("ended");
            self.overlay.set_tooltip_text(None);

            let obj = self.obj();
            obj.remove_css_class("live");
            obj.remove_css_class("ended");
            self.set_accessible_label(&gettext("User Location"));

            self.apply_format(format);
            self.display_geo_uri(uri);
        }

        /// Set the [`LiveLocationState`] to display and keep updated until it
        /// ends.
        pub(super) fn set_live_location(
            &self,
            live_location: &LiveLocationState,
            format: ContentFormat,
        ) {
            self.live_location
                .replace(Some((live_location.clone(), format)));
            self.apply_live_location(live_location, format);
        }

        /// Re-evaluate the stored [`LiveLocationState`] when its timeout fires.
        fn refresh_live_location(&self) {
            let current = self.live_location.borrow().clone();
            if let Some((state, format)) = current {
                self.apply_live_location(&state, format);
            }
        }

        /// Render `live_location` and schedule an expiry timer if still live.
        fn apply_live_location(&self, live_location: &LiveLocationState, format: ContentFormat) {
            self.cancel_timeout();
            let compact = self.apply_format(format);
            let status = LiveLocationStatus::from_state(live_location, SystemTime::now());
            let obj = self.obj();

            if status.is_live() {
                obj.add_css_class("live");
                obj.remove_css_class("ended");
                self.status_badge.add_css_class("live");
                self.status_badge.remove_css_class("ended");
            } else {
                obj.remove_css_class("live");
                obj.add_css_class("ended");
                self.status_badge.remove_css_class("live");
                self.status_badge.add_css_class("ended");
            }

            let accessible_label = live_accessible_label(&status);
            self.set_accessible_label(&accessible_label);
            self.overlay.set_tooltip_text(Some(&accessible_label));

            let next_check = status.next_timeout_check();
            match status {
                LiveLocationStatus::Waiting { description, .. } => {
                    self.location.set_visible(false);
                    self.overlay_error.set_visible(false);
                    self.waiting_box.set_visible(true);
                    self.waiting_label.set_visible(!compact);
                    self.waiting_label
                        .set_label(&gettext("Waiting for location…"));
                    self.status_badge.set_visible(true);
                    self.status_icon.set_visible(true);
                    self.status_label.set_visible(!compact);
                    self.status_label
                        .set_label(&live_badge_label(description.as_deref()));
                }
                LiveLocationStatus::Live {
                    geo_uri,
                    description,
                    ..
                } => {
                    self.display_geo_uri(&geo_uri);
                    self.status_badge.set_visible(true);
                    self.status_icon.set_visible(true);
                    self.status_label.set_visible(!compact);
                    self.status_label
                        .set_label(&live_badge_label(description.as_deref()));
                }
                LiveLocationStatus::Ended {
                    geo_uri,
                    description,
                } => {
                    let ended_text = ended_badge_label(description.as_deref());
                    self.status_icon.set_visible(false);
                    if let Some(geo_uri) = geo_uri {
                        self.display_geo_uri(&geo_uri);
                        self.status_badge.set_visible(!compact);
                        self.status_label.set_visible(!compact);
                        self.status_label.set_label(&ended_text);
                    } else {
                        self.location.set_visible(false);
                        self.overlay_error.set_visible(false);
                        self.status_badge.set_visible(false);
                        self.waiting_box.set_visible(true);
                        self.waiting_label.set_visible(!compact);
                        self.waiting_label.set_label(&ended_text);
                    }
                }
            }

            if let Some(delay) = next_check {
                self.schedule_timeout(delay);
            }
        }

        /// Schedule a timer to transition the live share to ended on expiry.
        fn schedule_timeout(&self, delay: Duration) {
            let source = glib::timeout_add_local_once(
                delay,
                clone!(
                    #[weak(rename_to = imp)]
                    self,
                    move || {
                        imp.timeout_source.take();
                        imp.refresh_live_location();
                    }
                ),
            );
            self.timeout_source.replace(Some(source));
        }
    }
}

glib::wrapper! {
    /// A widget displaying a location.
    pub struct MessageLocation(ObjectSubclass<imp::MessageLocation>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageLocation {
    /// Create a new location message.
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Set the `geo:` URI to display.
    pub(crate) fn set_geo_uri(&self, uri: &str, format: ContentFormat) {
        self.imp().set_geo_uri(uri, format);
    }

    /// Set the [`LiveLocationState`] to display.
    pub(crate) fn set_live_location(
        &self,
        live_location: &LiveLocationState,
        format: ContentFormat,
    ) {
        self.imp().set_live_location(live_location, format);
    }

    /// Whether this widget is currently displaying an active live location
    /// share.
    #[cfg(test)]
    pub(crate) fn is_live_active(&self) -> bool {
        self.has_css_class("live")
    }

    /// Whether this widget is currently displaying an ended live location
    /// share.
    #[cfg(test)]
    pub(crate) fn is_ended(&self) -> bool {
        self.has_css_class("ended")
    }

    /// Whether this widget is currently rendered in compact mode.
    #[cfg(test)]
    pub(crate) fn is_compact(&self) -> bool {
        self.has_css_class("compact")
    }

    /// Whether the compact live status indicator badge (icon without text) is
    /// visible.
    #[cfg(test)]
    pub(crate) fn has_compact_live_indicator(&self) -> bool {
        let imp = self.imp();
        imp.status_badge.get_visible()
            && imp.status_icon.get_visible()
            && !imp.status_label.get_visible()
    }

    /// Whether the invalid-location error overlay is visible.
    #[cfg(test)]
    pub(crate) fn is_error_visible(&self) -> bool {
        self.imp().overlay_error.get_visible()
    }

    /// The accessible label currently set on this location card.
    #[cfg(test)]
    pub(crate) fn accessible_label(&self) -> String {
        self.imp().accessible_label.borrow().clone()
    }

    /// The visible status text shown on this location card, if any.
    #[cfg(test)]
    pub(crate) fn status_text(&self) -> Option<String> {
        let imp = self.imp();
        if imp.status_badge.get_visible() && imp.status_label.get_visible() {
            Some(imp.status_label.label().to_string())
        } else if imp.waiting_box.get_visible() && imp.waiting_label.get_visible() {
            Some(imp.waiting_label.label().to_string())
        } else {
            None
        }
    }

    /// The underlying [`LocationViewer`] widget.
    #[cfg(test)]
    pub(crate) fn location_viewer(&self) -> LocationViewer {
        self.imp().location.get()
    }
}

impl Default for MessageLocation {
    fn default() -> Self {
        Self::new()
    }
}

fn live_accessible_label(status: &LiveLocationStatus) -> String {
    match status {
        LiveLocationStatus::Waiting {
            description: Some(description),
            ..
        } => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. Accessible label for an active live
            // location share waiting for its first coordinates.
            "Live Location · Waiting for location · {description}",
            &[("description", description)],
        ),
        LiveLocationStatus::Waiting {
            description: None, ..
        } => gettext("Live Location · Waiting for location"),
        LiveLocationStatus::Live {
            description: Some(description),
            ..
        } => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. Accessible label for an active live
            // location share.
            "Live Location · {description}",
            &[("description", description)],
        ),
        LiveLocationStatus::Live {
            description: None, ..
        } => gettext("Live Location"),
        LiveLocationStatus::Ended {
            description: Some(description),
            ..
        } => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. Accessible label for an ended live
            // location share.
            "Location sharing ended · {description}",
            &[("description", description)],
        ),
        LiveLocationStatus::Ended {
            description: None, ..
        } => gettext("Location sharing ended"),
    }
}

fn live_badge_label(description: Option<&str>) -> String {
    match description {
        Some(description) => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. Badge on an active live location share.
            "Live · {description}",
            &[("description", description)],
        ),
        None => gettext("Live"),
    }
}

fn ended_badge_label(description: Option<&str>) -> String {
    match description {
        Some(description) => gettext_f(
            // Translators: Do NOT translate the content between '{' and '}',
            // this is a variable name. Badge on an ended live location share.
            "Location sharing ended · {description}",
            &[("description", description)],
        ),
        None => gettext("Location sharing ended"),
    }
}
