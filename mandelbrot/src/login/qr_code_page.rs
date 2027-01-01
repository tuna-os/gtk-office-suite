use adw::{prelude::*, subclass::prelude::*};
use futures_channel::mpsc::UnboundedReceiver;
use futures_util::StreamExt;
use gettextrs::gettext;
use gtk::{glib, glib::clone};
use matrix_sdk::{
    Client,
    authentication::oauth::qrcode::{
        CheckCodeSender, GeneratedQrProgress, LoginProgress, Msc4108IntentData, QRCodeLoginError,
        QrCodeData, QrCodeIntentData, QrProgress, SecureChannelError,
    },
    config::RequestConfig,
};
use tokio::task::{AbortHandle, JoinHandle};
use tracing::warn;

use super::{Login, client_registration_data};
use crate::{
    components::{OfflineBanner, QrCodeScanner, ScannedQrCode},
    contrib::QRCode,
    gettext_f, spawn, spawn_tokio, toast,
};

mod imp {
    use std::cell::{Cell, RefCell};

    use glib::subclass::InitializingObject;

    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate, glib::Properties)]
    #[template(resource = "/org/tunaos/mandelbrot/ui/login/qr_code_page.ui")]
    #[properties(wrapper_type = super::LoginQrCodePage)]
    pub struct LoginQrCodePage {
        #[template_child]
        stack: TemplateChild<gtk::Stack>,
        #[template_child]
        qrcode_scanner_bin: TemplateChild<adw::Bin>,
        #[template_child]
        check_code_label: TemplateChild<gtk::Label>,
        #[template_child]
        waiting_label: TemplateChild<gtk::Label>,
        #[template_child]
        user_code_label: TemplateChild<gtk::Label>,
        #[template_child]
        error_label: TemplateChild<gtk::Label>,
        #[template_child]
        retry_button: TemplateChild<gtk::Button>,
        #[template_child]
        show_instead_button: TemplateChild<gtk::Button>,
        #[template_child]
        server_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        show_code_button: TemplateChild<gtk::Button>,
        #[template_child]
        qrcode: TemplateChild<QRCode>,
        #[template_child]
        check_code_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        send_code_button: TemplateChild<gtk::Button>,
        /// The ancestor `Login` object.
        #[property(get, set, nullable)]
        login: glib::WeakRef<Login>,
        /// The QR code scanner, if any.
        qrcode_scanner: RefCell<Option<(QrCodeScanner, glib::SignalHandlerId)>>,
        /// The abort handle for the ongoing login task.
        abort_handle: RefCell<Option<AbortHandle>>,
        /// Where to send the check code typed by the user, while the other
        /// device waits for it.
        check_code_sender: RefCell<Option<CheckCodeSender>>,
        /// Incremented every time the page is reset, so that an attempt that
        /// was cancelled does not touch the UI of the next one.
        generation: Cell<u32>,
        /// Whether the current attempt shows a QR code rather than scanning
        /// one.
        showing_code: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LoginQrCodePage {
        const NAME: &'static str = "LoginQrCodePage";
        type Type = super::LoginQrCodePage;
        type ParentType = adw::NavigationPage;

        fn class_init(klass: &mut Self::Class) {
            OfflineBanner::ensure_type();
            QRCode::ensure_type();

            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);
        }

        fn instance_init(obj: &InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for LoginQrCodePage {}

    impl WidgetImpl for LoginQrCodePage {
        fn grab_focus(&self) -> bool {
            match self.stack.visible_child_name().as_deref() {
                Some("error") => self.retry_button.grab_focus(),
                Some("server") => self.server_row.grab_focus(),
                Some("enter-code") => self.check_code_row.grab_focus(),
                _ => false,
            }
        }
    }

    impl NavigationPageImpl for LoginQrCodePage {
        fn shown(&self) {
            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.start().await;
                }
            ));
        }

        fn hidden(&self) {
            self.clean();
        }
    }

    #[gtk::template_callbacks]
    impl LoginQrCodePage {
        /// Start to scan a QR code.
        async fn start(&self) {
            self.clean();
            let generation = self.generation.get();

            let Some(qrcode_scanner) = QrCodeScanner::new().await else {
                // The user can still sign in by showing a code, so stay here if
                // they already moved on.
                if generation == self.generation.get() {
                    self.show_error(&gettext("Could not access the camera"));
                }
                return;
            };

            if generation != self.generation.get() {
                return;
            }

            self.qrcode_scanner_bin.set_child(Some(&qrcode_scanner));

            let qrcode_detected_handler = qrcode_scanner.connect_qrcode_detected(clone!(
                #[weak(rename_to = imp)]
                self,
                move |_, scanned| {
                    imp.qrcode_detected(scanned);
                }
            ));

            self.qrcode_scanner
                .replace(Some((qrcode_scanner, qrcode_detected_handler)));
        }

        /// Try to scan a QR code again after an error.
        #[template_callback]
        async fn retry(&self) {
            if self.showing_code.get() {
                self.choose_server();
            } else {
                self.start().await;
            }
        }

        /// Ask for the homeserver to use to show a QR code.
        ///
        /// The new device creates the rendezvous session that the QR code
        /// points to, so unlike when scanning, it needs a homeserver first.
        #[template_callback]
        fn choose_server(&self) {
            self.clean();
            self.showing_code.set(true);
            self.stack.set_visible_child_name("server");
            self.server_changed();
            self.server_row.grab_focus();
        }

        /// The homeserver entry changed.
        #[template_callback]
        fn server_changed(&self) {
            self.show_code_button
                .set_sensitive(!self.server_row.text().trim().is_empty());
        }

        /// Go back to scanning a QR code.
        #[template_callback]
        async fn scan_instead(&self) {
            self.start().await;
        }

        /// Cancel showing the QR code.
        #[template_callback]
        fn cancel_show(&self) {
            self.choose_server();
        }

        /// Show a QR code for the other device to scan.
        #[template_callback]
        async fn show_code(&self) {
            let server_name = self.server_row.text().trim().to_owned();
            if server_name.is_empty() {
                return;
            }

            self.clean();
            self.showing_code.set(true);
            let generation = self.generation.get();

            let Some(client) = self.build_client(server_name, generation).await else {
                return;
            };

            let support_client = client.clone();
            let support =
                spawn_tokio!(async move { support_client.oauth().check_qr_login_support().await })
                    .await
                    .expect("task was not aborted");

            if generation != self.generation.get() {
                return;
            }

            match support {
                Ok(support) if support.can_generate() => {}
                Ok(_) => {
                    self.show_error(&gettext(
                        "This homeserver does not support signing in with a QR code",
                    ));
                    return;
                }
                Err(error) => {
                    warn!("Could not check for QR code login support: {error}");
                    self.show_error(&gettext("Could not connect to the homeserver"));
                    return;
                }
            }

            let (sender, receiver) = futures_channel::mpsc::unbounded();

            let handle = spawn_tokio!(async move {
                let registration_data = client_registration_data();
                let oauth = client.oauth();
                let qr_login = oauth
                    .login_with_qr_code(Some(&registration_data))
                    .generate();
                let mut progress = qr_login.subscribe_to_progress();

                let progress_task = tokio::spawn(async move {
                    while let Some(state) = progress.next().await {
                        if sender.unbounded_send(state).is_err() {
                            break;
                        }
                    }
                });

                let result = qr_login.await;
                progress_task.abort();

                result
            });

            self.finish_login(handle, receiver, generation, Self::update_show_progress)
                .await;
        }

        /// Send the check code displayed by the other device.
        #[template_callback]
        async fn send_check_code(&self) {
            let Some(check_code) = parse_check_code(&self.check_code_row.text()) else {
                return;
            };
            let Some(sender) = self.check_code_sender.take() else {
                return;
            };

            self.waiting_label.set_label(&gettext("Checking the code…"));
            self.user_code_label.set_visible(false);
            self.stack.set_visible_child_name("waiting");

            let handle = spawn_tokio!(async move { sender.send(check_code).await });

            if let Err(error) = handle.await.expect("task was not aborted") {
                // The login task reports why it stopped listening.
                warn!("Could not send the check code: {error}");
            }
        }

        /// The check code entry changed.
        #[template_callback]
        fn check_code_changed(&self) {
            self.send_code_button
                .set_sensitive(parse_check_code(&self.check_code_row.text()).is_some());
        }

        /// Build the client for the given homeserver and give it to the parent
        /// `Login`.
        ///
        /// Returns `None` if it failed or if the attempt was cancelled.
        async fn build_client(&self, server_name: String, generation: u32) -> Option<Client> {
            let login = self.login.upgrade()?;

            self.stack.set_visible_child_name("connecting");

            let client_handle = spawn_tokio!(async move {
                Client::builder()
                    .server_name_or_homeserver_url(server_name)
                    .request_config(RequestConfig::new().retry_limit(2))
                    .build()
                    .await
            });
            let result = client_handle.await.expect("task was not aborted");

            if generation != self.generation.get() {
                return None;
            }

            match result {
                Ok(client) => {
                    login.set_client(Some(client.clone()));
                    Some(client)
                }
                Err(error) => {
                    warn!("Could not build client for QR code login: {error}");
                    self.show_error(&gettext("Could not connect to the homeserver"));
                    None
                }
            }
        }

        /// Follow the given login task until it ends, and create the session if
        /// it succeeds.
        async fn finish_login<Q: 'static>(
            &self,
            handle: JoinHandle<Result<(), QRCodeLoginError>>,
            mut receiver: UnboundedReceiver<LoginProgress<Q>>,
            generation: u32,
            update_progress: fn(&Self, LoginProgress<Q>),
        ) {
            self.abort_handle.replace(Some(handle.abort_handle()));

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    while let Some(progress) = receiver.next().await {
                        if generation != imp.generation.get() {
                            break;
                        }
                        update_progress(&imp, progress);
                    }
                }
            ));

            let result = handle.await;

            if generation != self.generation.get() {
                return;
            }

            self.abort_handle.take();
            self.check_code_sender.take();

            let Ok(result) = result else {
                return;
            };

            match result {
                Ok(()) => {
                    if let Some(login) = self.login.upgrade() {
                        login.create_session().await;
                    }
                }
                Err(error) => {
                    warn!("Could not log in with QR code: {error}");
                    self.show_error(&login_error_message(&error, self.showing_code.get()));
                }
            }
        }

        /// Handle a detected QR code.
        fn qrcode_detected(&self, scanned: ScannedQrCode) {
            if self.abort_handle.borrow().is_some() {
                // A login is already ongoing.
                return;
            }

            let obj = self.obj();

            let ScannedQrCode::Login(qr_code_data) = scanned else {
                toast!(obj, gettext("The scanned QR code is not a sign-in QR code"));
                return;
            };

            let QrCodeIntentData::Msc4108 {
                data: Msc4108IntentData::Reciprocate { server_name },
                ..
            } = qr_code_data.intent_data()
            else {
                toast!(
                    obj,
                    gettext(
                        "Invalid QR code, it must be generated by a device that is already signed in"
                    )
                );
                return;
            };
            let server_name = server_name.clone();

            self.drop_qrcode_scanner();

            spawn!(clone!(
                #[weak(rename_to = imp)]
                self,
                async move {
                    imp.login_with_qr_code(qr_code_data, server_name).await;
                }
            ));
        }

        /// Log in with the given QR code data and server name.
        async fn login_with_qr_code(&self, qr_code_data: QrCodeData, server_name: String) {
            let generation = self.generation.get();

            // Build the client for the homeserver advertised in the QR code.
            let Some(client) = self.build_client(server_name, generation).await else {
                return;
            };

            let (sender, receiver) = futures_channel::mpsc::unbounded();

            let handle = spawn_tokio!(async move {
                let registration_data = client_registration_data();
                let oauth = client.oauth();
                let qr_login = oauth
                    .login_with_qr_code(Some(&registration_data))
                    .scan(&qr_code_data);
                let mut progress = qr_login.subscribe_to_progress();

                let progress_task = tokio::spawn(async move {
                    while let Some(state) = progress.next().await {
                        if sender.unbounded_send(state).is_err() {
                            break;
                        }
                    }
                });

                let result = qr_login.await;
                progress_task.abort();

                result
            });

            self.finish_login(handle, receiver, generation, Self::update_progress)
                .await;
        }

        /// Update the UI according to the progress of the login.
        fn update_progress(&self, progress: LoginProgress<QrProgress>) {
            match progress {
                LoginProgress::Starting => {
                    self.stack.set_visible_child_name("connecting");
                }
                LoginProgress::EstablishingSecureChannel(QrProgress { check_code }) => {
                    self.check_code_label.set_label(&format!("{check_code:02}"));
                    self.stack.set_visible_child_name("check-code");
                }
                LoginProgress::WaitingForToken { user_code } => {
                    self.show_waiting_for_token(&user_code);
                }
                LoginProgress::SyncingSecrets => self.show_syncing_secrets(),
                LoginProgress::Done => {}
            }
        }

        /// Update the UI according to the progress of a login where this device
        /// shows the QR code.
        fn update_show_progress(&self, progress: LoginProgress<GeneratedQrProgress>) {
            match progress {
                LoginProgress::Starting => {
                    self.stack.set_visible_child_name("connecting");
                }
                LoginProgress::EstablishingSecureChannel(GeneratedQrProgress::QrReady(data)) => {
                    self.qrcode.set_bytes(&data.to_bytes());
                    self.stack.set_visible_child_name("show");
                }
                LoginProgress::EstablishingSecureChannel(GeneratedQrProgress::QrScanned(
                    sender,
                )) => {
                    self.check_code_sender.replace(Some(sender));
                    self.check_code_row.set_text("");
                    self.check_code_changed();
                    self.stack.set_visible_child_name("enter-code");
                    self.check_code_row.grab_focus();
                }
                LoginProgress::WaitingForToken { user_code } => {
                    self.show_waiting_for_token(&user_code);
                }
                LoginProgress::SyncingSecrets => self.show_syncing_secrets(),
                LoginProgress::Done => {}
            }
        }

        /// Wait for the sign-in to be confirmed on the other device.
        fn show_waiting_for_token(&self, user_code: &str) {
            self.waiting_label.set_label(&gettext(
                "Confirm the sign-in on your other device to continue",
            ));
            self.user_code_label.set_label(&gettext_f(
                // Translators: Do NOT translate the content between '{' and '}', this is
                // a variable name.
                "Security code: {code}",
                &[("code", user_code)],
            ));
            self.user_code_label.set_visible(true);
            self.stack.set_visible_child_name("waiting");
        }

        /// Wait for the secrets of the account.
        fn show_syncing_secrets(&self) {
            self.waiting_label
                .set_label(&gettext("Setting up the session…"));
            self.user_code_label.set_visible(false);
            self.stack.set_visible_child_name("waiting");
        }

        /// Show the given error message.
        fn show_error(&self, message: &str) {
            self.error_label.set_label(message);
            self.show_instead_button
                .set_visible(!self.showing_code.get());
            self.stack.set_visible_child_name("error");
            self.retry_button.grab_focus();
        }

        /// Drop the QR code scanner, if any.
        fn drop_qrcode_scanner(&self) {
            if let Some((qrcode_scanner, handler)) = self.qrcode_scanner.take() {
                qrcode_scanner.disconnect(handler);
            }
            self.qrcode_scanner_bin.set_child(None::<&gtk::Widget>);
        }

        /// Reset this page.
        fn clean(&self) {
            self.generation.set(self.generation.get().wrapping_add(1));
            self.showing_code.set(false);
            self.check_code_sender.take();

            if let Some(handle) = self.abort_handle.take() {
                handle.abort();
            }

            self.drop_qrcode_scanner();

            self.stack.set_visible_child_name("scan");
        }
    }
}

