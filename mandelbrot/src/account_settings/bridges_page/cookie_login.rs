//! Cookie login through `WebKitGTK` (#2588): the user signs in on the
//! network's website, and the values the bridge asked for are taken from the
//! web view and passed to the bridge.
//!
//! Every login gets an ephemeral `NetworkSession`: nothing the website stores
//! is written to disk or shared with any other web view, and it is gone when
//! the login ends.
//!
//! What a step means (which values are acceptable, which are missing) is
//! decided in `mandelbrot_bridges::provisioning`. Nothing here logs a value, a
//! URL or what a script returned.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::{self, clone};
use mandelbrot_bridges::provisioning::{Cookie, CookieCollector, CookieSourceType, Cookies};
use regex::Regex;
use serde::Deserialize;
use tracing::{debug, warn};
use webkit6::{
    CookieManager, LoadEvent, NetworkSession, URIRequest, UserContentInjectedFrames, UserScript,
    UserScriptInjectionTime, WebView, javascriptcore, prelude::*,
};

use super::login_dialog::BridgeLoginDialog;
use crate::spawn;

/// How long a hidden step may take. The user sees only a spinner, so it must
/// end by itself.
const HIDDEN_TIMEOUT: Duration = Duration::from_mins(1);

/// How long a failed script waits before it fails the login: leaving the page
/// also makes its script fail, and that is no error.
const SCRIPT_ERROR_DELAY: Duration = Duration::from_millis(500);

/// The script that reports the bodies of the page's requests, for the
/// `request_body` source.
const REQUEST_BODY_JS: &str = include_str!("request_body.js");

/// The name of the message handler that `REQUEST_BODY_JS` posts to.
const REQUEST_BODY_HANDLER: &str = "mandelbrotRequestBody";

/// Maximum message length checked in JavaScript code units before copying it
/// to Rust. This accommodates a 64 KiB body JSON-escaped by the injected
/// script.
const MAX_REQUEST_BODY_MESSAGE_LENGTH: usize = 512 * 1024;

/// What `REQUEST_BODY_JS` posts. The page can post to the handler too, so none
/// of it is trusted.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RequestBodyMessage {
    Body {
        url: String,
        content_type: String,
        body: String,
    },
    UnsupportedUrlRegex,
}

/// One cookie login.
///
/// Kept alive by its one-second timer, which stops once the login is over;
/// every signal handler only holds a weak reference.
pub(crate) struct CookieLogin {
    dialog: glib::WeakRef<BridgeLoginDialog>,
    submit: Box<dyn Fn(BTreeMap<String, String>)>,
    params: Cookies,
    wait_for: Option<Regex>,
    collector: RefCell<CookieCollector>,
    /// The web view, until the login is over.
    web_view: RefCell<Option<WebView>>,
    /// The window showing the web view, unless the step is hidden.
    window: RefCell<Option<adw::Window>>,
    started: Instant,
    /// Counts the main-frame documents; 0 until the first one arrives.
    document: Cell<u64>,
    /// The document `extract_js` was last started in.
    script_document: Cell<u64>,
    /// Whether `extract_js` finished in the current document.
    script_done: Cell<bool>,
    /// The running `extract_js`. Its promise may stay pending for as long as
    /// the page is open.
    script_task: RefCell<Option<glib::JoinHandle<()>>>,
    /// The running look at the cookies and local storage, so that two never
    /// overlap.
    poll_task: RefCell<Option<glib::JoinHandle<()>>>,
    /// Whether the login is over: submitted, failed or closed.
    done: Cell<bool>,
}

