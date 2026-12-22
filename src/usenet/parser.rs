//! Subject parsing and release classification.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

fn rx(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("valid pattern")
}

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| rx($pattern));
    };
}

macro_rules! table {
    ($name:ident, $(($label:expr, $pattern:expr)),+ $(,)?) => {
        static $name: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| vec![$(($label, rx($pattern))),+]);
    };
}

regex!(
    FILE,
    r#""(?P<file>[^"]+)"\s*yEnc\s*\((?P<n>\d+)/(?P<t>\d+)\)"#
);
regex!(SET, r"[\[\(]\s*(\d+)\s*/\s*(\d+)\s*[\]\)]");
static STRIP: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        rx(r"\.vol\d+[+-]\d+\.par2$"),
        rx(r"\.par2$"),
        rx(r"\.part\d+\.rar$"),
        rx(r"\.(rar|r\d{2}|\d{3}|zip|7z|nfo|nzb|sfv|srr|mkv|mp4|avi|m4v|iso|flac|mp3|epub|pdf)$"),
    ]
});

fn strip_ext(name: &str) -> String {
    for re in STRIP.iter() {
        if re.is_match(name) {
            return re.replace(name, "").into_owned();
        }
    }
    name.to_string()
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Subject {
    pub file: String,
    pub part: u64,
    pub parts_total: u64,
    pub set_total: Option<u64>,
    pub base: String,
}

pub fn parse_subject(subject: &str) -> Option<Subject> {
    let m = FILE.captures(subject)?;
    let parts_total: u64 = m["t"].parse().ok()?;
    let part: u64 = m["n"].parse().ok()?;
    if parts_total == 0 {
        return None;
    }
    let before = &subject[..m.get(0)?.start()];
    let set_total = SET.captures(before).and_then(|s| s[2].parse().ok());
    let file = m["file"].to_string();
    let base = strip_ext(&strip_ext(&file))
        .trim_matches([' ', '.', '-', '_'])
        .to_string();
    (!base.is_empty()).then_some(Subject {
        file,
        part,
        parts_total,
        set_total,
        base,
    })
}

regex!(
    TV,
    r"\bS(\d{1,2})[ ._-]?E(\d{1,3})\b|\b(\d{1,2})x(\d{2,3})\b"
);
regex!(SEASON, r"\bS(\d{1,2})\b");
regex!(YEAR, r"\b(19|20)\d{2}\b");
regex!(UHD, r"2160p|\b4k\b|\buhd\b");
regex!(HD, r"720p|1080[pi]");
regex!(
    VIDEO,
    r"blu-?ray|web-?dl|webrip|hdtv|dvdrip|bdrip|x26[45]|h\.?26[45]|hevc|remux"
);
regex!(LOSSLESS, r"\bflac\b|\balac\b");
regex!(MP3, r"\bmp3\b|\b320kbps\b");
regex!(SEPARATORS, r"[._\-]+");

pub fn search_name(name: &str) -> String {
    SEPARATORS
        .replace_all(name, " ")
        .to_lowercase()
        .trim()
        .to_string()
}

/// (category, season, episode). Episode `None` means a season pack or not TV.
pub type Class = (u32, Option<u32>, Option<u32>);

pub fn classify(name: &str) -> Class {
    let res = if UHD.is_match(name) {
        2
    } else if HD.is_match(name) {
        1
    } else {
        0
    };
    let tv = [5030, 5040, 5045][res];
    let movie = [2030, 2040, 2045][res];
    if let Some(m) = TV.captures(name) {
        let (s, e) = if m.get(1).is_some() { (1, 2) } else { (3, 4) };
        return (tv, m[s].parse().ok(), m[e].parse().ok());
    }
    if let Some(m) = SEASON.captures(name) {
        if VIDEO.is_match(name) {
            return (tv, m[1].parse().ok(), None);
        }
    }
    if YEAR.is_match(name) && (VIDEO.is_match(name) || res != 0) {
        return (movie, None, None);
    }
    if LOSSLESS.is_match(name) {
        return (3040, None, None);
    }
    if MP3.is_match(name) {
        return (3010, None, None);
    }
    (7000, None, None)
}

regex!(DOTS, r"[._]+");
regex!(TRAILING_YEAR, r"\s((?:19|20)\d{2})$");
regex!(SPACES, r"\s+");

/// 'Show.Name.S02E05.1080p' -> ('Show Name', None); 'Some.Movie.2021.2160p' -> ('Some Movie', 2021).
pub fn extract_title(name: &str) -> (Option<String>, Option<u32>) {
    let mut year = None;
    let mut cut = name.len();
    let marker = TV.find(name).or_else(|| SEASON.find(name));
    if let Some(m) = marker {
        cut = m.start();
    } else if let Some(y) = YEAR.find_iter(name).find(|y| y.start() > 0) {
        year = y.as_str().parse().ok();
        cut = y.start();
    }
    let mut title = DOTS
        .replace_all(&name[..cut], " ")
        .trim_matches([' ', '-'])
        .to_string();
    if marker.is_some() {
        if let Some(ty) = TRAILING_YEAR.captures(&title) {
            year = ty[1].parse().ok();
            let start = ty.get(0).map_or(title.len(), |m| m.start());
            title = title[..start].trim().to_string();
        }
    }
    let title = SPACES.replace_all(&title, " ").into_owned();
    ((!title.is_empty()).then_some(title), year)
}

table!(
    RESOLUTION,
    ("2160p", r"2160p|\b4k\b|\buhd\b"),
    ("1080p", r"1080[pi]"),
    ("720p", r"720p"),
    ("576p", r"576[pi]"),
    ("480p", r"480[pi]")
);
table!(
    SOURCE,
    ("Remux", r"\bremux\b"),
    (
        "BluRay",
        r"blu-?ray|\bbd(rip|r|25|50|66|100)?\b|\bbrrip\b|\bbdmv\b"
    ),
    ("WEBRip", r"web-?rip"),
    (
        "WEB-DL",
        r"web-?dl|\bweb\b|\b(amzn|nf|dsnp|hmax|atvp|vrt|npo|videoland)\b"
    ),
    ("HDTV", r"\b(hdtv|pdtv|dvb|sdtv)\b"),
    ("DVD", r"\bdvd(rip|r|5|9)?\b"),
    ("CAM", r"\b(hd)?(cam|ts|telesync|telecine|tc)\b")
);
table!(
    VIDEO_CODEC,
    ("AV1", r"\bav1\b"),
    ("x265", r"x\.?265|h\.?265|\bhevc\b"),
    ("x264", r"x\.?264|h\.?264|\bavc\b"),
    ("XviD", r"\b(xvid|divx)\b"),
    ("VC-1", r"\bvc-?1\b"),
    ("MPEG-2", r"\bmpeg-?2\b")
);
// "HDR10" must not be followed by "+": the regex crate has no lookahead, so it consumes the next character.
table!(
    HDR,
    ("Dolby Vision", r"\b(dv|dovi|dolby[ ._-]?vision)\b"),
    ("HDR10+", r"\bhdr10(\+|plus)"),
    ("HDR10", r"\bhdr10(?:$|[^+\w])"),
    ("HDR", r"\bhdr\b")
);
table!(
    AUDIO,
    ("TrueHD Atmos", r"truehd.{0,12}atmos|atmos.{0,12}truehd"),
    ("TrueHD", r"\btruehd\b"),
    ("DTS-HD MA", r"dts-?hd[ ._-]?ma"),
    ("DTS:X", r"\bdts-?x\b"),
    ("DTS", r"\bdts(-?hd)?\b"),
    ("DD+ Atmos", r"(ddp|dd\+|e-?ac-?3).{0,8}atmos"),
    ("DD+", r"\bddp|\bdd\+|\be-?ac-?3\b"),
    ("DD", r"\bdd[ ._]?[257][ ._]?[01]\b|\bac-?3\b"),
    ("AAC", r"\baac"),
    ("FLAC", r"\bflac\b"),
    ("Opus", r"\bopus\b"),
    ("MP3", r"\bmp3\b")
);
table!(
    SUBS,
    (
        "Dutch",
        r"\b(nl[ ._-]?subs?|subs?[ ._-]?nl|nlsubbed|dutch[ ._-]?subs?|nl[ ._-]?subbed)\b"
    ),
    ("English", r"\b(eng?[ ._-]?subs?|english[ ._-]?subs?)\b"),
    ("Multi", r"\bmulti[ ._-]?subs?\b")
);
table!(
    LANGUAGES,
    ("Dutch", r"\b(dutch|nl|nld|flemish|vlaams|nederlands)\b"),
    ("English", r"\b(english|eng)\b"),
    ("German", r"\b(german|ger|deutsch)\b"),
    ("French", r"\b(french|truefrench|vff|vf)\b"),
    ("Spanish", r"\b(spanish|spa|castellano|latino)\b"),
    ("Italian", r"\b(italian|ita)\b"),
    ("Multi", r"\bmulti\b")
);
table!(
    EDITION,
    ("Repack", r"\b(repack|rerip)\b"),
    ("Proper", r"\bproper\b"),
    ("Extended", r"\bextended\b"),
    ("Unrated", r"\bunrated\b"),
    ("Director's Cut", r"\bdirectors?[ ._-]?cut\b|\bdc\b"),
    ("Remastered", r"\bremaster(ed)?\b"),
    ("IMAX", r"\bimax\b"),
    ("3D", r"\b3d\b"),
    ("Complete", r"\bcomplete\b")
);
regex!(GROUP, r"-([A-Za-z0-9]{2,20})$");
regex!(
    NOT_A_GROUP,
    r"^(?:\d+|S\d+E\d+|\d{3,4}p|x26[45]|h26[45]|flac|mp3|web|aac|dts|atmos|hevc|avc)$"
);

fn first(table: &[(&str, Regex)], s: &str) -> Option<String> {
    table
        .iter()
        .find(|(_, re)| re.is_match(s))
        .map(|(label, _)| label.to_string())
}

fn matching<'a>(table: &[(&'a str, Regex)], s: &str) -> Vec<&'a str> {
    table
        .iter()
        .filter(|(_, re)| re.is_match(s))
        .map(|(label, _)| *label)
        .collect()
}

