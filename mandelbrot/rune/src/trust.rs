//! Verification, recovery, and the questions that protect the account's keys.

use adw::prelude::*;
use mandelbrot_core::{Command, Emoji, Recovery, VerificationStep};

use crate::app::Mandelbrot;

/// What the dialog on top is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    /// How to verify this device.
    Verify,
    /// Signing out would lose the keys.
    ConfirmLogout,
}

/// The dialog to show, the most urgent first.
pub fn dialog(app: &Mandelbrot) -> Option<Dialog<Mandelbrot>> {
    if let Some(key) = &app.recovery_key {
        return Some(recovery_key(key));
    }
    if let Some(step) = &app.verification {
        return Some(verification(step));
    }
    (app.sheet == Some(Sheet::Verify)).then(|| verify(app))
}

/// The question before signing out, when it can't be undone.
pub fn alert(app: &Mandelbrot) -> Option<AlertDialog<Mandelbrot>> {
    (app.sheet == Some(Sheet::ConfirmLogout)).then(|| {
        AlertDialog::new(
            "Log Out Without a Recovery Key?",
            "Encrypted messages can only be read with keys kept on your devices. \
             Without a recovery key, logging out here may lose them for good.",
        )
        .response("cancel", "Cancel", ResponseStyle::Default)
        .response("logout", "Log Out", ResponseStyle::Destructive)
        .on_response(|app: &mut Mandelbrot, response, _| {
            app.sheet = None;
            if response == "logout" {
                app.command(Command::Logout);
            }
        })
    })
}

fn verify(app: &Mandelbrot) -> Dialog<Mandelbrot> {
    let mut content = vbox(12.0).margin(18.0, 18.0);
    content = content.child(Paragraph::new(
        "Verifying this device lets it read encrypted messages sent before you \
         logged in, and lets others trust what it sends.",
    ));
    content = content.child(
        Button::new("verify-other", "Compare Emoji on Another Device")
            .style(ButtonStyle::Suggested)
            .on_press(|app: &mut Mandelbrot, _| {
                app.sheet = None;
                app.command(Command::RequestVerification);
            }),
    );
    if app.trust.recovery != Recovery::Disabled {
        content = content
            .child(
                Entry::new("recovery-input", "Recovery key", &app.recovery_input)
                    .placeholder("Recovery key or passphrase")
                    .secret()
                    .on_change(|app: &mut Mandelbrot, text, _| app.recovery_input = text)
                    .on_activate(|app: &mut Mandelbrot, _| app.recover()),
            )
            .child(
                Button::new("recover", "Use Recovery Key")
                    .on_press(|app: &mut Mandelbrot, _| app.recover()),
            );
    }
    Dialog::new("Verify This Device", content).on_close(|app: &mut Mandelbrot, _| {
        app.sheet = None;
        app.recovery_input.clear();
    })
}

fn recovery_key(key: &str) -> Dialog<Mandelbrot> {
    let content = vbox(12.0)
        .margin(18.0, 18.0)
        .child(Paragraph::new(
            "Write this down and keep it somewhere safe. It is the only way back \
             to your encrypted messages if you lose your devices, and it is not \
             shown again.",
        ))
        .child(Label::new(key).style(LabelStyle::Monospace).selectable())
        .child(
            Button::new("key-saved", "I Have Saved It")
                .style(ButtonStyle::Suggested)
                .on_press(|app: &mut Mandelbrot, _| app.recovery_key = None),
        );
    // Closing it any other way must not lose the key.
    Dialog::new("Recovery Key", content)
}

fn verification(step: &VerificationStep) -> Dialog<Mandelbrot> {
    let mut content = vbox(12.0).margin(18.0, 18.0);
    let give_up = |key: &str, label: &str| {
        Button::new(key, label).on_press(|app: &mut Mandelbrot, _| app.end_verification())
    };
    content = match step {
        VerificationStep::Requested => content
            .child(Paragraph::new(
                "Another of your devices asks to verify with this one. Only continue \
                 if you just started this yourself.",
            ))
            .child(
                Button::new("accept-verification", "Continue")
                    .style(ButtonStyle::Suggested)
                    .on_press(|app: &mut Mandelbrot, _| app.command(Command::AcceptVerification)),
            )
            .child(give_up("decline-verification", "Decline")),
        VerificationStep::Waiting => content
            .child(Paragraph::new("Waiting for the other device…"))
            .child(hbox(0.0).centered().child(Spinner::new(32.0)))
            .child(give_up("cancel-verification", "Cancel")),
        VerificationStep::Emoji(emoji) => content
            .child(Paragraph::new(
                "Check that the other device shows the same emoji, in the same order.",
            ))
            .child(pictures(emoji))
            .child(
                Button::new("emoji-match", "They Match")
                    .style(ButtonStyle::Suggested)
                    .on_press(|app: &mut Mandelbrot, _| {
                        app.command(Command::ConfirmVerification(true));
                    }),
            )
            .child(
                Button::new("emoji-differ", "They Don’t Match")
                    .style(ButtonStyle::Destructive)
                    .on_press(|app: &mut Mandelbrot, _| {
                        app.command(Command::ConfirmVerification(false));
                    }),
            ),
        VerificationStep::Done => content
            .child(Paragraph::new("The devices are verified."))
            .child(give_up("close-verification", "Close")),
        VerificationStep::Cancelled => content
            .child(Paragraph::new("The verification was cancelled."))
            .child(give_up("close-verification", "Close")),
    };
    Dialog::new("Verification", content).on_close(|app: &mut Mandelbrot, _| app.end_verification())
}

fn pictures(emoji: &[Emoji]) -> Container<Mandelbrot> {
    emoji.iter().fold(wrap_box(12.0), |all, e| {
        all.child(
            vbox(4.0)
                .child(
                    Label::new(e.symbol.clone())
                        .style(LabelStyle::Title1)
                        .centered(),
                )
                .child(
                    Label::new(e.description.clone())
                        .style(LabelStyle::Caption)
                        .centered(),
                ),
        )
    })
}
