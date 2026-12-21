//! Origin policy for links opened by the embedded web entry.
//!
//! The desktop shell deliberately hosts every HMI/simulator page in one
//! WebView window. `window.open` from a page becomes a Tauri new-window
//! request; the shell only redirects requests that stay on the configured
//! entry's origin. Paths, queries and fragments are intentionally ignored.

/// Returns true when both URLs are HTTP(S) URLs with the same scheme, host and
/// port. This is a deliberately small parser: the shell only needs to compare
/// origins it already owns, not to replace a full URL library.
pub fn same_web_origin(base: &str, candidate: &str) -> bool {
    match (origin_of(base), origin_of(candidate)) {
        (Some(base), Some(candidate)) => base == candidate,
        _ => false,
    }
}

fn origin_of(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }

    let authority = rest
        .split(['/', '?', '#'])
        .next()?
        .rsplit('@')
        .next()?
        .to_ascii_lowercase();
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

#[cfg(test)]
mod tests {
    use super::same_web_origin;

    #[test]
    fn same_origin_ignores_path_and_query() {
        assert!(same_web_origin(
            "http://127.0.0.1:18080/hmi/",
            "http://127.0.0.1:18080/hmi/view/plant-demo?mode=3d"
        ));
        assert!(same_web_origin(
            "https://hmi.example.test",
            "https://hmi.example.test/editor/screen#fragment"
        ));
    }

    #[test]
    fn different_origin_is_rejected() {
        assert!(!same_web_origin(
            "http://127.0.0.1:18080/hmi/",
            "http://127.0.0.1:18081/hmi/"
        ));
        assert!(!same_web_origin(
            "http://127.0.0.1:18080/hmi/",
            "https://127.0.0.1:18080/hmi/"
        ));
        assert!(!same_web_origin(
            "http://hmi.example.test/",
            "http://other.example.test/"
        ));
    }

    #[test]
    fn non_http_and_invalid_urls_are_rejected() {
        assert!(!same_web_origin(
            "http://hmi.example.test/",
            "file:///tmp/x"
        ));
        assert!(!same_web_origin("http://hmi.example.test/", "not a url"));
        assert!(!same_web_origin("http:///path", "http:///path"));
    }

    #[test]
    fn userinfo_and_host_case_do_not_change_origin() {
        assert!(same_web_origin(
            "http://user:pass@HMI.EXAMPLE.TEST:18080/",
            "http://HMI.example.test:18080/view"
        ));
    }
}
