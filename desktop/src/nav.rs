//! WebView navigation classification, launcher return URLs, and external link extraction.

use tauri::Url;

/// Gives the server's page a way back to the launcher without any access to the app: it only sets a function on `window`.
/// Both desktop and mobile navigate to `pi-oven-launcher://back`, intercepted in `on_navigation` so history depth on the
/// server page can never break returning to the launcher.
#[cfg(desktop)]
pub const BACK_SCRIPT: &str = "window.__piOvenBack = () => { location.href = 'pi-oven-launcher://back'; };";
#[cfg(mobile)]
pub const BACK_SCRIPT: &str =
    "window.__piOvenBack = () => { location.href = 'pi-oven-launcher://back'; }; window.__piOvenPhone = true;";

pub fn is_external_scheme(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "mailto" | "tel")
}

/// Extract and validate the target URL carried by `pi-oven-external://open?u=<encoded>`.
pub fn extract_external_url(u: &Url) -> Option<String> {
    if u.scheme() != "pi-oven-external" {
        return None;
    }
    let raw = u.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned())?;
    let parsed = Url::parse(raw.trim()).ok()?;
    if !is_external_scheme(parsed.scheme()) {
        return None;
    }
    if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_none() {
        return None;
    }
    Some(parsed.to_string())
}

#[cfg(any(mobile, test))]
pub fn is_launcher_url(u: &Url) -> bool {
    u.scheme() == "tauri"
        || (matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some_and(|h| h == "tauri.localhost" || h.ends_with(".tauri.localhost")))
}

#[cfg(any(mobile, test))]
pub fn launcher_back_url(base: Option<&Url>) -> Url {
    let mut url = base
        .cloned()
        .unwrap_or_else(|| Url::parse("http://tauri.localhost/").expect("valid static launcher URL"));
    url.set_query(Some("manual=1"));
    url.set_fragment(None);
    url
}

#[cfg(any(mobile, test))]
#[derive(Debug, PartialEq, Eq)]
pub enum MobileNavAction {
    Allow,
    BackToLauncher,
    OpenExternal(String),
    Deny,
}

pub fn is_https_upgrade(u: &Url, server: &Url) -> bool {
    if server.scheme() != "http" || u.scheme() != "https" {
        return false;
    }
    if server.host() != u.host() {
        return false;
    }
    let default_upgrade =
        server.port_or_known_default() == Some(80) && u.port_or_known_default() == Some(443);
    default_upgrade || server.port() == u.port()
}

#[cfg(any(mobile, test))]
pub fn upgrade_server_to_https(server: &Url) -> Url {
    let mut upgraded = server.clone();
    if upgraded.scheme() == "http" {
        let _ = upgraded.set_scheme("https");
        if upgraded.port() == Some(80) {
            let _ = upgraded.set_port(None);
        }
    }
    upgraded
}

pub fn is_same_server(u: &Url, server: &Url) -> bool {
    server.origin() == u.origin() || is_https_upgrade(u, server)
}

