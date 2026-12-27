//! A media stream that is offered over MPRIS once it plays, until its playback
//! ends, it fails or it is dropped.

use std::{cell::RefCell, rc::Rc};

use gtk::{gio, glib, prelude::*};

use super::mpris::{self, MprisPlayer, Publication};

/// The MPRIS side of an [`MprisStream`].
#[derive(Debug)]
struct Entry {
    connection: Option<gio::DBusConnection>,
    app_id: String,
    title: String,
    publication: RefCell<Option<Publication>>,
}

impl Entry {
    /// Signal the position that a seek of the stream reached.
    fn seeked(self: Rc<Self>, stream: gtk::MediaStream) {
        // GTK's GStreamer backend marks the seek as done just before it updates
        // the timestamp, so read the latter later.
        glib::spawn_future_local(async move {
            if let Some(publication) = &*self.publication.borrow() {
                publication.seeked(stream.timestamp());
            }
        });
    }

    /// Publish, update or release the entry according to the stream.
    fn sync(&self, stream: &gtk::MediaStream) {
        if stream.is_ended() || stream.error().is_some() {
            self.publication.take();
            return;
        }

        if let Some(publication) = &*self.publication.borrow()
            && publication.is_active()
        {
            publication.update();
            return;
        }

        if !stream.is_playing() {
            return;
        }
        let Some(connection) = &self.connection else {
            return;
        };

        let player = Rc::new(PublishedStream {
            stream: stream.downgrade(),
            title: self.title.clone(),
        });
        match mpris::publish(connection, &self.app_id, player) {
            Ok(publication) => {
                self.publication.replace(Some(publication));
            }
            Err(error) => tracing::warn!("Could not publish audio over MPRIS: {error}"),
        }
    }
}

/// A media stream and its MPRIS entry.
#[derive(Debug)]
pub(crate) struct MprisStream<S: IsA<gtk::MediaStream>> {
    stream: S,
    entry: Rc<Entry>,
    handlers: Vec<glib::SignalHandlerId>,
}

impl<S: IsA<gtk::MediaStream>> MprisStream<S> {
    /// Offer `stream` on `connection`, if there is one, under the MPRIS name of
    /// `app_id`.
    pub(crate) fn new(
        stream: S,
        connection: Option<gio::DBusConnection>,
        app_id: &str,
        title: String,
    ) -> Self {
        let entry = Rc::new(Entry {
            connection,
            app_id: app_id.to_owned(),
            title,
            publication: RefCell::default(),
        });

        let media = stream.upcast_ref::<gtk::MediaStream>();
        let mut handlers = [
            "playing", "ended", "error", "duration", "seekable", "volume",
        ]
        .into_iter()
        .map(|property| {
            let entry = entry.clone();
            media.connect_notify_local(Some(property), move |stream, _| entry.sync(stream))
        })
        .collect::<Vec<_>>();

        // Signal every seek, whoever asked for it, once it is done.
        let seeked = entry.clone();
        handlers.push(media.connect_seeking_notify(move |stream| {
            if !stream.is_seeking() {
                seeked.clone().seeked(stream.clone());
            }
        }));

        Self {
            stream,
            entry,
            handlers,
        }
    }

    /// The media stream.
    pub(crate) fn stream(&self) -> &S {
        &self.stream
    }

    /// Release the MPRIS entry and give back the stream.
    pub(crate) fn into_stream(self) -> S {
        self.stream.clone()
    }
}

impl<S: IsA<gtk::MediaStream>> Drop for MprisStream<S> {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            self.stream.upcast_ref().disconnect(handler);
        }
        self.entry.publication.take();
    }
}

/// A media stream, as MPRIS sees it.
struct PublishedStream {
    stream: glib::WeakRef<gtk::MediaStream>,
    title: String,
}

impl MprisPlayer for PublishedStream {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn is_playing(&self) -> bool {
        self.stream.upgrade().is_some_and(|s| s.is_playing())
    }

    fn position(&self) -> i64 {
        self.stream.upgrade().map_or(0, |s| s.timestamp())
    }

    fn duration(&self) -> i64 {
        self.stream.upgrade().map_or(0, |s| s.duration())
    }

    fn is_seekable(&self) -> bool {
        self.stream.upgrade().is_some_and(|s| s.is_seekable())
    }

    fn volume(&self) -> f64 {
        self.stream.upgrade().map_or(1.0, |s| s.volume())
    }

