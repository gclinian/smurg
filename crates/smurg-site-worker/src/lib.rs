//! `smurg-site-worker`: https://smurg.ai as a Cloudflare Worker (workers-rs).
//!
//! The pages are static files (generated into `apps/site/dist/` by `smurg-site`) that Cloudflare's
//! asset server answers. The Worker runs first only for the paths that `run_worker_first` in
//! wrangler.toml names, and for nothing else (pictures, styles, fonts, scripts, unknown paths):
//!
//! - `/download` and `/download/*`: `/download/<name>` is answered with a redirect to that file of
//!   the NEWEST release, so the site's download buttons follow every release without a redeploy.
//!   The list of names and the release addresses are `smurg_site::downloads`. The names of the
//!   desktop app's files (removed in 0.11.0), which an app that is still installed opens, get a
//!   redirect to the page that says the app ended.
//! - the pages ([`COUNTED_PAGES`]) and the two installers ([`COUNTED_INSTALLERS`]): the static
//!   assets still answer them, through the Worker, which counts the request ([`visit`]) into a
//!   Workers Analytics Engine dataset (the binding `STATS`; docs/STATISTICS.md lists the columns,
//!   the privacy page says what is kept). A download of the list is counted too.
//!
//! Every decision is plain Rust here, tested natively:
//! - [`route`] / [`answer`]: what a request gets (302, 404, 405, or the static assets).
//! - [`visit`]: what of a request is counted, and what never is.
//! - [`newest_from_github`]: which version GitHub's answer for `releases/latest` names, if any.
//! - [`Remembered`]: what the Worker keeps in the Cache API for a while (the version, or that the
//!   lookup failed), and how it reads that back.
//! - [`lookup_address`]: where the lookup goes (always `LATEST_RELEASE` in production).
//!
//! The wasm32-only glue (`wasm.rs`) fetches, caches and builds the responses.

#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
mod wasm;

use smurg_site::downloads::{
    DESKTOP_ENDED_PAGE, DOWNLOAD_PREFIX, Download, LATEST_RELEASE, Version, is_ended_desktop,
    version_of_latest,
};

/// Where the visitor is sent when a download name is unknown.
pub const DOWNLOADS_PAGE: &str = "https://smurg.ai/#download";

/// The `User-Agent` of the lookup: the site's name, nothing about the visitor.
pub const USER_AGENT: &str = "smurg-site";

/// How long the lookup may take before the Worker uses the version it was built as.
pub const LOOKUP_TIMEOUT_MS: u64 = 5_000;

/// The Cache API key under which the newest version is remembered. Never served: the Worker only
/// runs for `/download*`, and this key is only ever read with `cache.match`.
pub const CACHE_KEY: &str = "https://smurg.ai/__latest-version";

/// The key used instead while a local run points the lookup elsewhere ([`lookup_address`]), so a
/// test of the fallback never leaves an entry that a normal run would read.
pub const DEV_CACHE_KEY: &str = "https://smurg.ai/__latest-version-dev";

/// The environment variable that points the lookup at a local address. Honoured only for a request
/// that came to a loopback host and only for a `http://127.0.0.1:` address ([`lookup_address`]): a
/// request to https://smurg.ai can never use it, whatever the deployed configuration says.
pub const DEV_LOOKUP_VAR: &str = "DEV_LATEST_RELEASE";

/// How long a found version is remembered (seconds).
pub const REMEMBER_FOUND_SECS: u32 = 300;

/// How long a failed lookup is remembered (seconds), so an outage at GitHub does not make every
/// download wait for the timeout.
pub const REMEMBER_FAILED_SECS: u32 = 60;