#[cfg(any(mobile, test))]
pub fn classify_mobile_nav(u: &Url, server: Option<&Url>) -> MobileNavAction {
    if u.scheme() == "pi-oven-launcher" {
        return MobileNavAction::BackToLauncher;
    }
    if u.scheme() == "pi-oven-external" {
        return extract_external_url(u).map_or(MobileNavAction::Deny, MobileNavAction::OpenExternal);
    }
    if matches!(u.scheme(), "about" | "blob" | "data") {
        return MobileNavAction::Allow;
    }
    if matches!(u.scheme(), "mailto" | "tel") {
        return MobileNavAction::OpenExternal(u.to_string());
    }
    if is_launcher_url(u) {
        return MobileNavAction::Allow;
    }
    if matches!(u.scheme(), "http" | "https") {
        if server.is_some_and(|s| is_same_server(u, s)) {
            return MobileNavAction::Allow;
        }
        return MobileNavAction::OpenExternal(u.to_string());
    }
    MobileNavAction::Deny
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse_server;

    #[test]
    fn mobile_nav_routes_back_external_and_same_origin_links_safely() {
        let server = parse_server("http://192.168.0.170:4141").unwrap();

        assert_eq!(
            classify_mobile_nav(&Url::parse("pi-oven-launcher://back").unwrap(), Some(&server)),
            MobileNavAction::BackToLauncher
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("http://192.168.0.170:4141/?r=abc").unwrap(), Some(&server)),
            MobileNavAction::Allow
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("http://tauri.localhost/index.html").unwrap(), Some(&server)),
            MobileNavAction::Allow
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("tauri://localhost/index.html").unwrap(), Some(&server)),
            MobileNavAction::Allow
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("about:blank").unwrap(), Some(&server)),
            MobileNavAction::Allow
        );
        // Same-origin link explicitly routed via pi-oven-external opens in system browser.
        let same_origin_ext = Url::parse("pi-oven-external://open?u=http%3A%2F%2F192.168.0.170%3A4141%2Fdocs").unwrap();
        assert_eq!(
            classify_mobile_nav(&same_origin_ext, Some(&server)),
            MobileNavAction::OpenExternal("http://192.168.0.170:4141/docs".into())
        );
        // Cross-origin http(s), mailto, and tel go to external browser / system handler.
        assert_eq!(
            classify_mobile_nav(&Url::parse("https://example.com/page").unwrap(), Some(&server)),
            MobileNavAction::OpenExternal("https://example.com/page".into())
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("mailto:hi@example.com").unwrap(), Some(&server)),
            MobileNavAction::OpenExternal("mailto:hi@example.com".into())
        );
        assert_eq!(
            classify_mobile_nav(&Url::parse("tel:+821012345678").unwrap(), Some(&server)),
            MobileNavAction::OpenExternal("tel:+821012345678".into())
        );
        let mailto_ext = Url::parse("pi-oven-external://open?u=mailto%3Ahi%40example.com").unwrap();
        assert_eq!(
            classify_mobile_nav(&mailto_ext, Some(&server)),
            MobileNavAction::OpenExternal("mailto:hi@example.com".into())
        );
        // Dangerous schemes inside pi-oven-external or directly are rejected.
        let bad_ext = Url::parse("pi-oven-external://open?u=file%3A%2F%2F%2Fetc%2Fpasswd").unwrap();
        assert_eq!(classify_mobile_nav(&bad_ext, Some(&server)), MobileNavAction::Deny);
        let js_ext = Url::parse("pi-oven-external://open?u=javascript%3Aalert(1)").unwrap();
        assert_eq!(classify_mobile_nav(&js_ext, Some(&server)), MobileNavAction::Deny);
        assert_eq!(
            classify_mobile_nav(&Url::parse("intent://evil").unwrap(), Some(&server)),
            MobileNavAction::Deny
        );
    }

    #[test]
    fn mobile_nav_allows_same_host_http_to_https_upgrade_and_preserves_fragment() {
        let http_srv = parse_server("http://pi.aa2.uk/#token=secret123").unwrap();
        let https_target = Url::parse("https://pi.aa2.uk/").unwrap();
        assert!(is_https_upgrade(&https_target, &http_srv));
        assert_eq!(classify_mobile_nav(&https_target, Some(&http_srv)), MobileNavAction::Allow);
        assert_eq!(
            upgrade_server_to_https(&http_srv).as_str(),
            "https://pi.aa2.uk/#token=secret123"
        );
        // Different host must still open externally.
        let other = Url::parse("https://evil.aa2.uk/").unwrap();
        assert!(!is_https_upgrade(&other, &http_srv));
        assert_eq!(
            classify_mobile_nav(&other, Some(&http_srv)),
            MobileNavAction::OpenExternal("https://evil.aa2.uk/".into())
        );
        // HTTPS -> HTTP downgrade is NOT treated as an upgrade.
        let https_srv = parse_server("https://pi.aa2.uk/").unwrap();
        let http_down = Url::parse("http://pi.aa2.uk/").unwrap();
        assert!(!is_https_upgrade(&http_down, &https_srv));
        assert_eq!(
            classify_mobile_nav(&http_down, Some(&https_srv)),
            MobileNavAction::OpenExternal("http://pi.aa2.uk/".into())
        );
    }

    #[test]
    fn launcher_back_url_preserves_platform_origin_and_sets_manual_flag() {
        let ios = Url::parse("tauri://localhost/index.html#old").unwrap();
        assert_eq!(launcher_back_url(Some(&ios)).as_str(), "tauri://localhost/index.html?manual=1");
        let android = Url::parse("https://tauri.localhost/index.html").unwrap();
        assert_eq!(launcher_back_url(Some(&android)).as_str(), "https://tauri.localhost/index.html?manual=1");
        assert_eq!(launcher_back_url(None).as_str(), "http://tauri.localhost/?manual=1");
    }
}