fn joined(labels: Vec<&str>) -> Option<String> {
    (!labels.is_empty()).then(|| labels.join(", "))
}

/// Spotweb-style release details, parsed from the name.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
pub struct ReleaseInfo {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub video_codec: Option<String>,
    pub hdr: Option<String>,
    pub audio: Option<String>,
    pub languages: Option<String>,
    pub subtitles: Option<String>,
    pub edition: Option<String>,
    pub release_group: Option<String>,
}

pub fn release_info(name: &str) -> ReleaseInfo {
    let s = name.replace('_', ".");
    let subtitles = joined(matching(&SUBS, &s));
    // "NL.Subs" is a subtitle, not the spoken language
    let spoken = SUBS.iter().fold(s.clone(), |acc, (_, re)| {
        re.replace_all(&acc, " ").into_owned()
    });
    let mut hdr = matching(&HDR, &s);
    if hdr.contains(&"HDR10+") {
        hdr.retain(|h| *h != "HDR10");
    }
    if hdr.len() > 1 && hdr.iter().any(|h| h.starts_with("HDR10")) {
        hdr.retain(|h| *h != "HDR");
    }
    let release_group = GROUP
        .captures(&s)
        .map(|m| m[1].to_string())
        .filter(|g| !NOT_A_GROUP.is_match(g));

    ReleaseInfo {
        resolution: first(&RESOLUTION, &s),
        source: first(&SOURCE, &s),
        video_codec: first(&VIDEO_CODEC, &s),
        hdr: joined(hdr),
        audio: first(&AUDIO, &s),
        languages: joined(matching(&LANGUAGES, &spoken)),
        subtitles,
        edition: joined(matching(&EDITION, &s)),
        release_group,
    }
}

