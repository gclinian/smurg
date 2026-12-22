//! The workers-rs parts (wasm32 only): the fetch handler, the lookup at GitHub, the Cache API, and
//! the write of a counted request.

use crate::{
    ANSWER_HEADERS, Answer, DEV_LOOKUP_VAR, LOOKUP_TIMEOUT_MS, Remembered, Route, Seen, USER_AGENT, Visit,
    download_answer, lookup_address, newest_from_github, route, visit,
};
use futures_util::future::{Either, select};
use smurg_site::downloads::Version;
use std::time::Duration;
use worker::{
    AnalyticsEngineDataPointBuilder, Cache, Env, Fetch, Headers, Method, Request, RequestInit,
    RequestRedirect, Response, Result, console_log, event,
};

const ASSETS: &str = "ASSETS";
const STATS: &str = "STATS";

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: worker::Context) -> Result<Response> {
    let url = req.url()?;
    let method = req.method().to_string().to_ascii_uppercase();
    // What counting looks at, read before the request is handed on.
    let referer = req.headers().get("Referer").ok().flatten();
    let user_agent = req.headers().get("User-Agent").ok().flatten();
    let country = req.cf().and_then(worker::Cf::country);
    let target = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    // Only the path decides the answer: the query is never passed on.
    let res = match route(&method, url.path()) {
        Route::Assets => env.assets(ASSETS)?.fetch_request(req).await,
        Route::Answer(a) => respond(a),
        Route::Download(d) => {
            let newest = newest_version(url.host_str().unwrap_or(""), &env).await;
            respond(download_answer(&method, d, newest))
        }
    }?;
    let seen = Seen {
        referer: referer.as_deref(),
        user_agent: user_agent.as_deref(),
        country: country.as_deref(),
    };
    if let Some(v) = visit(&method, &target, res.status_code(), seen) {
        count(&env, &v);
    }
    Ok(res)
}

/// Writes one counted request into the dataset (docs/STATISTICS.md lists the columns). Never a
/// reason to fail the answer: without the binding, or when the write fails, nothing is counted.
fn count(env: &Env, v: &Visit) {
    let Ok(dataset) = env.analytics_engine(STATS) else {
        return;
    };
    let point = AnalyticsEngineDataPointBuilder::new()
        .indexes([v.kind])
        .add_blob(v.kind)
        .add_blob(v.what.as_str())
        .add_blob(v.referrer.as_str())
        .add_blob(v.source.as_str())
        .add_blob(v.client)
        .add_blob(v.country.as_str())
        .build();
    if let Err(e) = dataset.write_data_point(&point) {
        console_log!("smurg-site: a count was not written: {e}");
    }
}

fn respond(a: Answer) -> Result<Response> {
    let headers = Headers::new();
    for (name, value) in ANSWER_HEADERS {
        headers.set(name, value)?;
    }
    if let Some(location) = &a.location {
        headers.set("Location", location)?;
    }
    if let Some(allow) = a.allow {
        headers.set("Allow", allow)?;
    }
    Ok(Response::ok(a.body)?.with_status(a.status).with_headers(headers))
}

/// The newest release's version: remembered in the Cache API, else asked at GitHub (and then
/// remembered), else the version this Worker was built as. Never fails.
async fn newest_version(host: &str, env: &Env) -> Version {
    let dev = env.var(DEV_LOOKUP_VAR).ok().map(|v| v.to_string());
    let (address, key) = lookup_address(host, dev.as_deref());
    let cache = Cache::default();
    if let Ok(Some(mut cached)) = cache.get(key, false).await
        && let Some(r) = cached.text().await.ok().and_then(|t| Remembered::parse(&t))
    {
        console_log!("smurg-site: newest version from the cache: {}", r.text());
        return r.version();
    }
    let remembered = match ask(address).await {
        Ok(v) => {
            console_log!("smurg-site: asked {address}: newest version {v}");
            Remembered::Found(v)
        }
        Err(why) => {
            console_log!(
                "smurg-site: asked {address}: {why}; using {}",
                Version::of_this_build()
            );
            Remembered::Failed
        }
    };
    if let Err(e) = remember(&cache, key, remembered).await {
        console_log!("smurg-site: could not remember the version: {e}");
    }
    remembered.version()
}

/// Asks `address` (GitHub's `releases/latest`) without following its redirect, capped at
/// [`LOOKUP_TIMEOUT_MS`]. Sends only a `User-Agent`: nothing about the visitor.
async fn ask(address: &str) -> std::result::Result<Version, String> {
    let headers = Headers::new();
    headers.set("User-Agent", USER_AGENT).map_err(|e| e.to_string())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get)
        .with_headers(headers)
        .with_redirect(RequestRedirect::Manual);
    let request = Request::new_with_init(address, &init).map_err(|e| e.to_string())?;
    let fetch = Fetch::Request(request);
    let send = Box::pin(fetch.send());
    let delay = Box::pin(worker::Delay::from(Duration::from_millis(LOOKUP_TIMEOUT_MS)));
    let res = match select(send, delay).await {
        Either::Left((r, _)) => r.map_err(|e| format!("failed: {e}"))?,
        Either::Right(_) => return Err(format!("no answer in {LOOKUP_TIMEOUT_MS} ms")),
    };
    let status = res.status_code();
    let location = res.headers().get("location").ok().flatten();
    newest_from_github(status, location.as_deref())
        .ok_or_else(|| format!("HTTP {status}, Location {location:?} names no release"))
}

async fn remember(cache: &Cache, key: &str, r: Remembered) -> Result<()> {
    let headers = Headers::new();
    headers.set("Content-Type", "text/plain; charset=utf-8")?;
    headers.set("Cache-Control", &r.cache_control())?;
    cache
        .put(key, Response::ok(r.text())?.with_headers(headers))
        .await
}