impl CookieLogin {
    /// Run the login step `params`; on success, submit the values through
    /// `dialog`. Opens the sign-in window, unless the step is hidden.
    pub(crate) fn run(dialog: &BridgeLoginDialog, params: Cookies) {
        // Only an https page. The bridge's `extract_js` runs in whatever
        // opens here, and its result goes to the bridge: a `file:` URL would
        // hand it a file of the user's.
        let url = match params.sign_in_url() {
            Ok(url) => url,
            Err(error) => {
                warn!("The bridge sent a sign-in page that cannot be opened: {error}");
                dialog.fail(&gettext(
                    "The bridge sent a sign-in page that Mandelbrot cannot open",
                ));
                return;
            }
        };
        let wait_for = match params.wait_for_url() {
            Ok(wait_for) => wait_for,
            Err(error) => {
                warn!("The bridge sent an invalid wait_for_url_pattern: {error}");
                dialog.fail(&gettext(
                    "The bridge did not say correctly when the sign-in is finished",
                ));
                return;
            }
        };
        let collector = CookieCollector::new(&params);
        for field in collector.invalid_patterns() {
            warn!(field, "The bridge sent an invalid pattern for a field");
        }
        for field in params.fields_without_source() {
            warn!(
                field,
                "The bridge requires a field from a source that is not supported"
            );
        }

        let session = NetworkSession::new_ephemeral();
        let submit_dialog = dialog.downgrade();
        let (login, web_view) = Self::new(
            dialog.downgrade(),
            params,
            wait_for,
            collector,
            &session,
            move |values| {
                if let Some(dialog) = submit_dialog.upgrade() {
                    dialog.submit_cookies(values);
                }
            },
        );

        // Closing the dialog cancels the login.
        dialog.connect_closed(clone!(
            #[weak]
            login,
            move |_| {
                login.end();
            }
        ));

        if login.params.hidden {
            // WebKit loads pages and runs their scripts in a web view that is
            // not in any window, so holding on to it is enough. The page is
            // told that it is not visible.
            dialog.show_loading(&gettext("Signing in…"));
        } else {
            let window = sign_in_window(dialog, &web_view);
            window.connect_close_request(clone!(
                #[weak]
                login,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_| {
                    // Already closing.
                    login.window.take();
                    login.fail(&gettext("The sign-in window was closed before finishing"));
                    glib::Propagation::Proceed
                }
            ));
            login.window.replace(Some(window));
        }

        // Sites also store sign-in data without navigating (a script sets a
        // cookie or local storage), so look again every second.
        glib::timeout_add_seconds_local(
            1,
            clone!(
                #[strong]
                login,
                move || login.tick()
            ),
        );

        spawn!(clone!(
            #[weak]
            login,
            #[weak]
            web_view,
            async move {
                if let Some(manager) = session.cookie_manager() {
                    for cookie in &login.params.initial_cookies {
                        set_cookie(&manager, cookie).await;
                    }
                }
                if login.done.get() {
                    return;
                }
                web_view.load_uri(url.as_str());
                let window = login.window.borrow().clone();
                if let Some(window) = window {
                    window.present();
                }
            }
        ));
    }

    /// A login with its sign-in web view, set up and watched but with nothing
    /// loaded yet.
    fn new(
        dialog: glib::WeakRef<BridgeLoginDialog>,
        params: Cookies,
        wait_for: Option<Regex>,
        collector: CookieCollector,
        session: &NetworkSession,
        submit: impl Fn(BTreeMap<String, String>) + 'static,
    ) -> (Rc<Self>, WebView) {
        let web_view = web_view(session, &params);
        let login = Rc::new(Self {
            dialog,
            submit: Box::new(submit),
            wait_for,
            collector: RefCell::new(collector),
            web_view: RefCell::new(Some(web_view.clone())),
            window: RefCell::default(),
            started: Instant::now(),
            document: Cell::default(),
            script_document: Cell::default(),
            script_done: Cell::default(),
            script_task: RefCell::default(),
            poll_task: RefCell::default(),
            done: Cell::default(),
            params,
        });
        login.watch_web_view(&web_view);
        (login, web_view)
    }