regex!(XXX, r"\bxxx\b|\bporn\b");
regex!(
    CONSOLE,
    r"\b(nsw|switch|ps[345]|psv|xbox(one|360|series)?|wii ?u?|3ds|nds)\b"
);
regex!(
    PC_GAME,
    r"-(codex|plaza|skidrow|rune|tenoke|flt|doge|empress|razor1911|tinyiso|darksiders|hoodlum|reloaded|prophet|elamigos|fitgirl|dodi)$|\bgog\b|\bfitgirl\b|\belamigos\b"
);
regex!(MAC, r"\b(macos|mac ?os ?x|osx)\b");
regex!(
    APP,
    r"\b(x64|x86|win(dows)?(32|64)?|multilingual|portable|keygen|incl|retail|activator)\b|\bv\d+(\.\d+){1,3}\b"
);
regex!(BOOK, r"\b(e-?book|epub|mobi|azw3|retail ebook)\b");
regex!(AUDIOBOOK, r"\b(audiobook|luisterboek)\b");
const BOOK_EXT: &[&str] = &["epub", "mobi", "azw3", "azw", "cbr", "cbz", "pdf"];
const CONSOLE_EXT: &[&str] = &["nsp", "xci", "pkg", "wbfs", "nsz"];
const APP_EXT: &[&str] = &["exe", "msi", "dmg", "pkg", "apk"];

/// Categories `classify` doesn't know.
pub fn classify_extra(name: &str, exts: &BTreeSet<String>) -> Option<u32> {
    let has = |list: &[&str]| {
        exts.iter()
            .any(|e| list.contains(&e.to_lowercase().as_str()))
    };
    if XXX.is_match(name) {
        Some(6000)
    } else if AUDIOBOOK.is_match(name) {
        Some(3030)
    } else if has(BOOK_EXT) || BOOK.is_match(name) {
        Some(7020)
    } else if has(CONSOLE_EXT) || CONSOLE.is_match(name) {
        Some(1000)
    } else if PC_GAME.is_match(name) {
        Some(4050)
    } else if MAC.is_match(name) {
        Some(4030)
    } else if has(APP_EXT) || APP.is_match(name) {
        Some(4000)
    } else {
        None
    }
}

/// `classify` plus the extra categories for anything that would end up in Other.
pub fn categorize(name: &str, exts: &BTreeSet<String>) -> Class {
    let (mut category, season, episode) = classify(name);
    if XXX.is_match(name) {
        return (6000, None, None);
    }
    if category == 7000 {
        category = classify_extra(name, exts).unwrap_or(7000);
    }
    (category, season, episode)
}

regex!(ARCHIVE_EXT, r"^(?:r\d\d|\d{3}|rar|zip|7z)$");

/// The extensions of the content files, for `categorize`.
pub fn file_exts<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    names
        .into_iter()
        .map(str::to_lowercase)
        .filter(|n| {
            ![".par2", ".sfv", ".nfo", ".nzb"]
                .iter()
                .any(|end| n.ends_with(end))
        })
        .filter_map(|n| n.rsplit_once('.').map(|(_, ext)| ext.to_string()))
        .filter(|ext| !ARCHIVE_EXT.is_match(ext))
        .collect()
}
