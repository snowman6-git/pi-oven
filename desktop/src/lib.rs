// pi-oven desktop: a window onto a pi-oven server. The page itself is served by the server (so the app never goes stale
// and there is no cross-origin traffic); this shell only remembers which server, and offers a small launcher page to
// choose one. The server's pages are given no access to the app (see capabilities/default.json: the launcher only).

mod config;
#[cfg(target_os = "linux")]
mod linux_env;
mod nav;

use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
#[cfg(desktop)]
use tauri::webview::NewWindowResponse;

use config::{given_server, merge_saved_fragment, parse_server, save_server, saved_server};
use nav::BACK_SCRIPT;
#[cfg(desktop)]
use nav::{extract_external_url, is_external_scheme};
#[cfg(mobile)]
use nav::{
    classify_mobile_nav, is_https_upgrade, is_launcher_url, launcher_back_url,
    upgrade_server_to_https, MobileNavAction,
};

/// A phone starts by connecting to the saved server by itself (the launcher is what you get back with the back button).
#[tauri::command]
fn auto_connect() -> bool {
    cfg!(mobile)
}

#[tauri::command]
fn get_server(app: AppHandle) -> Option<String> {
    given_server().or_else(|| saved_server(&app))
}

/// Windows open at 1280x720 (16:9) and can be resized. There is no menu bar: it made the web view miss its size on some
/// Linux desktops (blank until a resize, clipped on resize), and what it offered lives elsewhere now.
#[cfg(desktop)]
const DEFAULT_SIZE: (f64, f64) = (1280.0, 720.0);

/// The server the phone's one window goes to (kept here so the navigation handler never reads a file for it).
#[cfg(mobile)]
static PHONE_SERVER: std::sync::Mutex<Option<Url>> = std::sync::Mutex::new(None);
/// The platform launcher URL captured on first load (`http(s)://tauri.localhost/...` or `tauri://localhost/...`),
/// so `pi-oven-launcher://back` always navigates back to the exact bundled launcher origin.
#[cfg(mobile)]
static LAUNCHER_URL: std::sync::Mutex<Option<Url>> = std::sync::Mutex::new(None);

/// The window onto the server. Its page is the server's, so it is given no access to the app.
fn show_server(app: &AppHandle, url: Url) -> tauri::Result<()> {
    // A phone has one window: the launcher itself goes to the server.
    #[cfg(mobile)]
    if let Some(w) = app.get_webview_window("launcher") {
        return w.navigate(url);
    }
    if let Some(w) = app.get_webview_window("main") {
        w.navigate(url)?;
        return w.set_focus();
    }
    let b = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("pi-oven")
        .initialization_script(BACK_SCRIPT);
    #[cfg(desktop)]
    let handle = app.clone();
    #[cfg(desktop)]
    let b = b
        .on_navigation(move |u| {
            if u.scheme() == "pi-oven-launcher" {
                // Open the launcher first so that closing this window never leaves the app without one.
                if show_launcher(&handle).is_ok() {
                    if let Some(w) = handle.get_webview_window("main") {
                        let _ = w.close();
                    }
                }
                return false;
            }
            if u.scheme() == "pi-oven-external" {
                if let Some(target) = extract_external_url(u) {
                    let _ = open::that_detached(target);
                }
                return false;
            }
            if matches!(u.scheme(), "mailto" | "tel") {
                let _ = open::that_detached(u.as_str());
                return false;
            }
            matches!(u.scheme(), "http" | "https" | "about" | "blob" | "data")
        })
        .inner_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1)
        .min_inner_size(640.0, 360.0)
        .center()
        // The server's page opens links with window.open (Pin tab addresses, for one): those go to the system browser.
        .on_new_window(|url, _| {
            if is_external_scheme(url.scheme()) {
                let _ = open::that_detached(url.as_str());
            }
            NewWindowResponse::Deny
        });
    let w = b.build()?;
    // Ask for the keyboard explicitly: a window opened by the app itself does not always get it from the desktop.
    #[cfg(desktop)]
    let _ = w.set_focus();
    let _ = &w;
    Ok(())
}

