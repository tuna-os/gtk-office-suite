//! Cookie login through `WebKitGTK` (#2588): the user signs in on the
//! network's website, and the values the bridge asked for are taken from the
//! web view and passed to the bridge.
//!
//! Every login gets an ephemeral `NetworkSession`: nothing the website stores
//! is written to disk or shared with any other web view, and it is gone when
//! the window closes.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib::{self, clone};
use mandelbrot_bridges::provisioning::{CookieField, CookieSourceType, Cookies};
use regex::Regex;
use tracing::{debug, warn};
use webkit6::{CookieManager, NetworkSession, WebView, prelude::*};

use super::login_dialog::BridgeLoginDialog;
use crate::spawn;

/// What the window has found so far, by field ID.
type Found = Rc<RefCell<BTreeMap<String, String>>>;

/// A window running one cookie login.
pub(crate) struct CookieLoginWindow;

impl CookieLoginWindow {
    /// Open the sign-in window for `params`; on success, submit the values
    /// through `dialog`.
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

        let session = NetworkSession::new_ephemeral();
        let web_view = WebView::builder().network_session(&session).build();
        if let Some(settings) = WebViewExt::settings(&web_view) {
            if let Some(ua) = params.user_agent.as_deref() {
                settings.set_user_agent(Some(ua));
            }
            settings.set_enable_developer_extras(false);
        }

        let window = sign_in_window(dialog, &web_view);

        let found: Found = Rc::default();
        let done = Rc::new(std::cell::Cell::new(false));
        watch_requests(&web_view, &params, &found);

        let check = completion_check(dialog, &window, &web_view, &params, &found, &done);

        web_view.connect_load_changed(clone!(
            #[strong]
            check,
            move |_, event| {
                if event == webkit6::LoadEvent::Finished {
                    check();
                }
            }
        ));
        web_view.connect_uri_notify(clone!(
            #[strong]
            check,
            move |_| check()
        ));

        window.connect_close_request(clone!(
            #[weak]
            dialog,
            #[strong]
            done,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                if !done.get() {
                    dialog.fail(&gettext("The sign-in window was closed before finishing"));
                }
                glib::Propagation::Proceed
            }
        ));

        let cookie_manager = session.cookie_manager();
        spawn!(clone!(
            #[weak]
            web_view,
            #[weak]
            window,
            #[strong]
            check,
            #[strong]
            done,
            async move {
                if let Some(manager) = cookie_manager {
                    for cookie in &params.initial_cookies {
                        set_cookie(&manager, cookie).await;
                    }
                }
                web_view.load_uri(url.as_str());
                window.present();
                // Sites also store sign-in data without navigating (a script sets
                // a cookie or local storage), so look again every second while the
                // window is open.
                glib::timeout_add_seconds_local(
                    1,
                    clone!(
                        #[weak]
                        window,
                        #[strong]
                        check,
                        #[strong]
                        done,
                        #[upgrade_or]
                        glib::ControlFlow::Break,
                        move || {
                            if done.get() || !window.is_visible() {
                                return glib::ControlFlow::Break;
                            }
                            check();
                            glib::ControlFlow::Continue
                        }
                    ),
                );
            }
        ));
    }
}