/// The headers of every answer the Worker writes itself (besides `Location` and `Allow`).
pub const ANSWER_HEADERS: [(&str, &str); 4] = [
    ("Content-Type", "text/plain; charset=utf-8"),
    ("Cache-Control", "no-store"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Content-Type-Options", "nosniff"),
];

/// The methods a download answers.
pub const ALLOW: &str = "GET, HEAD";

/// The pages whose requests are counted. wrangler.toml's `run_worker_first` names the same paths
/// (a test compares them); `smurg_site::build::PAGES` in each language, without the 404 page.
pub const COUNTED_PAGES: [&str; 10] = [
    "/",
    "/zh-TW/",
    "/privacy/",
    "/zh-TW/privacy/",
    "/pricing/",
    "/zh-TW/pricing/",
    "/terms/",
    "/zh-TW/terms/",
    "/desktop/",
    "/zh-TW/desktop/",
];

/// The installers whose requests are counted (`curl -fsSL https://smurg.ai/install.sh | sh`,
/// `irm https://smurg.ai/install.ps1 | iex`).
pub const COUNTED_INSTALLERS: [&str; 2] = ["/install.sh", "/install.ps1"];

/// What of a request is looked at for counting. Nothing else of it is: no address, no cookie (the
/// site sets none), and of `User-Agent` and `Referer` only what [`client`] and [`referrer_host`]
/// keep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seen<'a> {
    /// The `Referer` header.
    pub referer: Option<&'a str>,
    /// The `User-Agent` header.
    pub user_agent: Option<&'a str>,
    /// The country Cloudflare places the request in (two letters).
    pub country: Option<&'a str>,
}

/// One counted request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visit {
    /// `page`, `install` or `download`.
    pub kind: &'static str,
    /// The page's or installer's path, or the download's name.
    pub what: String,
    /// The site the visitor came from ([`referrer_host`]), or empty.
    pub referrer: String,
    /// The `ref` or `utm_source` of the address ([`source`]), or empty.
    pub source: String,
    /// What kind of program asked ([`client`]).
    pub client: &'static str,
    /// The country (two capital letters), or empty.
    pub country: String,
}

/// The host of a `Referer`: a name, lowercase, at most 64 characters of letters, digits, dots and
/// hyphens; never its path or query. Empty for none or anything else, also for a host that is an
/// address (`192.0.2.7`): no IP address is ever kept, whoever's it is.
pub fn referrer_host(referer: Option<&str>) -> String {
    let Some(r) = referer else {
        return String::new();
    };
    let Some(rest) = r.strip_prefix("https://").or_else(|| r.strip_prefix("http://")) else {
        return String::new();
    };
    let host = rest.split(['/', '?', '#', ':', '@']).next().unwrap_or("");
    let host = host.to_ascii_lowercase();
    let plain = host
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
    // A name's last label has a letter; an IPv4 address's has none.
    let named = host
        .rsplit('.')
        .next()
        .is_some_and(|last| last.chars().any(|c| c.is_ascii_lowercase()));
    if host.is_empty() || host.len() > 64 || !plain || !host.contains('.') || !named {
        return String::new();
    }
    host
}

/// The `ref` (else `utm_source`) of a request target's query, when it is a plain word: lowercase,
/// at most 32 characters of letters, digits, dots, underscores and hyphens. Empty otherwise.
pub fn source(target: &str) -> String {
    let query = target
        .split_once('?')
        .map_or("", |(_, q)| q.split('#').next().unwrap_or(""));
    let named = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_ascii_lowercase())
    };
    let Some(v) = named("ref").or_else(|| named("utm_source")) else {
        return String::new();
    };
    let plain = v
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    if v.is_empty() || v.len() > 32 || !plain {
        return String::new();
    }
    v
}

/// What kind of program a `User-Agent` names: `curl`, `wget`, `powershell` (the installers' own
/// callers), `bot` (crawlers, link previews, libraries, monitors), `browser`, `other`, or `none`
/// when there is no header. The header itself is never kept.
pub fn client(user_agent: Option<&str>) -> &'static str {
    let Some(ua) = user_agent.map(str::to_ascii_lowercase).filter(|u| !u.is_empty()) else {
        return "none";
    };
    if ua.starts_with("curl/") {
        return "curl";
    }
    if ua.starts_with("wget/") {
        return "wget";
    }
    if ua.contains("powershell") {
        return "powershell";
    }
    const BOTS: [&str; 20] = [
        "bot",
        "crawl",
        "spider",
        "slurp",
        "preview",
        "scan",
        "monitor",
        "fetch",
        "headless",
        "python",
        "go-http-client",
        "okhttp",
        "java/",
        "axios",
        "node",
        "libwww",
        "httpclient",
        "facebookexternalhit",
        "feed",
        "archive",
    ];
    if BOTS.iter().any(|b| ua.contains(b)) {
        return "bot";
    }
    if ua.starts_with("mozilla/") {
        return "browser";
    }
    "other"
}

