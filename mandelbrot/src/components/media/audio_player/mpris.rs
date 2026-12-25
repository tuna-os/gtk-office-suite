//! The audio that is loaded in an audio player, offered to the desktop over
//! [MPRIS], so that the shell's media controls and the media keys drive it.
//!
//! The app owns `org.mpris.MediaPlayer2.<app ID>` only while a [`Publication`]
//! is alive. Flatpak lets an app own that name without any permission. Only
//! one player is published at a time: publishing another replaces it.
//!
//! All times are in microseconds, as in both MPRIS and `GtkMediaStream`.
//!
//! [MPRIS]: https://specifications.freedesktop.org/mpris-spec/latest/

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    rc::{Rc, Weak},
};

use gtk::{gio, glib, prelude::*};

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

const XML: &str = r#"
<node>
  <interface name="org.mpris.MediaPlayer2">
    <method name="Raise"/>
    <method name="Quit"/>
    <property name="CanQuit" type="b" access="read"/>
    <property name="CanRaise" type="b" access="read"/>
    <property name="HasTrackList" type="b" access="read"/>
    <property name="Identity" type="s" access="read"/>
    <property name="DesktopEntry" type="s" access="read"/>
    <property name="SupportedUriSchemes" type="as" access="read"/>
    <property name="SupportedMimeTypes" type="as" access="read"/>
  </interface>
  <interface name="org.mpris.MediaPlayer2.Player">
    <method name="Next"/>
    <method name="Previous"/>
    <method name="Pause"/>
    <method name="PlayPause"/>
    <method name="Stop"/>
    <method name="Play"/>
    <method name="Seek">
      <arg type="x" name="Offset" direction="in"/>
    </method>
    <method name="SetPosition">
      <arg type="o" name="TrackId" direction="in"/>
      <arg type="x" name="Position" direction="in"/>
    </method>
    <method name="OpenUri">
      <arg type="s" name="Uri" direction="in"/>
    </method>
    <signal name="Seeked">
      <arg type="x" name="Position"/>
    </signal>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="Rate" type="d" access="readwrite"/>
    <property name="Metadata" type="a{sv}" access="read"/>
    <property name="Volume" type="d" access="readwrite"/>
    <property name="Position" type="x" access="read"/>
    <property name="MinimumRate" type="d" access="read"/>
    <property name="MaximumRate" type="d" access="read"/>
    <property name="CanGoNext" type="b" access="read"/>
    <property name="CanGoPrevious" type="b" access="read"/>
    <property name="CanPlay" type="b" access="read"/>
    <property name="CanPause" type="b" access="read"/>
    <property name="CanSeek" type="b" access="read"/>
    <property name="CanControl" type="b" access="read"/>
  </interface>
</node>
"#;

/// What can be published over MPRIS.
pub(crate) trait MprisPlayer: 'static {
    fn title(&self) -> String;
    fn is_playing(&self) -> bool;
    fn position(&self) -> i64;
    /// The duration, or 0 if it is unknown.
    fn duration(&self) -> i64;
    /// Whether [`MprisPlayer::seek_to`] does anything.
    fn is_seekable(&self) -> bool;
    fn volume(&self) -> f64;
    fn set_volume(&self, volume: f64);
    fn play(&self);
    fn pause(&self);
    /// Seek to `position`. Whoever publishes the player reports where it lands
    /// with [`Publication::seeked`].
    fn seek_to(&self, position: i64);
    /// Present the application.
    fn raise(&self);
}

/// The properties whose changes are signalled.
#[derive(Debug, Clone, PartialEq)]
struct State {
    status: &'static str,
    title: String,
    duration: i64,
    seekable: bool,
    volume: f64,
}

/// What the D-Bus handlers work on.
struct Shared {
    connection: gio::DBusConnection,
    app_id: String,
    track_id: glib::variant::ObjectPath,
    player: Rc<dyn MprisPlayer>,
    /// Whether playback was stopped, rather than paused.
    stopped: Cell<bool>,
    /// The state that the listeners know about.
    last: RefCell<Option<State>>,
}

impl Shared {
    fn state(&self) -> State {
        if self.player.is_playing() {
            self.stopped.set(false);
        }

        let status = if self.player.is_playing() {
            "Playing"
        } else if self.stopped.get() {
            "Stopped"
        } else {
            "Paused"
        };

        State {
            status,
            title: self.player.title(),
            duration: self.player.duration(),
            seekable: self.player.is_seekable(),
            volume: self.player.volume(),
        }
    }

    fn metadata(&self, state: &State) -> glib::Variant {
        let mut metadata = HashMap::from([
            ("mpris:trackid", self.track_id.to_variant()),
            ("xesam:title", state.title.to_variant()),
        ]);
        // 0 means that the duration is unknown.
        if state.duration > 0 {
            metadata.insert("mpris:length", state.duration.to_variant());
        }
        metadata.to_variant()
    }

