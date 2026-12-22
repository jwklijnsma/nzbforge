//! NZB documents and the file names used to hand them out.

use std::fmt::Write;

use serde::Deserialize;
use serde_json::Value;

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n";

/// Upper bound on the segments of one NZB, so one pathological release can't build an unbounded document.
/// NZB_MAX_SEGMENTS.
pub fn max_segments() -> usize {
    static LIMIT: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        std::env::var("NZB_MAX_SEGMENTS")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(1_000_000)
    });
    *LIMIT
}

/// One file of a release, as stored in `releases.files_data`.
#[derive(Deserialize)]
pub struct File {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub total: Value,
    /// (number, message id, bytes); spots may store any of them as strings.
    pub parts: Vec<(Value, Value, Value)>,
    pub subject: Option<String>,
    pub poster: Option<String>,
    #[serde(default)]
    pub date: Value,
    #[serde(default)]
    pub groups: Vec<String>,
}

pub struct Release<'a> {
    pub name: &'a str,
    pub poster: &'a str,
    pub group_name: &'a str,
    /// Unix time.
    pub posted: i64,
}

#[derive(Debug)]
pub struct TooManySegments;

/// Characters XML 1.0 can't carry at all. Names come from whoever posted them.
fn xml_allowed(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

pub fn xml_text(value: &str) -> String {
    value.chars().filter(|&c| xml_allowed(c)).collect()
}

/// Text or attribute value: cleaned and escaped.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars().filter(|&c| xml_allowed(c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#09;"),
            c => out.push(c),
        }
    }
    out
}

/// A message id as it is used in an NZB: no whitespace, angle brackets or control characters.
pub fn msgid_ok(msgid: &str) -> bool {
    (1..=512).contains(&msgid.chars().count())
        && !msgid
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
}

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn number(value: &Value, default: u64) -> u64 {
    match value {
        Value::Number(n) => n.as_f64().map_or(default, |f| f.max(0.0) as u64),
        Value::String(s) => s.trim().parse::<i64>().map_or(default, |n| n.max(0) as u64),
        _ => default,
    }
}

pub fn build(release: &Release, files: &[File]) -> Result<String, TooManySegments> {
    let ts = release.posted.max(0) as u64;
    let mut out = format!("{HEAD}<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">");
    let mut segments = 0;
    for file in files {
        // Spots keep the subject, poster, date and groups of their own NZB
        let subject = file
            .subject
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                format!(
                    "{} - \"{}\" yEnc (1/{})",
                    release.name,
                    file.name,
                    number(&file.total, 0)
                )
            });
        let poster = file
            .poster
            .as_deref()
            .filter(|p| !p.is_empty())
            .unwrap_or(release.poster);
        let date = match number(&file.date, ts) {
            0 => ts,
            d => d,
        };
        let _ = write!(
            out,
            "<file poster=\"{}\" date=\"{date}\" subject=\"{}\"><groups>",
            escape(poster),
            escape(&subject)
        );
        if file.groups.is_empty() {
            let _ = write!(out, "<group>{}</group>", escape(release.group_name));
        }
        for group in &file.groups {
            let _ = write!(out, "<group>{}</group>", escape(group));
        }
        out.push_str("</groups><segments>");
        for (n, msgid, bytes) in &file.parts {
            let msgid = text(msgid);
            let msgid = msgid.trim().trim_matches(['<', '>']);
            if !msgid_ok(msgid) {
                continue;
            }
            segments += 1;
            if segments > max_segments() {
                return Err(TooManySegments);
            }
            let _ = write!(
                out,
                "<segment bytes=\"{}\" number=\"{}\">{}</segment>",
                number(bytes, 0),
                number(n, 1),
                escape(msgid)
            );
        }
        out.push_str("</segments></file>");
    }
    out.push_str("</nzb>\n");
    Ok(out)
}

/// ASCII-only file name without quotes, slashes or control characters.
pub fn safe_filename(name: &str, ext: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._ ()[]+-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base: String = clean.trim_matches([' ', '.']).chars().take(150).collect();
    format!("{}{ext}", if base.is_empty() { "release" } else { &base })
}

/// `Content-Disposition` with an ASCII fallback and the real name as RFC 6266 `filename*`.
pub fn content_disposition(name: &str, ext: &str) -> String {
    let real = if name.is_empty() { "release" } else { name };
    let real: String = xml_text(real)
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .take(150)
        .chain(ext.chars())
        .collect();
    let mut encoded = String::new();
    for b in real.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~".contains(&b) {
            encoded.push(b as char);
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{encoded}",
        safe_filename(name, ext)
    )
}