    fn watch_web_view(self: &Rc<Self>, web_view: &WebView) {
        web_view.connect_load_changed(clone!(
            #[weak(rename_to = login)]
            self,
            move |_, event| match event {
                LoadEvent::Committed => login.document_changed(),
                LoadEvent::Finished => {
                    login.run_extract_script();
                    login.poll();
                }
                _ => {}
            }
        ));
        web_view.connect_uri_notify(clone!(
            #[weak(rename_to = login)]
            self,
            move |_| login.finish_if_complete()
        ));
        // Request headers and redirect targets are only seen while loading.
        web_view.connect_resource_load_started(clone!(
            #[weak(rename_to = login)]
            self,
            move |_, _, request| login.request_started(request)
        ));
        // Request bodies are only seen by a script in the page.
        if wants_request_body(&self.params)
            && let Some(manager) = web_view.user_content_manager()
        {
            manager.connect_script_message_received(
                Some(REQUEST_BODY_HANDLER),
                clone!(
                    #[weak(rename_to = login)]
                    self,
                    move |_, message| login.request_body_sent(message)
                ),
            );
            if !manager.register_script_message_handler(REQUEST_BODY_HANDLER, None) {
                warn!("Could not watch the request bodies of the sign-in page");
            }
        }
    }

    /// Take the fields that come from a request body.
    fn request_body_sent(&self, message: &javascriptcore::Value) {
        if self.done.get() || !message.is_string() {
            return;
        }
        let Some(message) = bounded_string(message, MAX_REQUEST_BODY_MESSAGE_LENGTH) else {
            return;
        };
        // Don't log the error: it may quote the message.
        let Ok(message) = serde_json::from_str::<RequestBodyMessage>(message.as_str()) else {
            return;
        };
        match message {
            RequestBodyMessage::Body {
                url,
                content_type,
                body,
            } => {
                self.collector.borrow_mut().accept_request_body(
                    &url,
                    &content_type,
                    body.as_bytes(),
                );
                self.finish_if_complete();
            }
            RequestBodyMessage::UnsupportedUrlRegex => self.fail(&gettext(
                "The bridge sent a URL pattern the sign-in page cannot use",
            )),
        }
    }

    /// The one-second timer.
    fn tick(self: &Rc<Self>) -> glib::ControlFlow {
        if self.done.get() {
            return glib::ControlFlow::Break;
        }
        if self.params.hidden && self.started.elapsed() >= HIDDEN_TIMEOUT {
            self.fail(&gettext("The network’s website did not answer in time"));
            return glib::ControlFlow::Break;
        }
        self.poll();
        glib::ControlFlow::Continue
    }

    /// The main frame shows a new document: whatever still runs belongs to
    /// the old one.
    fn document_changed(&self) {
        self.document.set(self.document.get() + 1);
        self.script_done.set(false);
        self.abort_tasks();
    }