    fn property(&self, interface: &str, name: &str) -> glib::Variant {
        match (interface, name) {
            (ROOT_INTERFACE, "Identity") => "Mandelbrot".to_variant(),
            (ROOT_INTERFACE, "DesktopEntry") => self.app_id.to_variant(),
            (ROOT_INTERFACE, "SupportedUriSchemes" | "SupportedMimeTypes") => {
                Vec::<String>::new().to_variant()
            }
            (_, "PlaybackStatus") => self.state().status.to_variant(),
            (_, "Metadata") => self.metadata(&self.state()),
            (_, "Position") => self.player.position().to_variant(),
            (_, "Volume") => self.player.volume().to_variant(),
            (_, "Rate" | "MinimumRate" | "MaximumRate") => 1.0_f64.to_variant(),
            (_, "CanSeek") => self.player.is_seekable().to_variant(),
            (_, "CanRaise" | "CanPlay" | "CanPause" | "CanControl") => true.to_variant(),
            // CanQuit, HasTrackList, CanGoNext and CanGoPrevious.
            _ => false.to_variant(),
        }
    }

    fn call(&self, method: &str, parameters: &glib::Variant) {
        let player = &self.player;
        match method {
            "Raise" => player.raise(),
            "Pause" => player.pause(),
            "PlayPause" if player.is_playing() => player.pause(),
            "Play" | "PlayPause" => player.play(),
            "Stop" => {
                player.pause();
                // A player that cannot go back to the start is only paused.
                if player.is_seekable() {
                    player.seek_to(0);
                    self.stopped.set(true);
                }
            }
            "Seek" => {
                if let Some((offset,)) = parameters.get::<(i64,)>() {
                    let mut target = player.position().saturating_add(offset).max(0);
                    if player.duration() > 0 {
                        target = target.min(player.duration());
                    }
                    player.seek_to(target);
                }
            }
            "SetPosition" => {
                if parameters.n_children() == 2
                    && parameters.child_value(0) == self.track_id.to_variant()
                    && let Some(position) = parameters.child_value(1).get::<i64>()
                    && position >= 0
                    && (player.duration() <= 0 || position <= player.duration())
                {
                    player.seek_to(position);
                }
            }
            // There is no next or previous track, and nothing else to open.
            _ => {}
        }
        self.update();
    }

    fn seeked(&self, position: i64) {
        self.emit(PLAYER_INTERFACE, "Seeked", &(position,).to_variant());
    }

    /// Signal the properties that changed since the last time.
    fn update(&self) {
        let state = self.state();
        let Some(last) = self.last.replace(Some(state.clone())) else {
            return;
        };

        let mut changed = HashMap::new();
        if state.status != last.status {
            changed.insert("PlaybackStatus", state.status.to_variant());
        }
        if state.title != last.title || state.duration != last.duration {
            changed.insert("Metadata", self.metadata(&state));
        }
        if state.seekable != last.seekable {
            changed.insert("CanSeek", state.seekable.to_variant());
        }
        if state.volume.to_bits() != last.volume.to_bits() {
            changed.insert("Volume", state.volume.to_variant());
        }

        if !changed.is_empty() {
            let args = (PLAYER_INTERFACE, changed, Vec::<String>::new()).to_variant();
            self.emit(
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &args,
            );
        }
    }

    fn emit(&self, interface: &str, signal: &str, args: &glib::Variant) {
        if let Err(error) =
            self.connection
                .emit_signal(None, OBJECT_PATH, interface, signal, Some(args))
        {
            tracing::warn!("MPRIS: could not emit {signal}: {error}");
        }
    }
}

/// The D-Bus objects and name of a published player.
struct Export {
    shared: Rc<Shared>,
    registrations: RefCell<Vec<gio::RegistrationId>>,
    owner: RefCell<Option<gio::OwnerId>>,
}

impl Export {
    fn register(&self, interface_name: &str) -> Result<(), glib::Error> {
        let interface = gio::DBusNodeInfo::for_xml(XML)?
            .lookup_interface(interface_name)
            .ok_or_else(|| glib::Error::new(gio::DBusError::UnknownInterface, interface_name))?;

        let called = self.shared.clone();
        let read = self.shared.clone();
        let written = self.shared.clone();
        let registration = self
            .shared
            .connection
            .register_object(OBJECT_PATH, &interface)
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                called.call(method, &parameters);
                invocation.return_value(None);
            })
            .property(move |_, _, _, interface, name| read.property(interface, name))
            .set_property(move |_, _, _, _, name, value| {
                // The rate is fixed, so only the volume can be set.
                if name == "Volume"
                    && let Some(volume) = value.get::<f64>()
                {
                    written.player.set_volume(volume.clamp(0.0, 1.0));
                    written.update();
                }
                true
            })
            .build()?;
        self.registrations.borrow_mut().push(registration);
        Ok(())
    }

    fn close(&self) {
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
        for registration in self.registrations.take() {
            if let Err(error) = self.shared.connection.unregister_object(registration) {
                tracing::warn!("MPRIS: could not unregister: {error}");
            }
        }
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.close();
    }
}

