use std::collections::HashSet;

use url::Url;

use crate::net::{Response, now};
use crate::store::{Store, Visit};

const STYLE: &str = include_str!("pages.css");
const DAY: u64 = 24 * 3600;
pub const FAILED: u16 = 0;

fn local_day(when: u64) -> u64 {
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    let seconds = when as libc::time_t;
    unsafe { libc::localtime_r(&seconds, &mut parts) };

    (when as i64 + parts.tm_gmtoff) as u64 / DAY
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

fn respond(url: &Url, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>{}</title><style>{STYLE}</style><main>{body}</main>",
        escape(title)
    );

    Response::page(url.clone(), "text/html; charset=utf-8", html.into_bytes())
}

fn row(url: &str, title: &str, note: &str) -> String {
    let name = match title.is_empty() {
        true => url,
        false => title,
    };

    format!(
        "<a class=row href=\"{}\"><span class=name>{}</span><span class=site>{}</span></a>",
        escape(url),
        escape(name),
        escape(note)
    )
}

fn site(url: &Url) -> &str {
    url.host_str().unwrap_or("file").trim_start_matches("www.")
}

fn section(title: &str, visits: &[Visit]) -> String {
    if visits.is_empty() {
        return String::new();
    }

    let rows: String = visits.iter().map(|visit| row(visit.url.as_str(), &visit.title, site(&visit.url))).collect();

    format!("<h2>{title}</h2>{rows}")
}

fn start(url: &Url, store: &Store) -> Response {
    let mut frequent = store.frequent(6);
    let mut recent = store.recent(24);
    if recent.is_empty() {
        let first = [
            ("https://en.wikipedia.org/wiki/Main_Page", "Wikipedia", "en.wikipedia.org"),
            ("https://news.ycombinator.com/", "Hacker News", "news.ycombinator.com"),
        ];
        let links: String = first.iter().map(|(address, title, note)| row(address, title, note)).collect();

        return respond(url, "New tab", &format!("<h2>Good places to start</h2>{links}"));
    }

    let mut shown = HashSet::new();
    let mut is_new = |visit: &Visit| shown.insert((site(&visit.url).to_string(), visit.title.clone()));
    frequent.retain(&mut is_new);
    recent.retain(&mut is_new);
    recent.truncate(12);
    let body = section("Most visited", &frequent) + &section("Recent", &recent);

    respond(url, "New tab", &body)
}

const CLEAR_DATA: &str = "<a class=button href=\"tarn:clear-data\" title=\"Signs you out of every site\">Clear cookies and site data</a>";

fn history(url: &Url, store: &Store) -> Response {
    let visits = store.recent(500);
    if visits.is_empty() {
        let body = format!("<div class=head><h1>History</h1>{CLEAR_DATA}</div><p class=soft>Pages you visit show up here.");

        return respond(url, "History", &body);
    }

    let clear = "<a class=button href=\"tarn:clear-history\">Clear history</a>";
    let mut body = format!("<div class=head><h1>History</h1>{CLEAR_DATA}{clear}</div>");
    let today = local_day(now());
    let mut shown = None;
    for visit in &visits {
        let day = today.saturating_sub(local_day(visit.when));
        if shown != Some(day) {
            let label = match day {
                0 => "Today".to_string(),
                1 => "Yesterday".to_string(),
                _ => format!("{day} days ago"),
            };
            body.push_str(&format!("<h2>{label}</h2>"));
            shown = Some(day);
        }

        body.push_str(&row(visit.url.as_str(), &visit.title, site(&visit.url)));
    }

    respond(url, "History", &body)
}

pub fn failure(url: &Url, reason: &str) -> Response {
    let place = url.host_str().unwrap_or(url.as_str());
    let body = format!(
        "<h1>Can't open {}</h1><p class=soft>{}</p><a class=button href=\"{}\">Try again</a>",
        escape(place),
        escape(reason),
        escape(url.as_str())
    );

    Response { status: FAILED, ..respond(url, "Can't open page", &body) }
}

pub fn not_shown(url: &Url) -> Response {
    let place = escape(url.host_str().unwrap_or("This site"));
    let body = format!(
        "<!doctype html><body style=\"font:13px sans-serif;margin:12px;color:#555\">{place} doesn't let other pages show it. \
         <a href=\"{}\" target=_blank>Open it in a new tab</a>",
        escape(url.as_str())
    );

    Response { status: FAILED, ..Response::page(url.clone(), "text/html; charset=utf-8", body.into_bytes()) }
}

pub fn internal(url: &Url, store: &mut Store) -> Response {
    match url.path() {
        "start" => start(url, store),
        "history" => history(url, store),
        "clear-history" => {
            store.clear();

            history(&Url::parse("tarn:history").unwrap(), store)
        }
        "clear-data" => {
            let body = "<h1>Cookies and site data cleared</h1><p class=soft>You're signed out of every site. \
                        Reload pages that were already open.<p><a class=button href=\"tarn:history\">Back to history</a>";

            respond(url, "Data cleared", body)
        }
        _ => failure(url, "Tarn has no page with this name."),
    }
}