    fn abort_tasks(&self) {
        for task in [self.script_task.take(), self.poll_task.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }

    /// Start `extract_js`, once per document. It runs as its own task, so a
    /// promise that stays pending holds up nothing else.
    fn run_extract_script(self: &Rc<Self>) {
        let document = self.document.get();
        if self.done.get() || self.script_document.replace(document) == document {
            return;
        }
        let Some(js) = self.params.extract_script() else {
            return;
        };
        let Some(web_view) = self.web_view.borrow().clone() else {
            return;
        };
        let body = format!("return JSON.stringify(await ({js}));");
        let task = spawn!(clone!(
            #[weak(rename_to = login)]
            self,
            async move {
                let result = web_view
                    .call_async_javascript_function_future(&body, None, None, None)
                    .await;
                if login.done.get() || login.document.get() != document {
                    return;
                }
                if let Ok(value) = result {
                    // Not a string when the script returned nothing.
                    if value.is_string()
                        && !login
                            .collector
                            .borrow_mut()
                            .accept_script_result(&value.to_str())
                    {
                        warn!("The bridge's extract script did not return an object");
                    }
                    login.script_done.set(true);
                    // This task is over; don't let the end of the login abort
                    // it while it runs.
                    login.script_task.take();
                    login.finish_if_complete();
                    return;
                }

                // Don't log the error: it has the text of whatever the script
                // threw.
                warn!("The bridge's extract script failed");
                if !login.params.js_required {
                    return;
                }
                // A new document aborts this task while it waits.
                glib::timeout_future(SCRIPT_ERROR_DELAY).await;
                if web_view.is_loading() {
                    return;
                }
                login.script_task.take();
                login.fail(&gettext(
                    "The bridge’s script did not work on the network’s website",
                ));
            }
        ));
        self.script_task.replace(Some(task));
    }

    /// Look at the cookies and local storage, unless that is still going on.
    fn poll(self: &Rc<Self>) {
        // Before the first document there is nothing but the initial cookies.
        if self.done.get() || self.document.get() == 0 || self.poll_task.borrow().is_some() {
            return;
        }
        let Some(web_view) = self.web_view.borrow().clone() else {
            return;
        };
        let task = spawn!(clone!(
            #[weak(rename_to = login)]
            self,
            async move {
                login.collect_stored(&web_view).await;
                login.poll_task.take();
                login.finish_if_complete();
            }
        ));
        self.poll_task.replace(Some(task));
    }

    /// Fill in the missing fields from the cookie jar and local storage.
    async fn collect_stored(&self, web_view: &WebView) {
        let mut cookies = match cookie_manager(web_view) {
            Some(manager) => manager.all_cookies_future().await.unwrap_or_default(),
            None => Vec::new(),
        };
        // (name, domain, value) of every cookie; soup's getters take `&mut self`.
        let cookies: Vec<(String, String, String)> = cookies
            .iter_mut()
            .map(|c| {
                (
                    c.name().map(|v| v.to_string()).unwrap_or_default(),
                    c.domain().map(|v| v.to_string()).unwrap_or_default(),
                    c.value().map(|v| v.to_string()).unwrap_or_default(),
                )
            })
            .collect();

        for field in &self.params.fields {
            if self.collector.borrow().found().contains_key(&field.id) {
                continue;
            }
            for source in &field.sources {
                let accepted = match source.kind {
                    CookieSourceType::Cookie => cookies
                        .iter()
                        .filter(|(name, domain, _)| {
                            *name == source.name
                                && source.cookie_domain.as_deref().is_none_or(|d| {
                                    let d = d.trim_start_matches('.');
                                    let cd = domain.trim_start_matches('.');
                                    cd == d || cd.ends_with(&format!(".{d}"))
                                })
                        })
                        .any(|(_, _, value)| self.accept(&field.id, value)),
                    CookieSourceType::LocalStorage => {
                        let script = format!(
                            "localStorage.getItem({})",
                            serde_json::to_string(&source.name).unwrap_or_default()
                        );
                        web_view
                            .evaluate_javascript_future(&script, None, None)
                            .await
                            .ok()
                            .filter(|v| !v.is_null() && !v.is_undefined())
                            .is_some_and(|v| self.accept(&field.id, &v.to_str()))
                    }
                    // Headers and redirects are seen while pages load, in
                    // `request_started`, request bodies in
                    // `request_body_sent`, and only `extract_js` returns
                    // special values.
                    CookieSourceType::RequestHeader
                    | CookieSourceType::RedirectUrl
                    | CookieSourceType::Special
                    | CookieSourceType::RequestBody
                    | CookieSourceType::Other(_) => false,
                };
                if accepted {
                    break;
                }
            }
        }
    }

    /// Take the fields that come from request headers and redirect targets.
    fn request_started(self: &Rc<Self>, request: &URIRequest) {
        if self.done.get() {
            return;
        }
        let Some(uri) = request.uri() else {
            return;
        };
        let sources = self.collector.borrow().request_sources(&uri);
        for (field, source) in sources {
            if source.kind == CookieSourceType::RedirectUrl {
                self.accept(&field, &uri);
                continue;
            }
            let header = request
                .http_headers()
                .and_then(|headers| headers.one(&source.name));
            if let Some(value) = header {
                self.accept(&field, &value);
            } else if source.name.eq_ignore_ascii_case("cookie") {
                self.accept_cookie_header(field, uri.to_string());
            }
        }
        self.finish_if_complete();
    }

    /// `WebKit` adds the `Cookie` header in its network process, after the
    /// request is announced here, so build it from this login's own cookies.
    fn accept_cookie_header(self: &Rc<Self>, field: String, uri: String) {
        let Some(manager) = self.web_view.borrow().as_ref().and_then(cookie_manager) else {
            return;
        };
        spawn!(clone!(
            #[weak(rename_to = login)]
            self,
            async move {
                let mut cookies = manager.cookies_future(&uri).await.unwrap_or_default();
                if login.done.get() {
                    return;
                }
                let header = cookies
                    .iter_mut()
                    .map(|c| {
                        format!(
                            "{}={}",
                            c.name().unwrap_or_default(),
                            c.value().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                login.accept(&field, &header);
                login.finish_if_complete();
            }
        ));
    }

    fn accept(&self, field: &str, value: &str) -> bool {
        self.collector.borrow_mut().accept(field, value)
    }

    /// Submit the values once they are all there and the page is where the
    /// bridge wants it.
    fn finish_if_complete(&self) {
        // Without required fields, only the script can say what to submit.
        let needs_script = self.params.extract_script().is_some()
            && !self.params.fields.iter().any(|field| field.required);
        if self.done.get()
            || !self.collector.borrow().has_required()
            || (needs_script && !self.script_done.get())
        {
            return;
        }
        let uri = self.web_view.borrow().as_ref().and_then(WebView::uri);
        let url_ok = self
            .wait_for
            .as_ref()
            .is_none_or(|re| uri.is_some_and(|uri| re.is_match(&uri)));
        if !url_ok || !self.end() {
            return;
        }
        let values = self.collector.borrow().found().clone();
        debug!(fields = values.len(), "Cookie login collected its fields");
        (self.submit)(values);
    }

    /// End the login with an error, unless it is over already.
    fn fail(&self, message: &str) {
        if self.end()
            && let Some(dialog) = self.dialog.upgrade()
        {
            dialog.fail(message);
        }
    }

    /// End the login: close the window and let go of the web view, and with it
    /// the session. Returns whether it was still going on.
    fn end(&self) -> bool {
        if self.done.replace(true) {
            return false;
        }
        self.abort_tasks();
        if let Some(web_view) = self.web_view.take() {
            // Calls into the page keep the web view alive until they return,
            // which a pending promise never does.
            web_view.terminate_web_process();
        }
        if let Some(window) = self.window.take() {
            window.close();
        }
        true
    }
}

/// Get a bounded JavaScript string without first copying its contents to Rust.
///
/// The `length` property is UTF-16 code units, so a string that passes the
/// bound can allocate at most three UTF-8 bytes per unit when converted.
fn bounded_string(value: &javascriptcore::Value, max_length: usize) -> Option<glib::GString> {
    let length = value.object_get_property("length")?;
    if !length.is_number() || length.to_double() > max_length as f64 {
        return None;
    }
    Some(value.to_str())
}

/// The web view for a login, set up as the bridge asked.
fn web_view(session: &NetworkSession, params: &Cookies) -> WebView {
    let web_view = WebView::builder().network_session(session).build();
    if let Some(settings) = WebViewExt::settings(&web_view) {
        if let Some(ua) = params.web_view_user_agent() {
            settings.set_user_agent(Some(ua));
        }
        settings.set_enable_developer_extras(false);
    }
    if let Some(manager) = web_view.user_content_manager() {
        // Before `init_js`, so that it wraps the page's own functions.
        let request_body = request_body_script(params);
        let init_js = params.init_js.as_deref().filter(|js| !js.is_empty());
        for js in request_body.as_deref().into_iter().chain(init_js) {
            manager.add_script(&UserScript::new(
                js,
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::Start,
                &[],
                &[],
            ));
        }
    }
    web_view
}

/// Build the page script with only the body sources this step requested.
fn request_body_script(params: &Cookies) -> Option<String> {
    let sources: Vec<_> = params
        .fields
        .iter()
        .flat_map(|field| &field.sources)
        .filter(|source| source.kind == CookieSourceType::RequestBody)
        .filter(|source| {
            source
                .request_url_regex
                .as_deref()
                .is_none_or(|pattern| Regex::new(pattern).is_ok())
        })
        .map(|source| {
            serde_json::json!({
                "url": source.request_url_regex,
                "name": source.name,
            })
        })
        .collect();
    if sources.is_empty() {
        return None;
    }

    let sources = serde_json::to_string(&sources)
        .expect("serializing request-body source configuration cannot fail");
    Some(format!("({REQUEST_BODY_JS})({sources});"))
}

/// Whether any field can come from a request body.
fn wants_request_body(params: &Cookies) -> bool {
    params
        .fields
        .iter()
        .flat_map(|field| &field.sources)
        .any(|source| source.kind == CookieSourceType::RequestBody)
}

/// The cookies of the web view's own, ephemeral session.
fn cookie_manager(web_view: &WebView) -> Option<CookieManager> {
    web_view.network_session()?.cookie_manager()
}

/// The window around the sign-in web view, showing the site's host.
fn sign_in_window(dialog: &BridgeLoginDialog, web_view: &WebView) -> adw::Window {
    let window = adw::Window::builder()
        .title(gettext("Sign In"))
        .default_width(480)
        .default_height(720)
        .modal(true)
        .build();
    if let Some(parent) = dialog.root().and_downcast::<gtk::Window>() {
        window.set_transient_for(Some(&parent));
    }
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let title = adw::WindowTitle::new(&gettext("Sign In"), "");
    header.set_title_widget(Some(&title));
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(web_view));
    window.set_content(Some(&toolbar));

    web_view.connect_uri_notify(clone!(
        #[weak]
        title,
        move |view| {
            // Show the host so the user can see which site they sign in to.
            let host = view
                .uri()
                .and_then(|uri| glib::Uri::parse(&uri, glib::UriFlags::NONE).ok())
                .and_then(|uri| uri.host())
                .map(|h| h.to_string())
                .unwrap_or_default();
            title.set_subtitle(&host);
        }
    ));
    window
}

async fn set_cookie(manager: &CookieManager, cookie: &Cookie) {
    let path = cookie
        .path
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or("/");
    let mut soup_cookie = soup::Cookie::new(&cookie.name, &cookie.value, &cookie.domain, path, -1);
    soup_cookie.set_secure(cookie.is_secure());
    soup_cookie.set_http_only(cookie.http_only);
    if let Err(error) = manager.add_cookie_future(&soup_cookie).await {
        warn!("Could not set initial cookie: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use serde_json::json;

    use super::*;

    /// A sign-in page that sends a form with `XMLHttpRequest`, a request to a
    /// URL that no source asks about, and then JSON with `fetch`.
    const FIXTURE: &str = r#"<!DOCTYPE html><script>
        window.webkit.messageHandlers.mandelbrotRequestBody.postMessage(JSON.stringify({
            url: "https://signin.example/api/" + "x".repeat(16 * 1024),
            contentType: "application/json",
            body: JSON.stringify({token: "wrong"}),
            extra: "x".repeat(1024 * 1024),
        }));
        window.webkit.messageHandlers.mandelbrotRequestBody.postMessage(JSON.stringify({
            url: "https://signin.example/api/login",
            contentType: "application/json",
            body: JSON.stringify({token: "wrong"}) + " ".repeat(128 * 1024),
        }));
        const form = new XMLHttpRequest();
        form.open("POST", "/api/form");
        form.setRequestHeader("Content-Type", "application/x-www-form-urlencoded");
        form.send("user=ann&device=d%201");
        fetch("/other", {
            method: "POST",
            headers: {"Content-Type": "application/json"},
            body: JSON.stringify({token: "wrong", other: "wrong"}),
        }).catch(() => {});
        fetch("/api/login", {
            method: "POST",
            headers: {"Content-Type": "application/json"},
            body: JSON.stringify({token: "secret", password: "not-requested"}),
        }).catch(() => {});
    </script>"#;

    /// What the child test prints once all its assertions have passed.
    const LOGIN_COMPLETED: &str = "request_body login completed";

    const RUN_WEBKIT_TEST: &str = "MANDELBROT_REQUEST_BODY_WEBKIT_TEST";

    /// Runs [`request_body_login_in_web_view`] in a process of its own.
    ///
    /// The test starts a `WebKit` web view, and in CI the test binary aborted
    /// at exit after all its tests had passed, most likely because of that
    /// web view. So only the marker decides: an abort after it is
    /// tolerated.
    #[test]
    fn request_body_fields_complete_a_login() {
        // The test harness names tests without the crate.
        let (_, module) = module_path!()
            .split_once("::")
            .expect("a module inside the crate");
        let output = Command::new(std::env::current_exe().expect("path of the test binary"))
            .arg(format!("{module}::request_body_login_in_web_view"))
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .env(RUN_WEBKIT_TEST, "1")
            .output()
            .expect("the child process starts");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(LOGIN_COMPLETED),
            "the child test did not pass: {}\nstdout:\n{stdout}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
        );
    }

    #[test]
    fn request_body_login_in_web_view() {
        if std::env::var_os(RUN_WEBKIT_TEST).is_none() {
            return;
        }
        gtk::init().expect("GTK starts in the WebKit test child process");

        let field = |id: &str, required: bool| {
            json!({"id": id, "required": required, "sources": [{
                "type": "request_body",
                "name": id,
                "request_url_regex": "^https://signin\\.example/api/",
            }]})
        };
        let params: Cookies = serde_json::from_value(json!({
            "url": "https://signin.example/",
            "fields": [
                field("token", true),
                field("user", false),
                field("device", false),
                field("other", false),
            ],
        }))
        .expect("valid fixture step");
        let collector = CookieCollector::new(&params);
        let session = NetworkSession::new_ephemeral();
        let submitted = Rc::new(RefCell::new(None));
        let submit_result = submitted.clone();
        let (login, web_view) = CookieLogin::new(
            glib::WeakRef::new(),
            params,
            None,
            collector,
            &session,
            move |values| *submit_result.borrow_mut() = Some(values),
        );
        web_view.load_html(FIXTURE, Some("https://signin.example/"));

        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(60);
        // Wakes the loop, so that the deadline is looked at.
        let wake =
            glib::timeout_add_local(Duration::from_millis(100), || glib::ControlFlow::Continue);
        while !login.done.get() && Instant::now() < deadline {
            context.iteration(true);
        }
        wake.remove();

        assert!(login.done.get(), "the login did not finish in time");
        let submitted = submitted
            .borrow()
            .clone()
            .expect("the collected values were submitted");
        let expected = [("device", "d 1"), ("token", "secret"), ("user", "ann")];
        assert_eq!(
            submitted,
            expected
                .map(|(id, value)| (id.to_owned(), value.to_owned()))
                .into()
        );
        println!("{LOGIN_COMPLETED}");
    }

    #[test]
    fn request_body_script_safely_serializes_requested_sources() {
        let regex = r#"^https://signin\.example/"\\</script>$"#;
        let js_invalid_regex = r"(?i)^https://signin\.example/api/";
        assert!(Regex::new(js_invalid_regex).is_ok());
        let params: Cookies = serde_json::from_value(json!({
            "url": "https://signin.example/",
            "fields": [
                {"id": "token", "sources": [{
                    "type": "request_body", "name": "token",
                    "request_url_regex": regex,
                }]},
                {"id": "case_insensitive", "sources": [{
                    "type": "request_body", "name": "case_insensitive",
                    "request_url_regex": js_invalid_regex,
                }]},
                {"id": "invalid", "sources": [{
                    "type": "request_body", "name": "ignored",
                    "request_url_regex": "[",
                }]},
            ],
        }))
        .expect("valid fixture step");

        let script = request_body_script(&params).expect("a valid source is included");
        let start = 1 + REQUEST_BODY_JS.len();
        let (prefix, argument) = script.split_at(start);
        assert_eq!(prefix, format!("({REQUEST_BODY_JS}"));
        let argument = argument
            .strip_prefix(")(")
            .and_then(|argument| argument.strip_suffix(");"))
            .expect("the JSON is passed as one function argument");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(argument).expect("valid JSON argument"),
            json!([
                {"url": regex, "name": "token"},
                {"url": js_invalid_regex, "name": "case_insensitive"},
            ]),
        );
    }
}