/// The two capital letters of a country, or empty.
fn country(c: Option<&str>) -> String {
    match c {
        Some(c) if c.len() == 2 && c.chars().all(|ch| ch.is_ascii_uppercase()) => c.to_owned(),
        _ => String::new(),
    }
}

/// What is counted of a request for `method` on `target` that was answered with `status`: a `GET` of
/// a page or an installer that was served (200, or 304 for a copy the visitor still had), and a
/// `GET` of a download of the list that was redirected. Everything else is `None`: other methods,
/// other paths, errors.
pub fn visit(method: &str, target: &str, status: u16, seen: Seen<'_>) -> Option<Visit> {
    if method != "GET" {
        return None;
    }
    let path = path_of(target);
    let served = matches!(status, 200 | 304);
    let (kind, what) = if COUNTED_PAGES.contains(&path) && served {
        ("page", path.to_owned())
    } else if COUNTED_INSTALLERS.contains(&path) && served {
        ("install", path.to_owned())
    } else if status == 302 {
        let d = path.strip_prefix(DOWNLOAD_PREFIX).and_then(Download::named)?;
        ("download", d.name.to_owned())
    } else {
        return None;
    };
    Some(Visit {
        kind,
        what,
        referrer: referrer_host(seen.referer),
        source: source(target),
        client: client(seen.user_agent),
        country: country(seen.country),
    })
}

/// An answer the Worker writes itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The `Location` header (302 only).
    pub location: Option<String>,
    /// The `Allow` header (405 only).
    pub allow: Option<&'static str>,
    /// The `text/plain` body; empty for `HEAD`.
    pub body: String,
}

/// What a request needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Not under `/download`: the static assets answer it.
    Assets,
    /// A file of the list: the answer needs the newest version ([`download_answer`]).
    Download(&'static Download),
    /// Answered without asking anything (404, 405, and the redirect for a file of the desktop app).
    Answer(Answer),
}

/// The path of a request target: everything before `?` or `#`. The query never decides an answer
/// and is never passed on; counting reads one plain word of it ([`source`]).
fn path_of(target: &str) -> &str {
    target.split(['?', '#']).next().unwrap_or("")
}

/// True for `/download` and everything under `/download/`.
fn in_downloads(path: &str) -> bool {
    path == DOWNLOAD_PREFIX.trim_end_matches('/') || path.starts_with(DOWNLOAD_PREFIX)
}

/// What a request for `method` on `target` (a path, possibly with a query) needs.
pub fn route(method: &str, target: &str) -> Route {
    let path = path_of(target);
    if !in_downloads(path) {
        return Route::Assets;
    }
    let head = method == "HEAD";
    if method != "GET" && !head {
        return Route::Answer(Answer {
            status: 405,
            location: None,
            allow: Some(ALLOW),
            body: "Only GET and HEAD are answered here.\n".to_owned(),
        });
    }
    match path.strip_prefix(DOWNLOAD_PREFIX).and_then(Download::named) {
        Some(d) => Route::Download(d),
        // The desktop app ended with 0.10.0: its page says so and what replaces it.
        None if is_ended_desktop(path) => Route::Answer(Answer {
            status: 302,
            location: Some(DESKTOP_ENDED_PAGE.to_owned()),
            allow: None,
            body: if head {
                String::new()
            } else {
                format!("The desktop app ended with 0.10.0. Redirecting to {DESKTOP_ENDED_PAGE}\n")
            },
        }),
        None => Route::Answer(Answer {
            status: 404,
            location: None,
            allow: None,
            body: if head {
                String::new()
            } else {
                format!("There is no such download. The downloads are listed at {DOWNLOADS_PAGE}\n")
            },
        }),
    }
}

/// The redirect for `download` when the newest release is `newest`.
pub fn download_answer(method: &str, download: &Download, newest: Version) -> Answer {
    let url = download.release_url(newest);
    let body = if method == "HEAD" {
        String::new()
    } else {
        format!("Redirecting to {url}\n")
    };
    Answer {
        status: 302,
        location: Some(url),
        allow: None,
        body,
    }
}

