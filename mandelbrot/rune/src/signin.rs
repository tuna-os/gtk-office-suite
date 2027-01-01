//! The screens of someone not signed in: the form, and what to do next while a
//! browser or another device is involved.

use adw::{prelude::*, rune};
use mandelbrot_core::{Command, LoginStep, SessionState};

use crate::app::{Mandelbrot, Picture};

pub fn window(app: &Mandelbrot) -> Window<Mandelbrot> {
    let content = match &app.login_step {
        Some(step) if app.session == SessionState::LoggingIn => steps(app, step),
        _ => form(app),
    };
    Window::new(Page::content(
        "Log In",
        Clamp::new(content).max_width(360.0),
    ))
}

fn cancel() -> Button<Mandelbrot> {
    Button::new("cancel-login", "Cancel")
        .pill()
        .on_press(|app: &mut Mandelbrot, _| app.command(Command::CancelLogin))
}

fn form(app: &Mandelbrot) -> Container<Mandelbrot> {
    let busy = app.session == SessionState::LoggingIn;
    let field = |key: &str, label: &str, text: &str, set: fn(&mut Mandelbrot, String)| {
        Entry::new(key, label, text)
            .placeholder(label)
            .enabled(!busy)
            .on_change(move |app: &mut Mandelbrot, text, _| set(app, text))
            .on_activate(|app: &mut Mandelbrot, _| app.log_in())
    };
    let mut form = vbox(12.0)
        .margin(0.0, 24.0)
        .child(field(
            "homeserver",
            "Homeserver",
            &app.homeserver,
            |a, t| a.homeserver = t,
        ))
        .child(field("username", "Username", &app.username, |a, t| {
            a.username = t
        }))
        .child(field("password", "Password", &app.password, |a, t| a.password = t).secret());
    if let Some(error) = &app.error {
        form = form.child(Paragraph::new(error.clone()));
    }
    let label = if busy { "Logging In…" } else { "Log In" };
    let log_in = Button::new("log-in", label)
        .style(ButtonStyle::Suggested)
        .pill()
        .enabled(!busy)
        .on_press(|app: &mut Mandelbrot, _| app.log_in());
    form = form.child(hbox(0.0).centered().child(log_in));
    if busy {
        return form.child(hbox(0.0).centered().child(cancel()));
    }
    // These need no more than the homeserver.
    form.child(
        hbox(0.0).centered().child(
            Button::new("log-in-browser", "Sign In with Browser")
                .pill()
                .on_press(|app: &mut Mandelbrot, _| app.log_in_elsewhere(false)),
        ),
    )
    .child(
        hbox(0.0).centered().child(
            Button::new("log-in-qr", "Sign In with Another Device")
                .pill()
                .on_press(|app: &mut Mandelbrot, _| app.log_in_elsewhere(true)),
        ),
    )
}

fn steps(app: &Mandelbrot, step: &LoginStep) -> Container<Mandelbrot> {
    let page = vbox(18.0).margin(12.0, 24.0);
    let text = |t: &str| Paragraph::new(t);
    let page = match step {
        LoginStep::Browser(url) => {
            let (open, copy) = (url.clone(), url.clone());
            page.child(text("Finish signing in in your web browser."))
                .child(
                    hbox(8.0)
                        .centered()
                        .child(Button::new("open-browser", "Open Again").on_press(
                            move |_: &mut Mandelbrot, ev| {
                                let _ = ev.tx.open_url(&open);
                            },
                        ))
                        .child(Button::new("copy-link", "Copy Link").on_press(
                            move |_: &mut Mandelbrot, ev| {
                                ev.tx.copy(copy.clone());
                                ev.toast("Link copied");
                            },
                        )),
                )
        }
        LoginStep::QrCode(_) => {
            let page = page.child(text(
                "On a device that is already signed in, choose to link a new device \
                 and scan this code.",
            ));
            match &app.qr_code {
                Some(code) => page.child(hbox(0.0).centered().child(Code(code.clone()))),
                None => page.child(text("The code couldn’t be drawn.")),
            }
        }
        LoginStep::CheckCode => page
            .child(text("Enter the two digits your other device shows."))
            .child(
                Entry::new("check-code", "Code", &app.check_code)
                    .placeholder("00")
                    .on_change(|app: &mut Mandelbrot, text, _| app.check_code = text)
                    .on_activate(|app: &mut Mandelbrot, _| app.send_check_code()),
            )
            .child(
                hbox(0.0).centered().child(
                    Button::new("send-check-code", "Continue")
                        .style(ButtonStyle::Suggested)
                        .pill()
                        .on_press(|app: &mut Mandelbrot, _| app.send_check_code()),
                ),
            ),
        LoginStep::Confirm(code) => page
            .child(text(
                "Approve the sign-in on your other device. If it asks for a code, enter this one:",
            ))
            .child(
                Label::new(code.clone())
                    .style(LabelStyle::Title1)
                    .centered()
                    .selectable(),
            ),
    };
    page.child(hbox(0.0).centered().child(cancel()))
}

/// A QR code, black on white whatever the theme, as cameras expect.
struct Code(Picture);

impl Widget<Mandelbrot> for Code {
    fn build(self: Box<Self>, _: &mut adw::Build<'_, Mandelbrot>) -> rune::El {
        // A screen pixel to a picture pixel at twice the scale.
        let (width, height) = (self.0.width as f32 / 2.0, self.0.height as f32 / 2.0);
        rune::el()
            .size(width, height)
            .pixels_fit(&self.0.pixels, rune::SurfaceFit::Fill)
            .label("QR code")
    }
}

/// `data` as a QR code with its quiet border.
pub fn qr_code(data: &[u8]) -> Option<Picture> {
    const BORDER: usize = 4;
    const DOT: usize = 8;
    let code = qrcode::QrCode::new(data).ok()?;
    let modules = code.width();
    let dark: Vec<bool> = code
        .into_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    let side = (modules + 2 * BORDER) * DOT;
    let mut rgba = vec![255; side * side * 4];
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let module = |at: usize| (at / DOT).checked_sub(BORDER).filter(|&m| m < modules);
        if let (Some(x), Some(y)) = (module(i % side), module(i / side))
            && dark[y * modules + x]
        {
            pixel[..3].fill(0);
        }
    }
    let side = u32::try_from(side).ok()?;
    Some(Picture {
        pixels: rune::Pixels::from_rgba(side, side, rgba),
        width: side,
        height: side,
    })
}