thread_local! {
    /// The export that currently holds the object path.
    static CURRENT: RefCell<Weak<Export>> = const { RefCell::new(Weak::new()) };
}

/// A player that is visible over MPRIS until this is dropped.
pub(crate) struct Publication(Rc<Export>);

impl fmt::Debug for Publication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Publication").finish_non_exhaustive()
    }
}

impl Publication {
    /// Whether this was not replaced by a newer publication.
    pub(crate) fn is_active(&self) -> bool {
        !self.0.registrations.borrow().is_empty()
    }

    /// Signal the changes of the player's state.
    pub(crate) fn update(&self) {
        if self.is_active() {
            self.0.shared.update();
        }
    }

    /// Signal that the position jumped.
    pub(crate) fn seeked(&self, position: i64) {
        if self.is_active() {
            self.0.shared.seeked(position);
        }
    }
}

/// Offer `player` on `connection` under the MPRIS name of `app_id`.
pub(crate) fn publish(
    connection: &gio::DBusConnection,
    app_id: &str,
    player: Rc<dyn MprisPlayer>,
) -> Result<Publication, glib::Error> {
    thread_local!(static TRACKS: Cell<u64> = const { Cell::new(0) });
    let track = TRACKS.replace(TRACKS.get() + 1);
    let track_id =
        glib::variant::ObjectPath::try_from(format!("/org/tunaos/mandelbrot/track/{track}"))
            .map_err(|error| glib::Error::new(gio::DBusError::Failed, &error.to_string()))?;

    if let Some(previous) = CURRENT.with_borrow(Weak::upgrade) {
        previous.close();
    }

    let export = Rc::new(Export {
        shared: Rc::new(Shared {
            connection: connection.clone(),
            app_id: app_id.to_owned(),
            track_id,
            player,
            stopped: Cell::default(),
            last: RefCell::default(),
        }),
        registrations: RefCell::default(),
        owner: RefCell::default(),
    });
    export.register(ROOT_INTERFACE)?;
    export.register(PLAYER_INTERFACE)?;
    export.shared.update();

    let owner = gio::bus_own_name_on_connection(
        connection,
        &format!("{ROOT_INTERFACE}.{app_id}"),
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, name| tracing::warn!("MPRIS: could not own {name}"),
    );
    export.owner.replace(Some(owner));
    CURRENT.set(Rc::downgrade(&export));

    Ok(Publication(export))
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        cell::Cell,
        io::{BufRead, BufReader, Write},
        process::{Child, Command, Stdio},
    };

    use super::*;

    const NAME: &str = "org.mpris.MediaPlayer2.org.example.Test";
    const LENGTH: i64 = 10_000_000;
    /// A bus of its own needs no installed configuration.
    const BUS_CONFIG: &str = r#"<busconfig>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
    <allow user="*"/>
  </policy>