/// The whole decision in one: the answer for `method` on `target` when the lookup found `newest`
/// (`None`: it failed, and the version this Worker was built as is used). `None` means the static
/// assets answer.
pub fn answer(method: &str, target: &str, newest: Option<Version>) -> Option<Answer> {
    match route(method, target) {
        Route::Assets => None,
        Route::Answer(a) => Some(a),
        Route::Download(d) => Some(download_answer(
            method,
            d,
            newest.unwrap_or_else(Version::of_this_build),
        )),
    }
}

/// The version GitHub's answer for [`LATEST_RELEASE`] (asked without following redirects) names:
/// a redirect (301, 302, 303, 307, 308) whose `Location` [`version_of_latest`] accepts. Anything else is `None`.
pub fn newest_from_github(status: u16, location: Option<&str>) -> Option<Version> {
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    version_of_latest(location?)
}

/// What the Worker remembers about the lookup, as the body of a cached response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remembered {
    /// The lookup found this version.
    Found(Version),
    /// The lookup failed; the version the Worker was built as is used until this expires.
    Failed,
}

const FAILED_TEXT: &str = "failed";

impl Remembered {
    /// What a lookup's result is remembered as.
    pub fn of(newest: Option<Version>) -> Self {
        newest.map_or(Self::Failed, Self::Found)
    }

    /// The body of the cached response.
    pub fn text(&self) -> String {
        match self {
            Self::Found(v) => v.to_string(),
            Self::Failed => FAILED_TEXT.to_owned(),
        }
    }

    /// Reads a cached body back. Anything that is not exactly what [`Remembered::text`] writes is
    /// `None` (the Worker then asks GitHub again).
    pub fn parse(text: &str) -> Option<Self> {
        if text == FAILED_TEXT {
            Some(Self::Failed)
        } else {
            Version::parse(text).map(Self::Found)
        }
    }

    /// The `Cache-Control` of the cached response.
    pub fn cache_control(&self) -> String {
        let secs = match self {
            Self::Found(_) => REMEMBER_FOUND_SECS,
            Self::Failed => REMEMBER_FAILED_SECS,
        };
        format!("max-age={secs}")
    }

    /// The version a download uses.
    pub fn version(&self) -> Version {
        match self {
            Self::Found(v) => *v,
            Self::Failed => Version::of_this_build(),
        }
    }
}