glib::wrapper! {
    /// A page to log in by scanning a QR code displayed on a device that is
    /// already logged in, as defined in MSC4108.
    pub struct LoginQrCodePage(ObjectSubclass<imp::LoginQrCodePage>)
        @extends gtk::Widget, adw::NavigationPage,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LoginQrCodePage {
    /// The tag for this page.
    pub(super) const TAG: &str = "qr-code";

    pub fn new() -> Self {
        glib::Object::new()
    }
}

/// Parse the two-digit check code displayed by the other device.
fn parse_check_code(text: &str) -> Option<u8> {
    let text = text.trim();
    (text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// Get a user-facing error message for the given QR code login error.
///
/// `showing_code` is whether this device displayed the QR code.
fn login_error_message(error: &QRCodeLoginError, showing_code: bool) -> String {
    match error {
        QRCodeLoginError::OAuth(_) => {
            gettext("The homeserver does not support signing in with a QR code")
        }
        QRCodeLoginError::LoginFailure { .. } => {
            gettext("The sign-in was refused or cancelled on the other device")
        }
        QRCodeLoginError::NotFound if showing_code => {
            gettext("The QR code has expired, show a new one to try again")
        }
        QRCodeLoginError::NotFound => {
            gettext("The QR code has expired, generate a new one on the other device")
        }
        QRCodeLoginError::SecureChannel(SecureChannelError::InvalidCheckCode) => {
            gettext("The code did not match the one on your other device")
        }
        QRCodeLoginError::SecureChannel(_) => {
            gettext("Could not establish a secure connection to the other device")
        }
        _ => gettext("Could not sign in with QR code"),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_check_code;

    #[test]
    fn check_code_is_exactly_two_digits() {
        assert_eq!(parse_check_code("07"), Some(7));
        assert_eq!(parse_check_code(" 42 "), Some(42));
        for bad in ["", "7", "123", "4a", "+4", "-1", "١٢"] {
            assert_eq!(parse_check_code(bad), None, "{bad:?}");
        }
    }
}