    fn set_volume(&self, volume: f64) {
        if let Some(stream) = self.stream.upgrade() {
            stream.set_volume(volume);
        }
    }

    fn play(&self) {
        if let Some(stream) = self.stream.upgrade() {
            stream.set_playing(true);
        }
    }

    fn pause(&self) {
        if let Some(stream) = self.stream.upgrade() {
            stream.set_playing(false);
        }
    }

    fn seek_to(&self, position: i64) {
        if let Some(stream) = self.stream.upgrade() {
            stream.seek(position);
        }
    }

    fn raise(&self) {
        if let Some(app) = gio::Application::default() {
            app.activate();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::HashMap};

    use gtk::subclass::prelude::*;

    use super::{
        super::mpris::tests::{Bus, Client},
        *,
    };

    const LENGTH: i64 = 10_000_000;

    mod imp {
        use super::*;

        #[derive(Default)]
        pub struct TestStream {
            /// Whether seeks are left pending.
            pub(super) slow: Cell<bool>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for TestStream {
            const NAME: &'static str = "MprisTestStream";
            type Type = super::TestStream;
            type ParentType = gtk::MediaStream;
            type Interfaces = (gtk::gdk::Paintable,);
        }

        impl ObjectImpl for TestStream {}
        impl gtk::gdk::subclass::prelude::PaintableImpl for TestStream {
            fn snapshot(&self, _: &gtk::gdk::Snapshot, _: f64, _: f64) {}
        }

        impl MediaStreamImpl for TestStream {
            fn play(&self) -> bool {
                true
            }

            fn pause(&self) {}

            fn seek(&self, timestamp: i64) {
                if !self.slow.get() {
                    // In the order of GTK's GStreamer backend.
                    self.obj().seek_success();
                    self.obj().update(timestamp);
                }
            }
        }
    }

    glib::wrapper! {
        pub struct TestStream(ObjectSubclass<imp::TestStream>)
            @extends gtk::MediaStream,
            @implements gtk::gdk::Paintable;
    }

    /// A loaded stream and a client of the bus that it is offered on.
    struct Fixture {
        media: RefCell<Option<MprisStream<TestStream>>>,
        client: Client,
        context: glib::MainContext,
        /// The positions of the `Seeked` signals.
        seeked: Rc<RefCell<Vec<i64>>>,
        _subscription: gio::SignalSubscription,
    }

    impl Fixture {
        fn run(test: impl FnOnce(&Fixture, &TestStream)) {
            let bus = Bus::start();
            let context = glib::MainContext::new();
            context
                .with_thread_default(|| {
                    let server = bus.connect();
                    let client = Client(bus.connect(), context.clone());
                    let seeked = Rc::new(RefCell::new(Vec::new()));
                    let received = seeked.clone();
                    let subscription = client.0.subscribe_to_signal(
                        None,
                        Some("org.mpris.MediaPlayer2.Player"),
                        Some("Seeked"),
                        None,
                        None,
                        gio::DBusSignalFlags::NONE,
                        move |signal| {
                            let (position,) = signal.parameters.get().expect("a position");
                            received.borrow_mut().push(position);
                        },
                    );
                    let stream: TestStream = glib::Object::new();
                    let media = MprisStream::new(
                        stream.clone(),
                        Some(server),
                        "org.example.Test",
                        "voice.ogg".to_owned(),
                    );
                    let fixture = Fixture {
                        media: RefCell::new(Some(media)),
                        client,
                        context: context.clone(),
                        seeked,
                        _subscription: subscription,
                    };
                    test(&fixture, &stream);
                })
                .expect("main context");
        }

        /// The `Seeked` signals since the last call.
        fn take_signals(&self) -> Vec<i64> {
            // Let a deferred signal be sent, then have a reply follow it.
            while self.context.iteration(false) {}
            if self.client.has_owner() {
                self.client.get("Position");
            }
            while self.context.iteration(false) {}
            self.seeked.take()
        }

        fn length(&self) -> Option<i64> {
            self.client
                .metadata()
                .get("mpris:length")
                .and_then(glib::Variant::get)
        }

        fn can_seek(&self) -> bool {
            self.client.get("CanSeek").get().expect("a boolean")
        }

        fn seek(&self, offset: i64) {
            self.client.player("Seek", Some(&(offset,).to_variant()));
        }

        fn set_position(&self, position: i64) {
            let track = self.client.metadata()["mpris:trackid"].clone();
            let args = glib::Variant::tuple_from_iter([track, position.to_variant()]);
            self.client.player("SetPosition", Some(&args));
        }
    }

    #[gtk::test]
    fn the_entry_lasts_from_play_until_the_end_an_error_or_a_clear() {
        Fixture::run(|fixture, stream| {
            let client = &fixture.client;
            stream.stream_prepared(true, false, true, LENGTH);
            assert!(!client.has_owner(), "published before it played");

            stream.play();
            client.wait_for_name(true);
            stream.pause();
            assert_eq!(client.status(), "Paused");

            stream.play();
            stream.stream_ended();
            client.wait_for_name(false);

            // Replay.
            stream.play();
            client.wait_for_name(true);
            assert_eq!(client.status(), "Playing");

            stream.set_error(glib::Error::new(gio::IOErrorEnum::Failed, "broken"));
            client.wait_for_name(false);
        });

        Fixture::run(|fixture, stream| {
            stream.stream_prepared(true, false, true, LENGTH);
            stream.play();
            fixture.client.wait_for_name(true);

            // What clearing the player does.
            let media = fixture.media.take().expect("a media stream");
            assert_eq!(media.stream(), stream);
            let cleared = media.into_stream();
            fixture.client.wait_for_name(false);

            cleared.pause();
            cleared.play();
            assert!(!fixture.client.has_owner(), "published after the clear");
        });
    }

    #[gtk::test]
    fn a_stream_that_cannot_seek_is_not_reported_to_jump() {
        Fixture::run(|fixture, stream| {
            // As GTK's backend does before it has the media information.
            stream.stream_prepared(true, false, false, 0);
            stream.play();
            stream.update(2_000_000);
            fixture.client.wait_for_name(true);
            assert!(!fixture.can_seek());
            assert_eq!(fixture.length(), None);

            fixture.seek(1_000_000);
            fixture.set_position(0);
            fixture.client.player("Stop", None);
            assert_eq!(fixture.take_signals(), Vec::<i64>::new());
            assert_eq!(stream.timestamp(), 2_000_000);
            // It will resume from where it is, so it is not stopped.
            assert_eq!(fixture.client.status(), "Paused");
        });
    }

    #[gtk::test]
    fn every_seek_is_signalled_with_the_position_reached() {
        Fixture::run(|fixture, stream| {
            stream.stream_prepared(true, false, true, LENGTH);
            stream.play();
            fixture.client.wait_for_name(true);
            assert!(fixture.can_seek());
            assert_eq!(fixture.length(), Some(LENGTH));

            fixture.seek(3_000_000);
            assert_eq!(fixture.take_signals(), [3_000_000]);
            // A seek made in the app.
            stream.seek(5_000_000);
            assert_eq!(fixture.take_signals(), [5_000_000]);

            // Nothing is signalled before the stream is there.
            stream.imp().slow.set(true);
            stream.seek(7_000_000);
            assert_eq!(fixture.take_signals(), Vec::<i64>::new());
            stream.seek_success();
            stream.update(6_900_000);
            assert_eq!(fixture.take_signals(), [6_900_000]);
        });
    }

    #[gtk::test]
    fn what_is_learnt_after_publishing_is_signalled() {
        Fixture::run(|fixture, stream| {
            stream.play();
            fixture.client.wait_for_name(true);
            assert!(!fixture.can_seek());

            let changed = Rc::new(RefCell::new(Vec::new()));
            let received = changed.clone();
            let _subscription = fixture.client.0.subscribe_to_signal(
                None,
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let properties = signal.parameters.child_value(1);
                    let properties: HashMap<String, glib::Variant> =
                        properties.get().expect("properties");
                    received.borrow_mut().extend(properties.into_keys());
                },
            );
            // A reply shows that the bus has the subscription.
            fixture.client.status();

            stream.stream_prepared(true, false, true, LENGTH);
            fixture.take_signals();
            let changed = changed.borrow();
            assert!(changed.iter().any(|name| name == "CanSeek"));
            assert!(changed.iter().any(|name| name == "Metadata"));
        });
    }

    #[gtk::test]
    fn an_unknown_duration_does_not_limit_seeking() {
        Fixture::run(|fixture, stream| {
            stream.stream_prepared(true, false, true, 0);
            stream.play();
            fixture.client.wait_for_name(true);
            assert_eq!(fixture.length(), None);

            fixture.seek(3_000_000);
            assert_eq!(stream.timestamp(), 3_000_000);
            fixture.set_position(4_000_000);
            assert_eq!(stream.timestamp(), 4_000_000);
        });
    }
}
