//! Mandelbrot on Rune, the preview described in `../docs/RUNE_PORT.md`.
//!
//! It keeps its own account in `$MANDELBROT_RUNE_DIR`, or in `mandelbrot-rune`
//! under the XDG data and cache directories, and never touches the GTK app's.

mod app;
mod composer;
mod demo;
mod rooms;
mod signin;
mod timeline;
mod trust;

use std::{env, path::PathBuf};

use adw::{Event, Handle, Shell, prelude::*};
use app::Mandelbrot;
use mandelbrot_core::{
    Emoji, Engine, Event as EngineEvent, LoginStep, Paths, SecretStore, SessionState,
    VerificationStep,
};
use rune_notify::{Identity, Notification};

const APP_ID: &str = "org.tunaos.mandelbrot.Rune";

/// The keyring, unless a throwaway account is asked for.
fn secrets() -> SecretStore {
    match env::var("MANDELBROT_RUNE_INSECURE_SECRETS").as_deref() {
        Ok("1") => SecretStore::PlainFile,
        _ => SecretStore::Keyring,
    }
}

fn paths() -> Option<Paths> {
    if let Some(dir) = env::var_os("MANDELBROT_RUNE_DIR").map(PathBuf::from) {
        return Some(Paths {
            data: dir.join("data"),
            cache: dir.join("cache"),
            secrets: secrets(),
        });
    }
    let xdg = |variable: &str, fallback: &str| {
        env::var_os(variable)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(fallback)))
            .map(|base| base.join("mandelbrot-rune"))
    };
    Some(Paths {
        data: xdg("XDG_DATA_HOME", ".local/share")?,
        cache: xdg("XDG_CACHE_HOME", ".cache")?,
        secrets: secrets(),
    })
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    // A scene is invented data: no engine, and no account is touched.
    let scene = env::args().any(|a| a == "--scene");
    Application::new(APP_ID, "Mandelbrot")
        .size(900.0, 640.0)
        .scenes(SCENES)
        .single()
        .run(move |handle| {
            let engine = (!scene).then(paths).flatten().map(|paths| {
                listen_to_notifications(handle.clone());
                Engine::start(paths, move |event| {
                    handle.update(move |app: &mut Mandelbrot, ev| deliver(app, ev, event));
                })
            });
            Mandelbrot::new(move |command| {
                if let Some(engine) = &engine {
                    engine.send(command);
                }
            })
        });
}

/// Hands an event to the window, and does what only the desktop can.
fn deliver(app: &mut Mandelbrot, ev: &mut Event<'_>, event: EngineEvent) {
    match &event {
        // The address is the homeserver's word: only a web page is opened.
        EngineEvent::Login(LoginStep::Browser(url))
            if url.starts_with("https://") || url.starts_with("http://") =>
        {
            // The page says how to carry on if this doesn't work.
            let _ = ev.tx.open_url(url);
        }
        EngineEvent::Notice(notice) if app.wants_notice(notice, rune_notify::app_focused()) => {
            let (title, body) = if notice.sender_name.is_empty() {
                (notice.room_name.clone(), notice.body.clone())
            } else if notice.sender_name == notice.room_name {
                (notice.sender_name.clone(), notice.body.clone())
            } else {
                let body = format!("{}: {}", notice.sender_name, notice.body);
                (notice.room_name.clone(), body)
            };
            // One for each room, which the next message replaces.
            rune_notify::post(
                &Notification::new(notice.room_id.clone(), title)
                    .body(body)
                    .info("room", notice.room_id.clone())
                    .sound(notice.noisy),
            );
        }
        _ => {}
    }
    app.apply(event);
}

/// Opens the room of a notification that is clicked.
fn listen_to_notifications(handle: Handle<Mandelbrot>) {
    if let Err(error) = rune_notify::register(&Identity::new(APP_ID, "Mandelbrot")) {
        tracing::warn!("Notifications can't be raised: {error}");
    }
    rune_notify::on_click(move |click| {
        let Some(room_id) = click.get("room").map(ToOwned::to_owned) else {
            return;
        };
        rune_notify::bring_to_front();
        handle.update(move |app: &mut Mandelbrot, ev| {
            app.open_room(room_id);
            ev.show_content(true);
        });
    });
}

type Scene = fn(&mut Shell<Mandelbrot>);

const SCENES: &[(&str, Scene)] = &[
    ("login", |s| {
        s.app.apply(EngineEvent::Session(SessionState::LoggedOut));
    }),
    ("rooms", |s| {
        demo::logged_in().into_iter().for_each(|e| s.app.apply(e));
    }),
    ("qr", |s| {
        s.app.apply(EngineEvent::Session(SessionState::LoggingIn));
        let step = LoginStep::QrCode(b"https://example.org/an-invented-code".to_vec());
        s.app.apply(EngineEvent::Login(step));
    }),
    ("room", |s| {
        demo::logged_in().into_iter().for_each(|e| s.app.apply(e));
        s.app.open_room(demo::ROOM.into());
        s.app.apply(demo::timeline());
    }),
    ("verify", |s| {
        demo::logged_in().into_iter().for_each(|e| s.app.apply(e));
        let emoji = [
            ("🐶", "Dog"),
            ("🔑", "Key"),
            ("🌵", "Cactus"),
            ("🚀", "Rocket"),
            ("🎩", "Hat"),
            ("🐢", "Turtle"),
            ("⏰", "Clock"),
        ];
        let emoji = emoji
            .map(|(symbol, description)| Emoji {
                symbol: symbol.into(),
                description: description.into(),
            })
            .to_vec();
        s.app
            .apply(EngineEvent::Verification(VerificationStep::Emoji(emoji)));
    }),
];
