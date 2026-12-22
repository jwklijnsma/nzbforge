//! Newznab XML: capabilities, errors and the RSS search results (port of `backend/app/newznab.py`).

use std::fmt::Write;

use laravel::time::civil::DateTime;

use crate::usenet::nzb::escape;

const TITLE: &str = "nzbforge";

type Category = (u32, &'static str, &'static [(u32, &'static str)]);

pub const CATEGORIES: &[Category] = &[
    (1000, "Console", &[]),
    (2000, "Movies", &[(2030, "SD"), (2040, "HD"), (2045, "UHD")]),
    (
        3000,
        "Audio",
        &[(3010, "MP3"), (3030, "Audiobook"), (3040, "Lossless")],
    ),
    (4000, "PC", &[(4030, "Mac"), (4050, "Games")]),
    (5000, "TV", &[(5030, "SD"), (5040, "HD"), (5045, "UHD")]),
    (6000, "XXX", &[]),
    (7000, "Other", &[(7020, "Ebook")]),
];

/// One release as it appears in a result list.
pub struct Item {
    pub guid: String,
    pub name: String,
    pub group_name: String,
    pub poster: String,
    /// UTC.
    pub posted: DateTime,
    pub size: i64,
    pub category: u32,
    pub files: i64,
    pub grabs: i64,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub imdbid: Option<String>,
    pub tvdbid: Option<i64>,
    pub tmdbid: Option<i64>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
    pub year: Option<i64>,
    pub overview: Option<String>,
}

/// "TV > HD" for 5040, "TV" for 5000, "Other" for anything unknown.
pub fn category_name(id: u32) -> String {
    let parent = id - id % 1000;
    let known = CATEGORIES.iter().find(|(p, _, _)| *p == parent);
    let (name, subs) = known.map_or(("Other", &[][..]), |(_, n, s)| (*n, *s));
    if id == parent {
        return name.to_string();
    }
    match subs.iter().find(|(s, _)| *s == id) {
        Some((_, sub)) => format!("{name} > {sub}"),
        None => format!("{name} > {id}"),
    }
}

pub fn error(code: u32, description: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<error code=\"{code}\" description=\"{}\"/>",
        escape(description)
    )
}

pub fn caps(base: &str) -> String {
    let mut categories = String::new();
    for (id, name, subs) in CATEGORIES {
        let _ = write!(categories, "<category id=\"{id}\" name=\"{name}\">");
        for (sub_id, sub_name) in *subs {
            let _ = write!(categories, "<subcat id=\"{sub_id}\" name=\"{sub_name}\"/>");
        }
        categories.push_str("</category>");
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<caps>\
         <server version=\"0.1\" title=\"{TITLE}\" strapline=\"\" email=\"\" url=\"{}\"/>\
         <limits max=\"100\" default=\"50\"/>\
         <registration available=\"no\" open=\"no\"/>\
         <searching>\
         <search available=\"yes\" supportedParams=\"q\"/>\
         <tv-search available=\"yes\" supportedParams=\"q,tvdbid,imdbid,season,ep\"/>\
         <movie-search available=\"yes\" supportedParams=\"q,imdbid,tmdbid\"/>\
         </searching>\
         <categories>{categories}</categories></caps>",
        escape(base)
    )
}

fn item(out: &mut String, r: &Item, base: &str, apikey: &str) {
    let link = escape(&format!("{base}/api?t=get&id={}&apikey={apikey}", r.guid));
    let published = r.posted.strftime("%a, %d %b %Y %H:%M:%S +0000").to_string();
    let parent = r.category - r.category % 1000;

    let mut attrs = vec![("category", parent.to_string())];
    if r.category != parent {
        attrs.push(("category", r.category.to_string()));
    }
    attrs.extend([
        ("size", r.size.to_string()),
        ("guid", r.guid.clone()),
        ("files", r.files.to_string()),
        ("grabs", r.grabs.to_string()),
        ("poster", r.poster.clone()),
        ("group", r.group_name.clone()),
        ("usenetdate", published.clone()),
    ]);
    let optional = [
        ("season", r.season.map(|s| format!("S{s:02}"))),
        ("episode", r.episode.map(|e| format!("E{e:02}"))),
        (
            "imdb",
            r.imdbid
                .as_deref()
                .and_then(|i| i.strip_prefix("tt"))
                .map(str::to_string),
        ),
        (
            "tvdbid",
            r.tvdbid.filter(|&v| v != 0).map(|v| v.to_string()),
        ),
        (
            "tmdbid",
            r.tmdbid.filter(|&v| v != 0).map(|v| v.to_string()),
        ),
        ("coverurl", r.poster_url.clone().filter(|v| !v.is_empty())),
        (
            "rating",
            r.rating.filter(|&v| v != 0.0).map(|v| format!("{v:?}")),
        ),
        ("year", r.year.filter(|&v| v != 0).map(|v| v.to_string())),
    ];
    attrs.extend(optional.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))));

    let description = r
        .overview
        .as_deref()
        .filter(|o| !o.is_empty())
        .unwrap_or(&r.name);
    let _ = write!(
        out,
        "<item><title>{}</title><guid isPermaLink=\"false\">{}</guid><link>{link}</link>\
         <pubDate>{published}</pubDate><category>{}</category><description>{}</description>\
         <enclosure url=\"{link}\" length=\"{}\" type=\"application/x-nzb\"/>",
        escape(&r.name),
        escape(&r.guid),
        escape(&category_name(r.category)),
        escape(description),
        r.size,
    );
    for (name, value) in attrs {
        let _ = write!(
            out,
            "<newznab:attr name=\"{name}\" value=\"{}\"/>",
            escape(&value)
        );
    }
    out.push_str("</item>");
}

pub fn rss(items: &[Item], total: u64, offset: u64, base: &str, apikey: &str) -> String {
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\" \
         xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\">\
         <channel><title>{TITLE}</title><description>{TITLE} feed</description>\
         <newznab:response offset=\"{offset}\" total=\"{total}\"/>"
    );
    for r in items {
        item(&mut out, r, base, apikey);
    }
    out.push_str("</channel></rss>");
    out
}