/// Where the lookup goes, and under which cache key it is remembered. Always [`LATEST_RELEASE`] and
/// [`CACHE_KEY`], except for a local run: a request that came to a loopback host (`wrangler dev`)
/// with [`DEV_LOOKUP_VAR`] set to a `http://127.0.0.1:` address. A request to smurg.ai always has the
/// host smurg.ai, so production can never be pointed elsewhere.
pub fn lookup_address<'a>(request_host: &str, dev_override: Option<&'a str>) -> (&'a str, &'static str) {
    let loopback = matches!(request_host, "127.0.0.1" | "localhost" | "[::1]");
    match dev_override {
        Some(a) if loopback && a.starts_with("http://127.0.0.1:") => (a, DEV_CACHE_KEY),
        _ => (LATEST_RELEASE, CACHE_KEY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: Version = Version {
        major: 0,
        minor: 8,
        patch: 2,
    };
    const V9: Version = Version {
        major: 0,
        minor: 9,
        patch: 1,
    };

    fn located(a: &Answer) -> &str {
        a.location.as_deref().unwrap_or("")
    }

    #[test]
    fn a_listed_name_redirects_to_the_file_of_the_newest_release() {
        for d in smurg_site::downloads::DOWNLOADS {
            for method in ["GET", "HEAD"] {
                let a = answer(method, &d.path(), Some(V9)).unwrap();
                assert_eq!(a.status, 302);
                assert_eq!(located(&a), d.release_url(V9));
                assert_eq!(a.allow, None);
                assert_eq!(a.body.is_empty(), method == "HEAD");
            }
        }
        let a = answer("GET", "/download/SHA256SUMS", Some(V)).unwrap();
        assert_eq!(
            located(&a),
            "https://github.com/gclinian/smurg/releases/download/v0.8.2/SHA256SUMS"
        );
        assert_eq!(
            a.body,
            "Redirecting to https://github.com/gclinian/smurg/releases/download/v0.8.2/SHA256SUMS\n"
        );
        let a = answer("GET", "/download/smurg-windows-x64.zip", Some(V9)).unwrap();
        assert_eq!(
            located(&a),
            "https://github.com/gclinian/smurg/releases/download/v0.9.1/smurg-0.9.1-windows-x64.zip"
        );
    }

    #[test]
    fn a_file_of_the_desktop_app_redirects_to_the_page_that_says_it_ended() {
        // What an installed desktop app (0.8.6 to 0.10.0) opens for "Download": never a file that
        // the newest release does not have, whatever the newest version is or whether it was found.
        for name in smurg_site::downloads::ENDED_DESKTOP {
            for newest in [Some(V), Some(V9), None] {
                let a = answer("GET", &format!("/download/{name}?from=app"), newest).unwrap();
                assert_eq!(a.status, 302, "{name}");
                assert_eq!(located(&a), "https://smurg.ai/desktop/");
                assert_eq!(
                    a.body,
                    "The desktop app ended with 0.10.0. Redirecting to https://smurg.ai/desktop/\n"
                );
                assert_eq!(a.allow, None);
            }
            let a = answer("HEAD", &format!("/download/{name}"), Some(V)).unwrap();
            assert_eq!((a.status, a.body.as_str()), (302, ""));
            assert_eq!(
                answer("POST", &format!("/download/{name}"), Some(V))
                    .unwrap()
                    .status,
                405
            );
        }
    }

    #[test]
    fn without_a_newest_version_the_build_version_is_used() {
        let a = answer("GET", "/download/smurg-linux-x64.tar.gz", None).unwrap();
        assert_eq!(a.status, 302);
        let built = Version::of_this_build();
        assert_eq!(
            located(&a),
            format!(
                "https://github.com/gclinian/smurg/releases/download/v{built}/smurg-{built}-linux-x64.tar.gz"
            )
        );
    }

    #[test]
    fn the_query_never_reaches_the_location() {
        for target in [
            "/download/SHA256SUMS?x=1",
            "/download/SHA256SUMS?",
            "/download/SHA256SUMS?redirect=https://evil.example/",
            "/download/SHA256SUMS#frag",
            "/download/SHA256SUMS?a=b#c",
        ] {
            let a = answer("GET", target, Some(V)).unwrap();
            assert_eq!(a.status, 302, "{target}");
            assert_eq!(
                located(&a),
                "https://github.com/gclinian/smurg/releases/download/v0.8.2/SHA256SUMS"
            );
            assert!(!a.body.contains('?') && !a.body.contains("evil"), "{target}");
        }
        // A query never makes an unknown name known, nor a known name unknown.
        assert_eq!(
            answer("GET", "/download/x?SHA256SUMS", Some(V)).unwrap().status,
            404
        );
    }

    #[test]
    fn every_other_name_under_download_is_404() {
        for target in [
            "/download",
            "/download/",
            "/download?x=1",
            "/download/?SHA256SUMS",
            "/download/nope",
            "/download/sha256sums",
            "/download/SHA256SUMS/",
            "/download/SMURG-LINUX-X64.TAR.GZ",
            "/download/smurg-desktop-darwin-arm64.DMG",
            "/download/smurg-desktop-0.8.2-darwin-arm64.dmg",
            "/download/smurg-desktop-darwin-arm64.dmg/",
            "/download/smurg-desktop-linux-x64.rpm",
            "/download/../x",
            "/download/../download/SHA256SUMS",
            "/download/./SHA256SUMS",
            "/download//SHA256SUMS",
            "/download/%53HA256SUMS",
            "/download/SHA256SUMS%00",
            "/download/SHA256SUMS%2F",
            "/download/%2e%2e/SHA256SUMS",
            "/download/SHA256SUMS\u{0}",
            "/download/\u{FF33}HA256SUMS",
            "/download/https://evil.example/",
        ] {
            for method in ["GET", "HEAD"] {
                let a = answer(method, target, Some(V)).unwrap();
                assert_eq!(a.status, 404, "{method} {target:?}");
                assert_eq!(a.location, None);
                assert_eq!(a.allow, None);
                if method == "GET" {
                    assert_eq!(
                        a.body,
                        "There is no such download. The downloads are listed at https://smurg.ai/#download\n"
                    );
                } else {
                    assert!(a.body.is_empty());
                }
            }
        }
    }

    #[test]
    fn other_methods_are_405_with_allow() {
        for method in [
            "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "CONNECT", "get", "Head", "",
        ] {
            for target in [
                "/download/SHA256SUMS",
                "/download/nope",
                "/download",
                "/download/",
            ] {
                let a = answer(method, target, Some(V)).unwrap();
                assert_eq!(a.status, 405, "{method} {target}");
                assert_eq!(a.allow, Some("GET, HEAD"));
                assert_eq!(a.location, None);
            }
        }
    }

    #[test]
    fn paths_outside_download_go_to_the_assets() {
        for target in [
            "/",
            "",
            "/index.html",
            "/downloads",
            "/downloads/SHA256SUMS",
            "/download-x",
            "/Download/SHA256SUMS",
            "/DOWNLOAD/SHA256SUMS",
            "/SHA256SUMS",
            "/zh-tw/",
            "/x/download/SHA256SUMS",
            "?/download/SHA256SUMS",
        ] {
            for method in ["GET", "HEAD", "POST"] {
                assert_eq!(route(method, target), Route::Assets, "{method} {target:?}");
                assert_eq!(answer(method, target, Some(V)), None);
            }
        }
    }

    #[test]
    fn the_answer_headers_are_the_safe_ones() {
        let names: Vec<_> = ANSWER_HEADERS
            .iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        assert_eq!(
            names,
            [
                "content-type",
                "cache-control",
                "referrer-policy",
                "x-content-type-options"
            ]
        );
        assert!(ANSWER_HEADERS.contains(&("Cache-Control", "no-store")));
        assert!(ANSWER_HEADERS.contains(&("Referrer-Policy", "no-referrer")));
        assert!(ANSWER_HEADERS.contains(&("X-Content-Type-Options", "nosniff")));
        assert!(ANSWER_HEADERS.contains(&("Content-Type", "text/plain; charset=utf-8")));
    }

    #[test]
    fn only_a_redirect_to_a_release_tag_names_the_newest_version() {
        let tag = "https://github.com/gclinian/smurg/releases/tag/v0.8.2";
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(newest_from_github(status, Some(tag)), Some(V), "{status}");
        }
        for status in [0, 200, 204, 299, 300, 304, 305, 400, 403, 404, 429, 500, 502, 503] {
            assert_eq!(newest_from_github(status, Some(tag)), None, "{status}");
        }
        assert_eq!(newest_from_github(302, None), None);
        assert_eq!(newest_from_github(302, Some("")), None);
        assert_eq!(
            newest_from_github(302, Some("https://github.com/gclinian/smurg/releases")),
            None
        );
        assert_eq!(
            newest_from_github(302, Some("https://github.com/gclinian/smurg/releases/tag/v0.7.9")),
            None
        );
        assert_eq!(
            newest_from_github(
                302,
                Some("https://evil.example/gclinian/smurg/releases/tag/v9.9.9")
            ),
            None
        );
        assert_eq!(
            newest_from_github(
                302,
                Some(" https://github.com/gclinian/smurg/releases/tag/v0.8.2")
            ),
            None
        );
    }

    #[test]
    fn what_is_remembered_reads_back_and_nothing_else_does() {
        for r in [Remembered::Found(V), Remembered::Found(V9), Remembered::Failed] {
            assert_eq!(Remembered::parse(&r.text()), Some(r));
        }
        assert_eq!(Remembered::of(Some(V)), Remembered::Found(V));
        assert_eq!(Remembered::of(None), Remembered::Failed);
        assert_eq!(Remembered::Found(V).cache_control(), "max-age=300");
        assert_eq!(Remembered::Failed.cache_control(), "max-age=60");
        assert_eq!(Remembered::Found(V9).version(), V9);
        assert_eq!(Remembered::Failed.version(), Version::of_this_build());
        for bad in [
            "",
            "0.8.2\n",
            " 0.8.2",
            "v0.8.2",
            "0.8",
            "0.8.2-rc.1",
            "FAILED",
            "failed\n",
            "https://github.com/gclinian/smurg/releases/tag/v0.8.2",
            "<html>",
        ] {
            assert_eq!(Remembered::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn production_always_asks_github() {
        let dev = Some("http://127.0.0.1:9/");
        for host in [
            "smurg.ai",
            "www.smurg.ai",
            "smurg-site.example.workers.dev",
            "127.0.0.1.evil.example",
            "",
        ] {
            assert_eq!(lookup_address(host, dev), (LATEST_RELEASE, CACHE_KEY), "{host}");
            assert_eq!(lookup_address(host, None), (LATEST_RELEASE, CACHE_KEY), "{host}");
        }
        assert_eq!(
            LATEST_RELEASE,
            "https://github.com/gclinian/smurg/releases/latest"
        );
    }

    #[test]
    fn a_local_run_can_point_the_lookup_only_at_a_local_address() {
        for host in ["127.0.0.1", "localhost", "[::1]"] {
            assert_eq!(
                lookup_address(host, Some("http://127.0.0.1:9/")),
                ("http://127.0.0.1:9/", DEV_CACHE_KEY)
            );
            assert_eq!(lookup_address(host, None), (LATEST_RELEASE, CACHE_KEY));
            for other in [
                "",
                "https://evil.example/",
                "http://127.0.0.1.evil.example/",
                "http://localhost:9/",
            ] {
                assert_eq!(
                    lookup_address(host, Some(other)),
                    (LATEST_RELEASE, CACHE_KEY),
                    "{other}"
                );
            }
        }
        assert_ne!(CACHE_KEY, DEV_CACHE_KEY);
    }

    const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                           Chrome/140.0.0.0 Safari/537.36";

    fn seen<'a>(referer: Option<&'a str>, user_agent: Option<&'a str>, country: Option<&'a str>) -> Seen<'a> {
        Seen {
            referer,
            user_agent,
            country,
        }
    }

    #[test]
    fn a_served_page_an_installer_and_a_download_are_counted() {
        let s = seen(
            Some("https://news.ycombinator.com/item?id=1"),
            Some(BROWSER),
            Some("TW"),
        );
        assert_eq!(
            visit("GET", "/zh-TW/?utm_source=HN&x=1", 200, s),
            Some(Visit {
                kind: "page",
                what: "/zh-TW/".into(),
                referrer: "news.ycombinator.com".into(),
                source: "hn".into(),
                client: "browser",
                country: "TW".into(),
            })
        );
        // a copy the visitor still had counts as a visit too
        assert_eq!(visit("GET", "/", 304, s).unwrap().kind, "page");
        let curl = seen(None, Some("curl/8.5.0"), Some("US"));
        let v = visit("GET", "/install.sh", 200, curl).unwrap();
        assert_eq!(
            (v.kind, v.what.as_str(), v.client, v.referrer.as_str()),
            ("install", "/install.sh", "curl", "")
        );
        let ps = seen(
            None,
            Some("Mozilla/5.0 (Windows NT 10.0) WindowsPowerShell/5.1"),
            None,
        );
        let v = visit("GET", "/install.ps1", 200, ps).unwrap();
        assert_eq!(
            (v.kind, v.client, v.country.as_str()),
            ("install", "powershell", "")
        );
        let d = visit("GET", "/download/SHA256SUMS", 302, s).unwrap();
        assert_eq!((d.kind, d.what.as_str()), ("download", "SHA256SUMS"));
    }

    #[test]
    fn nothing_else_is_counted() {
        let s = seen(None, Some(BROWSER), Some("TW"));
        for (method, target, status) in [
            ("HEAD", "/", 200),
            ("POST", "/", 405),
            ("GET", "/", 404),
            ("GET", "/", 500),
            ("GET", "/style.css", 200),
            ("GET", "/zh-TW", 307),
            ("GET", "/.env", 404),
            ("GET", "/install.sh", 404),
            // a file that is no download, the desktop app's redirect, and a wrong method
            ("GET", "/download/nothing", 404),
            ("GET", "/download/smurg-desktop-darwin-arm64.dmg", 302),
            ("HEAD", "/download/SHA256SUMS", 302),
        ] {
            assert_eq!(
                visit(method, target, status, s),
                None,
                "{method} {target} {status}"
            );
        }
    }

    #[test]
    fn only_a_plain_host_and_a_plain_word_are_kept() {
        for (referer, host) in [
            (
                "https://github.com/gclinian/smurg/issues/1?x=secret",
                "github.com",
            ),
            ("http://Example.COM:8080/a", "example.com"),
            ("https://smurg.ai/", "smurg.ai"),
            ("https://user:pw@example.com/", ""),
            ("android-app://com.example/", ""),
            ("https://localhost/", ""),
            ("https://192.168.1.10:8080/x", ""),
            ("http://10.0.0.1/", ""),
            ("https://1.2.3.4.example.com/", "1.2.3.4.example.com"),
            ("https://exa mple.com/", ""),
            ("https://\u{4f8b}.example/", ""),
            ("", ""),
        ] {
            assert_eq!(referrer_host(Some(referer)), host, "{referer:?}");
        }
        assert_eq!(
            referrer_host(Some(&format!("https://{}.com/", "a".repeat(70)))),
            ""
        );
        assert_eq!(referrer_host(None), "");
        for (target, word) in [
            ("/?ref=producthunt", "producthunt"),
            ("/?a=1&utm_source=News_Letter-1.2", "news_letter-1.2"),
            ("/?utm_source=x&ref=y", "y"),
            ("/?ref=a%20b", ""),
            ("/?ref=someone@example.com", ""),
            ("/?ref=", ""),
            ("/?reference=x", ""),
            ("/", ""),
            ("/?ref=x#frag", "x"),
        ] {
            assert_eq!(source(target), word, "{target:?}");
        }
        assert_eq!(source(&format!("/?ref={}", "a".repeat(33))), "");
    }

    #[test]
    fn a_user_agent_is_only_ever_one_of_a_few_words() {
        for (ua, kind) in [
            (Some(BROWSER), "browser"),
            (
                Some(
                    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 \
                     Version/18.0 Mobile/15E148 Safari/604.1",
                ),
                "browser",
            ),
            (Some("curl/8.5.0"), "curl"),
            (Some("Wget/1.21.4"), "wget"),
            (
                Some("Mozilla/5.0 (Windows NT; Windows NT 10.0; en-US) WindowsPowerShell/5.1.26100.1"),
                "powershell",
            ),
            (
                Some("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"),
                "bot",
            ),
            (
                Some("Mozilla/5.0 (X11; Linux x86_64) HeadlessChrome/140.0.0.0 Safari/537.36"),
                "bot",
            ),
            (Some("python-requests/2.32"), "bot"),
            (Some("Go-http-client/2.0"), "bot"),
            (Some("Slackbot-LinkExpanding 1.0"), "bot"),
            (Some("something/1.0"), "other"),
            (Some(""), "none"),
            (None, "none"),
        ] {
            assert_eq!(client(ua), kind, "{ua:?}");
        }
    }

    #[test]
    fn wrangler_runs_the_worker_first_for_exactly_what_it_answers_or_counts() {
        let toml = include_str!("../wrangler.toml");
        let line = toml
            .lines()
            .find(|l| l.starts_with("run_worker_first = ["))
            .expect("run_worker_first is one line");
        let mut named: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
        named.sort_unstable();
        let mut expected: Vec<&str> = ["/download", "/download/*"]
            .into_iter()
            .chain(COUNTED_PAGES)
            .chain(COUNTED_INSTALLERS)
            .collect();
        expected.sort_unstable();
        assert_eq!(named, expected);
        // every page of the generator in every language, except the 404 page (unknown paths never
        // reach the Worker)
        let mut pages: Vec<String> = smurg_site::build::LANGUAGES
            .iter()
            .flat_map(|l| {
                smurg_site::build::PAGES
                    .iter()
                    .filter(|p| p.path.ends_with('/'))
                    .map(move |p| format!("{}{}", l.prefix, p.path))
            })
            .collect();
        pages.sort_unstable();
        let mut counted: Vec<String> = COUNTED_PAGES.iter().map(|p| (*p).to_owned()).collect();
        counted.sort_unstable();
        assert_eq!(pages, counted);
        // the dataset is bound, in production and for a local run
        assert_eq!(toml.matches("binding = \"STATS\"").count(), 2);
    }
}