</busconfig>"#;

    /// A private bus, so that the test never touches the session's.
    pub(in super::super) struct Bus(Child, String);

    impl Bus {
        pub(in super::super) fn start() -> Self {
            let mut config = tempfile::NamedTempFile::new().expect("bus configuration");
            config
                .write_all(BUS_CONFIG.as_bytes())
                .expect("bus configuration");
            let mut child = Command::new("dbus-daemon")
                .args(["--nofork", "--print-address", "--config-file"])
                .arg(config.path())
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            BufReader::new(child.stdout.take().expect("stdout"))
                .read_line(&mut address)
                .expect("bus address");
            Self(child, address.trim().to_owned())
        }

        pub(in super::super) fn connect(&self) -> gio::DBusConnection {
            gio::DBusConnection::for_address_sync(
                &self.1,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .expect("connection")
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[derive(Default)]
    struct TestPlayer {
        playing: Cell<bool>,
        position: Cell<i64>,
    }

    impl MprisPlayer for TestPlayer {
        fn title(&self) -> String {
            "voice.ogg".to_owned()
        }
        fn is_playing(&self) -> bool {
            self.playing.get()
        }
        fn position(&self) -> i64 {
            self.position.get()
        }
        fn duration(&self) -> i64 {
            LENGTH
        }
        fn is_seekable(&self) -> bool {
            true
        }
        fn volume(&self) -> f64 {
            1.0
        }
        fn set_volume(&self, _volume: f64) {}
        fn play(&self) {
            self.playing.set(true);
        }
        fn pause(&self) {
            self.playing.set(false);
        }
        fn seek_to(&self, position: i64) {
            self.position.set(position);
        }
        fn raise(&self) {}
    }

    pub(in super::super) struct Client(
        pub(in super::super) gio::DBusConnection,
        pub(in super::super) glib::MainContext,
    );

    impl Client {
        fn call(
            &self,
            destination: &str,
            path: &str,
            interface: &str,
            method: &str,
            args: Option<&glib::Variant>,
        ) -> glib::Variant {
            self.1
                .block_on(self.0.call_future(
                    Some(destination),
                    path,
                    interface,
                    method,
                    args,
                    None,
                    gio::DBusCallFlags::NONE,
                    5000,
                ))
                .unwrap_or_else(|error| panic!("{method}: {error}"))
        }

        pub(in super::super) fn player(&self, method: &str, args: Option<&glib::Variant>) {
            self.call(NAME, OBJECT_PATH, PLAYER_INTERFACE, method, args);
        }

        pub(in super::super) fn get(&self, property: &str) -> glib::Variant {
            let reply = self.call(
                NAME,
                OBJECT_PATH,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(PLAYER_INTERFACE, property).to_variant()),
            );
            reply.child_value(0).as_variant().expect("a variant")
        }

        pub(in super::super) fn status(&self) -> String {
            self.get("PlaybackStatus").get().expect("a string")
        }

        pub(in super::super) fn metadata(&self) -> HashMap<String, glib::Variant> {
            self.get("Metadata").get().expect("metadata")
        }

        pub(in super::super) fn has_owner(&self) -> bool {
            let reply = self.call(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(NAME,).to_variant()),
            );
            reply.get::<(bool,)>() == Some((true,))
        }

        /// Wait for the bus to say that the name has, or lacks, an owner.
        pub(in super::super) fn wait_for_name(&self, owned: bool) {
            for _ in 0..200 {
                if self.has_owner() == owned {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("{NAME} owned: expected {owned}");
        }
    }

    #[test]
    fn a_published_player_is_driven_over_dbus_until_it_is_dropped() {
        let bus = Bus::start();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let server = bus.connect();
                let client = Client(bus.connect(), context.clone());
                let player = Rc::new(TestPlayer::default());

                let publication =
                    publish(&server, "org.example.Test", player.clone()).expect("publish");
                client.wait_for_name(true);
                assert_eq!(client.status(), "Paused");

                let metadata = client.metadata();
                assert_eq!(metadata["xesam:title"].str(), Some("voice.ogg"));
                assert_eq!(metadata["mpris:length"].get::<i64>(), Some(LENGTH));
                let track = metadata["mpris:trackid"].clone();

                client.player("Play", None);
                assert!(player.playing.get());
                assert_eq!(client.status(), "Playing");
                client.player("Pause", None);
                assert_eq!(client.status(), "Paused");
                client.player("PlayPause", None);
                assert!(player.playing.get());

                client.player("Seek", Some(&(3_000_000_i64,).to_variant()));
                assert_eq!(client.get("Position").get::<i64>(), Some(3_000_000));
                client.player("Seek", Some(&(-9_000_000_i64,).to_variant()));
                assert_eq!(player.position.get(), 0);
                client.player("Seek", Some(&(i64::MAX,).to_variant()));
                assert_eq!(player.position.get(), LENGTH);

                let set_position = |track: &glib::Variant, position: i64| {
                    let args =
                        glib::Variant::tuple_from_iter([track.clone(), position.to_variant()]);
                    client.player("SetPosition", Some(&args));
                };
                set_position(&track, 4_000_000);
                assert_eq!(player.position.get(), 4_000_000);
                // Out of range, or about another track: ignored.
                set_position(&track, LENGTH + 1);
                let other = glib::variant::ObjectPath::try_from("/other").expect("path");
                set_position(&other.to_variant(), 1);
                assert_eq!(player.position.get(), 4_000_000);

                client.player("Stop", None);
                assert_eq!(client.status(), "Stopped");
                assert!(!player.playing.get());
                assert_eq!(player.position.get(), 0);

                // A newer player takes over the name, and dropping the older
                // publication afterwards leaves it alone.
                let newer = publish(&server, "org.example.Test", player.clone()).expect("publish");
                assert!(!publication.is_active());
                drop(publication);
                client.wait_for_name(true);
                assert_eq!(client.status(), "Paused");

                drop(newer);
                client.wait_for_name(false);
            })
            .expect("main context");
    }
}