/// A callback that collects the fields so far and, once they are all there
/// (and the page is where the bridge wants it), closes the window and
/// submits them.
fn completion_check(
    dialog: &BridgeLoginDialog,
    window: &adw::Window,
    web_view: &WebView,
    params: &Cookies,
    found: &Found,
    done: &Rc<std::cell::Cell<bool>>,
) -> Rc<dyn Fn()> {
    let params = params.clone();
    let found = found.clone();
    let done = done.clone();
    let wait_for = params
        .wait_for_url_pattern
        .as_deref()
        .and_then(|p| Regex::new(p).ok());
    Rc::new(clone!(
        #[weak]
        dialog,
        #[weak]
        window,
        #[weak]
        web_view,
        #[strong]
        found,
        #[strong]
        done,
        #[strong]
        params,
        move || {
            spawn!(clone!(
                #[weak]
                dialog,
                #[weak]
                window,
                #[weak]
                web_view,
                #[strong]
                found,
                #[strong]
                done,
                #[strong]
                params,
                #[strong]
                wait_for,
                async move {
                    if done.get() {
                        return;
                    }
                    collect(&web_view, &params, &found).await;
                    let url_ok = wait_for
                        .as_ref()
                        .is_none_or(|re| web_view.uri().is_some_and(|uri| re.is_match(&uri)));
                    if url_ok && has_required(&params.fields, &found.borrow()) {
                        done.set(true);
                        let values = found.borrow().clone();
                        debug!(fields = values.len(), "Cookie login collected its fields");
                        window.close();
                        dialog.submit_cookies(values);
                    }
                }
            ));
        }
    ))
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

/// Collect the fields that come from request headers and redirect targets,
/// which are only seen while pages load.
fn watch_requests(web_view: &WebView, params: &Cookies, found: &Found) {
    let found = found.clone();
    // Request headers and redirect targets are only seen while loading.
    let header_sources: Vec<(String, String, Option<Regex>)> = params
        .fields
        .iter()
        .flat_map(|field| {
            field
                .sources
                .iter()
                .filter(|source| {
                    matches!(
                        source.kind,
                        CookieSourceType::RequestHeader | CookieSourceType::RedirectUrl
                    )
                })
                .map(|source| {
                    (
                        field.id.clone(),
                        if source.kind == CookieSourceType::RedirectUrl {
                            String::new()
                        } else {
                            source.name.clone()
                        },
                        source
                            .request_url_regex
                            .as_deref()
                            .and_then(|r| Regex::new(r).ok()),
                    )
                })
        })
        .collect();
    web_view.connect_resource_load_started(clone!(
        #[strong]
        found,
        move |_, _resource, request| {
            let Some(uri) = request.uri() else {
                return;
            };
            for (field_id, header, url_regex) in &header_sources {
                if url_regex.as_ref().is_some_and(|r| !r.is_match(&uri)) {
                    continue;
                }
                let value = if header.is_empty() {
                    Some(uri.to_string())
                } else {
                    request
                        .http_headers()
                        .and_then(|headers| headers.one(header))
                        .map(|v| v.to_string())
                };
                if let Some(value) = value.filter(|v| !v.is_empty()) {
                    found.borrow_mut().insert(field_id.clone(), value);
                }
            }
        }
    ));
}

async fn set_cookie(manager: &CookieManager, cookie: &mandelbrot_bridges::provisioning::Cookie) {
    let path = cookie
        .path
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or("/");
    let mut soup_cookie = soup::Cookie::new(&cookie.name, &cookie.value, &cookie.domain, path, -1);
    soup_cookie.set_secure(true);
    if let Err(error) = manager.add_cookie_future(&soup_cookie).await {
        warn!("Could not set initial cookie: {error}");
    }
}

/// Fill `found` from the cookie jar, local storage and `extract_js`.
async fn collect(web_view: &WebView, params: &Cookies, found: &Found) {
    let session = web_view.network_session();
    let mut cookies = match session.as_ref().and_then(NetworkSession::cookie_manager) {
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

    for field in &params.fields {
        if found.borrow().contains_key(&field.id) {
            continue;
        }
        for source in &field.sources {
            let value = match source.kind {
                CookieSourceType::Cookie => cookies
                    .iter()
                    .find(|(name, domain, _)| {
                        *name == source.name
                            && source.cookie_domain.as_deref().is_none_or(|d| {
                                let d = d.trim_start_matches('.');
                                let cd = domain.trim_start_matches('.');
                                cd == d || cd.ends_with(&format!(".{d}"))
                            })
                    })
                    .map(|(_, _, value)| value.clone()),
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
                        .map(|v| v.to_str().to_string())
                }
                _ => None,
            };
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                if field
                    .pattern
                    .as_deref()
                    .and_then(|p| Regex::new(p).ok())
                    .is_some_and(|re| !re.is_match(&value))
                {
                    continue;
                }
                found.borrow_mut().insert(field.id.clone(), value);
                break;
            }
        }
    }

    if let Some(js) = params.extract_js.as_deref().filter(|js| !js.is_empty()) {
        let body = format!("return JSON.stringify(await ({js}));");
        match web_view
            .call_async_javascript_function_future(&body, None, None, None)
            .await
        {
            Ok(value) if value.is_string() => {
                let json = value.to_str().to_string();
                if let Ok(map) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&json)
                {
                    let mut found = found.borrow_mut();
                    for (key, value) in map {
                        let value = match value {
                            serde_json::Value::String(s) => s,
                            serde_json::Value::Null => continue,
                            other => other.to_string(),
                        };
                        if !value.is_empty() {
                            found.insert(key, value);
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(error) => debug!("Cookie login extract script failed: {error}"),
        }
    }
}

fn has_required(fields: &[CookieField], found: &BTreeMap<String, String>) -> bool {
    fields
        .iter()
        .filter(|f| f.required)
        .all(|f| found.contains_key(&f.id))
}