/// The window for choosing a server.
fn show_launcher(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("launcher") {
        return w.set_focus();
    }
    let b = WebviewWindowBuilder::new(app, "launcher", WebviewUrl::App("index.html".into())).title("pi-oven");
    // A phone's one window goes on to the server, and a WebView there cannot open a second window: the server's page
    // routes clicked links and window.open via `pi-oven-external://open?u=...` (window.__piOvenPhone), and returning to
    // the launcher via `pi-oven-launcher://back`.
    //
    // The handler runs on the WebView's UI thread, for every navigation including this page's own first load: it must
    // not call anything that needs that thread back (the path API, a plugin). Reading the saved server there did, and
    // the launcher never loaded (a white screen). So: classify purely from in-memory state, and dispatch external
    // opens or launcher navigations from another thread.
    #[cfg(mobile)]
    let b = {
        *PHONE_SERVER.lock().unwrap_or_else(|e| e.into_inner()) = saved_server(app).and_then(|v| parse_server(&v).ok());
        let handle = app.clone();
        b.initialization_script(BACK_SCRIPT).on_navigation(move |u| {
            if is_launcher_url(u) {
                let mut slot = LAUNCHER_URL.lock().unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    let mut clean = u.clone();
                    clean.set_query(None);
                    clean.set_fragment(None);
                    *slot = Some(clean);
                }
            }
            let server = PHONE_SERVER.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(ref s) = server {
                if is_https_upgrade(u, s) {
                    let upgraded = upgrade_server_to_https(s);
                    *PHONE_SERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(upgraded.clone());
                    let handle = handle.clone();
                    std::thread::spawn(move || save_server(&handle, &upgraded));
                    return true;
                }
            }
            match classify_mobile_nav(u, server.as_ref()) {
                MobileNavAction::Allow => true,
                MobileNavAction::Deny => false,
                MobileNavAction::BackToLauncher => {
                    let base = LAUNCHER_URL.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let target = launcher_back_url(base.as_ref());
                    let handle = handle.clone();
                    std::thread::spawn(move || {
                        if let Some(w) = handle.get_webview_window("launcher") {
                            let _ = w.navigate(target);
                        }
                    });
                    false
                }
                MobileNavAction::OpenExternal(url) => {
                    let handle = handle.clone();
                    std::thread::spawn(move || {
                        use tauri_plugin_opener::OpenerExt;
                        let _ = handle.opener().open_url(url, None::<&str>);
                    });
                    false
                }
            }
        })
    };
    #[cfg(desktop)]
    let b = b.inner_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1).min_inner_size(480.0, 360.0).center();
    let w = b.build()?;
    #[cfg(desktop)]
    let _ = w.set_focus();
    let _ = &w;
    Ok(())
}

/// Remember the server (the file may hold a token, so only its owner can read it) and open it.
#[tauri::command]
fn connect(app: AppHandle, window: WebviewWindow, url: String) -> Result<(), String> {
    let mut parsed = parse_server(&url)?;
    merge_saved_fragment(&app, &mut parsed);
    save_server(&app, &parsed);
    #[cfg(mobile)]
    {
        *PHONE_SERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(parsed.clone());
    }
    show_server(&app, parsed).map_err(|e| e.to_string())?;
    #[cfg(desktop)]
    if window.label() == "launcher" {
        let _ = window.close();
    }
    #[cfg(mobile)]
    let _ = window;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    linux_env::apply();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![get_server, connect, auto_connect])
        .setup(|app| {
            let h = app.handle();

            #[cfg(desktop)]
            match given_server().or_else(|| saved_server(h)).and_then(|v| parse_server(&v).ok()) {
                Some(u) => show_server(h, u)?,
                None => show_launcher(h)?,
            }
            // A phone has no menu to come back to the launcher with, so it always starts there (the saved address is filled in).
            #[cfg(mobile)]
            show_launcher(h)?;
            Ok(())
        });

    builder
        .run(tauri::generate_context!())
        .expect("pi-oven desktop failed to start");
}
