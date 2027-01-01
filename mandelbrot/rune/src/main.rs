//! Mandelbrot on Rune, the preview described in `../docs/RUNE_PORT.md`.
//!
//! It keeps its own account in `$MANDELBROT_RUNE_DIR`, or in `mandelbrot-rune`
//! under the XDG data and cache directories, and never touches the GTK app's.

mod app;
mod composer;
mod demo;
mod rooms;
mod timeline;
mod trust;

use std::{env, path::PathBuf};

use adw::{Shell, prelude::*};
use app::Mandelbrot;
use mandelbrot_core::{
    Emoji, Engine, Event as EngineEvent, Paths, SecretStore, SessionState, VerificationStep,
};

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
                Engine::start(paths, move |event| {
                    handle.update(move |app: &mut Mandelbrot, _| app.apply(event));
                })
            });
            Mandelbrot::new(move |command| {
                if let Some(engine) = &engine {
                    engine.send(command);
                }
            })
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
