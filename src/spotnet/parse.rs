//! The articles Spotnet posts: signed spot overviews, full spots, NZBs and comments, read and
//! verified the way Spotweb does it. Header text is kept as latin-1 (one char per byte), because the
//! signatures are over the raw bytes.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use flate2::{Decompress, FlushDecompress, Status};
use num_bigint::BigUint;
use regex::Regex;
use serde_json::json;
use sha1::{Digest, Sha1};

use crate::usenet::nzb;
use crate::usenet::parser::{ReleaseInfo, release_info};

/// Spotnet's public keys (Spotweb: createRsaKeys). Key 2 signs moderator messages.
pub const RSA_KEYS: [(u32, &str); 3] = [
    (
        2,
        "ys8WSlqonQMWT8ubG0tAA2Q07P36E+CJmb875wSR1XH7IFhEi0CCwlUzNqBFhC+P",
    ),
    (
        3,
        "uiyChPV23eguLAJNttC/o0nAsxXgdjtvUvidV2JL+hjNzc4Tc/PPo2JdYvsqUsat",
    ),
    (
        4,
        "1k6RNDVD6yBYWR6kHmwzmSud7JkNV4SMigBrs+jFgOK5Ldzwl17mKXJhl+su/GR9",
    ),
];
const EXPONENT: &str = "AQAB";
/// Keys and signatures come from anyone who posts, and checking them costs time with their size.
const MAX_MODULUS_BYTES: usize = 512;
const MAX_EXPONENT_BYTES: usize = 8;
const MAX_NZB: usize = 32 << 20;

/// Raw bytes as latin-1 text.
pub fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Latin-1 text back to bytes.
pub fn raw(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// Latin-1 text as the text it is: UTF-8 when it is that, else latin-1.
pub fn text(value: &str) -> String {
    String::from_utf8(raw(value)).unwrap_or_else(|_| value.to_string())
}

/// PHP's trim(): the signature is over the title trimmed like this.
fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0b'])
}

/// Spotnet's header-safe base64 ('-s' for '/', '-p' for '+', no padding) as normal base64.
pub fn unprepare_b64(value: &str) -> String {
    let mut out = value.to_string();
    if out.len() % 4 != 0 {
        out.push_str(&"=".repeat(4 - out.len() % 4));
    }
    out.replace("-s", "/").replace("-p", "+")
}

/// Lenient like PHP's base64_decode: other characters and wrong padding are ignored.
pub fn base64_decode(value: &str) -> Vec<u8> {
    let (mut bits, mut count, mut out) = (0u32, 0, Vec::new());
    for c in value.bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        bits = (bits << 6 | u32::from(six)) & 0xFF_FFFF;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

fn strip_zeros(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|&&b| b == 0).count()..]
}

/// RSA PKCS#1 v1.5 with SHA-1, as PHP's openssl_verify does for Spotnet.
pub fn rsa_verify(message: &[u8], signature: &str, modulus: &str, exponent: &str) -> bool {
    const SHA1_INFO: [u8; 15] = [
        0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
    ];
    if modulus.len() > 2 * MAX_MODULUS_BYTES
        || exponent.len() > 2 * MAX_EXPONENT_BYTES
        || signature.len() > 2 * MAX_MODULUS_BYTES
    {
        return false;
    }
    let (signature, modulus, exponent) = (
        base64_decode(signature),
        base64_decode(modulus),
        base64_decode(exponent),
    );
    let (modulus, exponent) = (strip_zeros(&modulus), strip_zeros(&exponent));
    let k = modulus.len();
    if signature.is_empty()
        || k == 0
        || exponent.is_empty()
        || k > MAX_MODULUS_BYTES
        || exponent.len() > MAX_EXPONENT_BYTES
        || strip_zeros(&signature).len() > k
    {
        return false;
    }
    let n = BigUint::from_bytes_be(modulus);
    let s = BigUint::from_bytes_be(&signature);
    if s >= n {
        return false;
    }
    let decrypted = s
        .modpow(&BigUint::from_bytes_be(exponent), &n)
        .to_bytes_be();
    let digest = Sha1::digest(message);
    let tail = SHA1_INFO.len() + digest.len();
    let Some(padding) = k.checked_sub(3 + tail).filter(|&pad| pad >= 8) else {
        return false;
    };
    let mut expected = vec![0x00, 0x01];
    expected.extend(std::iter::repeat_n(0xff, padding));
    expected.push(0x00);
    expected.extend(SHA1_INFO);
    expected.extend(digest);
    // to_bytes_be drops the leading zero.
    decrypted == expected[1..]
}

pub fn hashcash_ok(msgid: &str) -> bool {
    Sha1::digest(raw(&format!("<{msgid}>"))).starts_with(&[0, 0])
}

/// Spotweb's short id of a spotter: the CRC of their key.
pub fn spotter_id(public_key: &str) -> String {
    let mut crc = flate2::Crc::new();
    crc.update(&base64_decode(public_key));
    let bytes = crc.sum().to_le_bytes();
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let n = u64::from(u32::from_be_bytes(bytes)) << 4;
    (0..6)
        .map(|i| ABC[(n >> (30 - 6 * i) & 63) as usize] as char)
        .filter(|&c| c != '/' && c != '+')
        .collect()
}

/// A leading integer, 0 when there is none.
fn int(value: &str) -> i64 {
    let value = value.trim_start();
    let end = value
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && c == '-')))
        .map_or(value.len(), |(i, _)| i);
    value[..end].parse().unwrap_or(0)
}

pub type Subcats = BTreeMap<char, Vec<u32>>;

/// 'a09b04c00d05d11z01' (or the older 'a9b4c0d5d11').
pub fn parse_subcats(value: &str) -> Subcats {
    static SUBCAT: LazyLock<Regex> = LazyLock::new(|| Regex::new("([abcdz])([0-9]+)").unwrap());
    let mut out = Subcats::new();
    for found in SUBCAT.captures_iter(&value.to_lowercase()) {
        if let (Some(letter), Ok(number)) = (found[1].chars().next(), found[2].parse()) {
            out.entry(letter).or_default().push(number);
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct Spot {
    pub msgid: String,
    pub title: String,
    pub tag: String,
    pub poster: String,
    pub keyid: i64,
    pub category: i64,
    pub subcats: Subcats,
    pub size: i64,
    pub spotter_id: String,
    /// A spotter removing their own spot.
    pub personal: bool,
    /// ("delete" | "dispose" | "remove", message id of the spot)
    pub command: Option<(String, String)>,
}

/// A spot overview, or None when it isn't a spot that can be verified.
///
/// From: Nick <[KEY or RANDOM][.USERSIGNATURE]@[CAT][KEYID][SUBCATS].[SIZE].[RANDOM].[DATE].[...].[SIGNATURE]>
pub fn parse_header(
    subject: &str,
    from: &str,
    msgid: &str,
    keys: &[(u32, String)],
) -> Option<Spot> {
    let lt = from.find('<')?;
    let mut inside = from[lt + 1..].chars();
    inside.next_back()?;
    let mut parts = inside.as_str().split('@');
    let signatures: Vec<&str> = parts.next()?.split('.').collect();
    let header = parts.next()?;
    let public_key = unprepare_b64(signatures[0]);
    let user_signature = signatures
        .get(1)
        .filter(|s| !s.is_empty())
        .map(|s| unprepare_b64(s));
    let fields: Vec<&str> = header.split('.').collect();
    if fields.len() < 6 || fields[0].chars().count() < 2 {
        return None;
    }
    if subject.contains("=?") && subject.contains("?=") {
        return None; // encoded subjects from before 2011
    }
    let mut poster: Vec<char> = from[..lt].chars().collect();
    poster.pop(); // the space before "<"
    let poster: String = poster.into_iter().collect();
    let mut first = fields[0].chars();
    let category_digit = first.next()?.to_string();
    let keyid = int(&first.next()?.to_string());
    if keyid <= 1 {
        return None; // unsigned spots from before 2011
    }
    let mut titles = subject.split('|');
    let title = trim(titles.next().unwrap_or_default());
    let tag = titles.next().map(trim).unwrap_or_default();
    let sign = *fields.last()?;
    if title.is_empty() || poster.is_empty() || sign.is_empty() {
        return None;
    }
    let mut spot = Spot {
        msgid: msgid.to_string(),
        keyid,
        category: int(&category_digit) - 1,
        subcats: parse_subcats(first.as_str()),
        size: int(fields[1]).max(0),
        ..Spot::default()
    };
    let signed_header = &header[..header.len() - sign.len() - 1];
    let message = raw(&format!("{title}{signed_header}{poster}"));
    let signature = unprepare_b64(sign);
    let own_key = |spot: &mut Spot| {
        let verified = hashcash_ok(msgid);
        if verified && rsa_verify(&message, &signature, &public_key, EXPONENT) {
            spot.spotter_id = spotter_id(&public_key);
        }
        verified
    };
    let mut verified = if keyid == 7 {
        // Self-signed: hashcash on the message id, the spotter's own key in the header.
        own_key(&mut spot)
    } else if let Some((_, key)) = keys.iter().find(|(id, _)| i64::from(*id) == keyid) {
        if keyid == 2 && public_key.len() > 50 {
            spot.personal = true;
            own_key(&mut spot)
        } else {
            rsa_verify(&message, &signature, key, EXPONENT)
        }
    } else {
        false
    };
    if verified && !public_key.trim_matches('=').is_empty() {
        if let Some(user_signature) = user_signature {
            // Newer spots: the spotter also signed the message id with their own key.
            spot.spotter_id = spotter_id(&public_key);
            verified = rsa_verify(
                &raw(&format!("<{msgid}>")),
                &user_signature,
                &public_key,
                EXPONENT,
            );
        }
    }
    if !verified {
        return None;
    }
    let words: Vec<&str> = title.split(' ').collect();
    if keyid == 2 && words.len() > 1 {
        let command = words[0].to_lowercase();
        if ["delete", "dispose", "remove"].contains(&command.as_str()) {
            spot.command = Some((command, words[1].trim_matches(['<', '>']).to_string()));
        }
    }
    (spot.title, spot.tag, spot.poster) = (text(title), text(tag), text(&poster));
    Some(spot)
}

const GENRES: [&str; 23] = [
    "Action",
    "Adventure",
    "Animation",
    "Cabaret",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "Arthouse",
    "Television",
    "Horror",
    "Music",
    "Musical",
    "Mystery",
    "Romance",
    "Science Fiction",
    "Sport",
    "Short movie",
    "Thriller",
    "War",
    "Western",
];

fn has(sub: &Subcats, letter: char, wanted: &[u32]) -> bool {
    sub.get(&letter)
        .is_some_and(|found| found.iter().any(|n| wanted.contains(n)))
}

/// Spotnet's z subcategory (0 movie, 1 series, 2 book, 3 erotica, 4 picture), derived when missing
/// the way Spotweb does.
fn kind(category: i64, sub: &Subcats) -> u32 {
    if let Some(&z) = sub.get(&'z').and_then(|z| z.first()) {
        return z;
    }
    if category != 0 {
        return 0;
    }
    let mut z = None;
    for letter in ['a', 'b', 'd'] {
        for &n in sub.get(&letter).into_iter().flatten() {
            if letter == 'd' && ((23..=26).contains(&n) || (72..=89).contains(&n)) {
                z = Some(3);
            } else if (letter, n) == ('b', 4) || (letter, n) == ('d', 11) {
                z = Some(1);
            } else if letter == 'a' && (n == 5 || n == 11) {
                z = Some(2);
            } else if letter == 'a' && (n == 12 || n == 13) {
                z = Some(4);
            } else if z.is_none() {
                z = Some(0);
            }
        }
    }
    z.unwrap_or(0)
}

/// The Newznab category of a Spotnet category (after Spotweb's tables).
pub fn spot_category(category: i64, sub: &Subcats, title: &str) -> u32 {
    static UHD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)2160p|\b4k\b|\buhd\b").unwrap());
    static HD: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)720p|1080[pi]").unwrap());
    let z = kind(category, sub);
    match category {
        0 => {
            if z == 2 || has(sub, 'a', &[5, 11]) {
                7020
            } else if z == 3 {
                6000
            } else if z == 4 {
                8000
            } else {
                let base = if z == 1 { 5000 } else { 2000 };
                if has(sub, 'a', &[15]) || UHD.is_match(title) {
                    base + 45
                } else if has(sub, 'a', &[4, 6, 7, 8, 9, 14]) || HD.is_match(title) {
                    base + 40
                } else {
                    base + 30
                }
            }
        }
        1 if z == 3 => 3030,
        1 if has(sub, 'a', &[2, 4, 5, 7, 8]) => 3040,
        1 => 3010,
        2 if has(sub, 'a', &[0, 1, 2]) => 4050,
        2 if has(sub, 'a', &[13, 14, 15]) => 4000,
        2 => 1000,
        3 if sub
            .get(&'a')
            .is_some_and(|a| !a.is_empty() && a.iter().all(|&n| n == 1)) =>
        {
            4030
        }
        3 => 4000,
        _ => 8000,
    }
}

fn merge(have: Option<String>, extra: &[&str]) -> Option<String> {
    let have = have.unwrap_or_default();
    let mut out: Vec<&str> = have.split(", ").filter(|x| !x.is_empty()).collect();
    for item in extra {
        if !out.contains(item) {
            out.push(item);
        }
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// The details of the title, completed with what the spot's subcategories say, and its genres.
pub fn spot_info(category: i64, sub: &Subcats, title: &str) -> (ReleaseInfo, Option<String>) {
    let mut info = release_info(title);
    if category != 0 {
        return (info, None);
    }
    let mut subtitles = Vec::new();
    if has(sub, 'c', &[1, 2, 6]) {
        subtitles.push("Dutch");
    }
    if has(sub, 'c', &[3, 4, 7]) {
        subtitles.push("English");
    }
    let languages: Vec<&str> = [
        (11, "Dutch"),
        (10, "English"),
        (12, "German"),
        (13, "French"),
        (14, "Spanish"),
        (15, "Asian"),
    ]
    .iter()
    .filter(|(n, _)| has(sub, 'c', &[*n]))
    .map(|&(_, name)| name)
    .collect();
    info.subtitles = merge(info.subtitles.take(), &subtitles);
    info.languages = merge(info.languages.take(), &languages);
    if info.source.is_none() {
        info.source = [
            (has(sub, 'b', &[11]), "WEB-DL"),
            (has(sub, 'b', &[12]), "WEBRip"),
            (has(sub, 'a', &[6]), "BluRay"),
            (has(sub, 'b', &[4]), "HDTV"),
            (has(sub, 'a', &[3, 10]), "DVD"),
            (has(sub, 'b', &[0, 7, 8, 9]), "CAM"),
        ]
        .iter()
        .find(|(found, _)| *found)
        .map(|(_, source)| (*source).to_string());
    }
    if info.resolution.is_none() && has(sub, 'a', &[15]) {
        info.resolution = Some("2160p".into());
    }
    let mut genres: Vec<&str> = Vec::new();
    for &n in sub.get(&'d').into_iter().flatten() {
        if let Some(genre) = GENRES.get(n as usize) {
            if !genres.contains(genre) {
                genres.push(genre);
            }
        }
    }
    (info, (!genres.is_empty()).then(|| genres.join(", ")))
}

/// (lowercase name, latin-1 value) of the header lines of an article, folded lines joined.
pub fn headers(lines: &[Vec<u8>]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in lines {
        let line = latin1(line);
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push_str(&line);
                continue;
            }
        }
        if let Some((name, value)) = line.split_once(':') {
            out.push((
                name.trim().to_lowercase(),
                value.strip_prefix(' ').unwrap_or(value).to_string(),
            ));
        }
    }
    out
}

/// Spotnet's few formatting tags.
pub fn ubb(value: &str) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[br\]").unwrap());
    static TAGS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\[/?(b|i|u|s|center|left|right|quote|size(=\d+)?|color(=[#\w]+)?)\]")
            .unwrap()
    });
    let value = BREAK.replace_all(value, "\n");
    TAGS.replace_all(&value, "").trim().to_string()
}

/// What the full spot (the X-XML headers) adds to the overview.
#[derive(Debug, Default)]
pub struct Full {
    pub description: String,
    pub website: String,
    pub image: String,
    pub nzb: Vec<String>,
}

pub fn parse_full(lines: &[Vec<u8>]) -> Full {
    static CONTROL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f]").unwrap());
    // Some clients post unescaped text in these elements.
    static UNESCAPED: LazyLock<Vec<(Regex, String)>> = LazyLock::new(|| {
        ["Title", "Description", "Image", "Tag", "Website"]
            .iter()
            .map(|name| {
                (
                    Regex::new(&format!("(?is)(<{name}>)(.*?)(</{name}>)")).unwrap(),
                    name.to_string(),
                )
            })
            .collect()
    });
    let xml: String = headers(lines)
        .into_iter()
        .filter(|(name, _)| name == "x-xml")
        .map(|(_, value)| value)
        .collect();
    let xml = text(&xml);
    if xml.len() > 50 * 1024 {
        return Full::default();
    }
    let xml = xml
        .replace("spot.net></Segment>", "spot.net</Segment>")
        .replace("spot.ne</Segment>", "spot.net</Segment>");
    let mut xml = CONTROL.replace_all(&xml, "").into_owned();
    for (pattern, _) in UNESCAPED.iter() {
        xml = pattern
            .replace_all(&xml, |found: &regex::Captures| {
                if found[2].starts_with("<![CDATA[") {
                    found[0].to_string()
                } else {
                    format!("{}<![CDATA[{}]]>{}", &found[1], &found[2], &found[3])
                }
            })
            .into_owned();
    }
    let mut full = Full::default();
    if let Ok(document) = roxmltree::Document::parse(&xml) {
        let root = document.root_element();
        let post = root
            .children()
            .find(|c| c.has_tag_name("Posting"))
            .unwrap_or(root);
        let child = |name: &str| post.children().find(|c| c.has_tag_name(name));
        let value = |name: &str| {
            child(name)
                .and_then(|e| e.text())
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        full.description = ubb(&value("Description"));
        full.website = value("Website");
        // An image with segments is stored on Usenet, not at an address.
        if child("Image").is_some_and(|i| !i.children().any(|c| c.has_tag_name("Segment"))) {
            full.image = value("Image");
        }
        full.nzb = post
            .children()
            .filter(|c| c.has_tag_name("NZB"))
            .flat_map(|n| n.children())
            .filter(|c| c.has_tag_name("Segment"))
            .filter_map(|s| s.text())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    } else {
        static NZB: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?s)<NZB>(.*?)</NZB>").unwrap());
        static SEGMENT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("<Segment>([^<]+)</Segment>").unwrap());
        static DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?s)<Description>(?:<!\[CDATA\[)?(.*?)(?:\]\]>)?</Description>").unwrap()
        });
        if let Some(nzb) = NZB.captures(&xml) {
            full.nzb = SEGMENT
                .captures_iter(&nzb[1])
                .map(|c| c[1].to_string())
                .collect();
        }
        if let Some(found) = DESCRIPTION.captures(&xml) {
            full.description = ubb(&found[1]);
        }
    }
    // One bad message id and the NZB is not used.
    if full.nzb.iter().any(|m| m.contains(['<', '>'])) {
        full.nzb.clear();
    }
    full
}

/// The bodies of the NZB articles, joined, unescaped and unpacked.
pub fn decode_nzb(bodies: &[Vec<Vec<u8>>]) -> Result<Vec<u8>, &'static str> {
    let packed: Vec<u8> = bodies.iter().flatten().flatten().copied().collect();
    let mut data = Vec::with_capacity(packed.len());
    let mut rest = packed.as_slice();
    while let Some((&byte, tail)) = rest.split_first() {
        let escaped = match (byte, tail.first()) {
            (b'=', Some(b'A')) => Some(0),
            (b'=', Some(b'B')) => Some(b'\r'),
            (b'=', Some(b'C')) => Some(b'\n'),
            (b'=', Some(b'D')) => Some(b'='),
            _ => None,
        };
        data.push(escaped.unwrap_or(byte));
        rest = if escaped.is_some() { &tail[1..] } else { tail };
    }
    // Raw deflate as Spotnet posts it; zlib just in case.
    for zlib in [false, true] {
        match inflate(&data, zlib) {
            Ok(Some(out)) => return Ok(out),
            Ok(None) => continue,
            Err(error) => return Err(error),
        }
    }
    let start = data.trim_ascii_start();
    if [b"<?xml".as_slice(), b"<nzb ", b"<!DOC"]
        .iter()
        .any(|p| start.starts_with(p))
    {
        return Ok(data);
    }
    Err("NZB could not be decoded")
}

/// None when the data isn't a complete compressed stream of this kind.
fn inflate(data: &[u8], zlib: bool) -> Result<Option<Vec<u8>>, &'static str> {
    let mut unpacker = Decompress::new(zlib);
    let mut out = Vec::with_capacity(1 << 16);
    loop {
        out.reserve(1 << 16);
        let (read, written) = (unpacker.total_in(), unpacker.total_out());
        let Ok(status) =
            unpacker.decompress_vec(&data[read as usize..], &mut out, FlushDecompress::None)
        else {
            return Ok(None);
        };
        if out.len() > MAX_NZB {
            return Err("NZB too large");
        }
        if status == Status::StreamEnd {
            return Ok(Some(out));
        }
        if unpacker.total_in() == read && unpacker.total_out() == written {
            return Ok(None);
        }
    }
}

/// The files of an NZB, as `releases.files_data` stores them.
pub fn parse_nzb(xml: &[u8], default_group: &str) -> Result<Vec<serde_json::Value>, &'static str> {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new("\"([^\"]+)\"").unwrap());
    let xml = std::str::from_utf8(xml)
        .map(str::to_string)
        .unwrap_or_else(|_| latin1(xml));
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: 4_000_000,
        ..roxmltree::ParsingOptions::default()
    };
    let document = roxmltree::Document::parse_with_options(&xml, options)
        .map_err(|_| "NZB is not valid XML")?;
    let mut files = Vec::new();
    for file in document.root_element().children() {
        if !file.is_element() || file.tag_name().name() != "file" {
            continue;
        }
        let subject = file.attribute("subject").unwrap_or_default();
        let name = QUOTED
            .captures(subject)
            .map_or(subject, |c| c.get(1).map_or(subject, |m| m.as_str()));
        let mut name: String = name.chars().take(255).collect();
        if name.is_empty() {
            name = "file".into();
        }
        let below = |wanted: &'static str| {
            file.children()
                .filter(move |c| c.is_element() && c.tag_name().name() == wanted)
                .flat_map(|c| c.children())
                .filter(|c| c.is_element())
        };
        let mut groups: Vec<String> = below("groups")
            .filter_map(|g| g.text())
            .map(|g| g.trim().to_string())
            .collect();
        if groups.is_empty() {
            groups.push(default_group.to_string());
        }
        let mut parts: Vec<(i64, String, i64)> = below("segments")
            .filter_map(|segment| {
                let id = segment.text().map(str::trim).filter(|id| !id.is_empty())?;
                let number = segment.attribute("number").map_or(1, int);
                let bytes = segment.attribute("bytes").map_or(0, int);
                Some((number, id.to_string(), bytes))
            })
            .collect();
        parts.sort();
        let date = file.attribute("date").map(int).filter(|&d| d != 0);
        files.push(json!({
            "name": name, "total": parts.len(), "parts": parts, "subject": subject,
            "poster": file.attribute("poster"), "date": date, "groups": groups,
        }));
    }
    Ok(files)
}

/// The files of a spot's NZB, ready to store, with how many there are (par2 not counted) and their size.
pub fn files_of(files: &[serde_json::Value]) -> (i64, i64) {
    let parsed: Vec<nzb::File> = files
        .iter()
        .filter_map(|f| serde_json::from_value(f.clone()).ok())
        .collect();
    let count = parsed
        .iter()
        .filter(|f| !f.name.to_lowercase().ends_with(".par2"))
        .count();
    let size = parsed
        .iter()
        .flat_map(|f| &f.parts)
        .filter_map(|p| p.2.as_i64())
        .sum();
    (count.max(1) as i64, size)
}

/// 'abc.7.1.2@spot.net' is about spot 'abc@spot.net' and rates it 7 (0 = no rating).
pub fn comment_ref(msgid: &str) -> Option<(String, i64)> {
    let at = msgid.find('@')?;
    let parts: Vec<&str> = msgid.split('.').collect();
    let rating = if parts.len() == 5 && parts[1].bytes().all(|b| b.is_ascii_digit()) {
        int(parts[1])
    } else {
        0
    };
    let spot = parts[0].split('@').next().unwrap_or_default();
    let rating = if (1..=10).contains(&rating) {
        rating
    } else {
        0
    };
    Some((format!("{spot}{}", &msgid[at..]), rating))
}

/// The display name of a From header.
pub fn from_name(value: &str) -> &str {
    trim(value.split('<').next().unwrap_or_default())
}

fn between<'a>(value: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = value.find(open)? + open.len();
    let end = value[start..].find(close)?;
    Some(value[start..start + end].trim())
}

/// (spotter id when the signature is right, poster) of a comment article.
pub fn verify_comment(msgid: &str, head: &[Vec<u8>], body: &[Vec<u8>]) -> (Option<String>, String) {
    let (mut signature, mut key, mut poster) = (String::new(), None, String::new());
    for (name, value) in headers(head) {
        match name.as_str() {
            "x-user-signature" => signature = unprepare_b64(value.trim()),
            "x-user-key" => {
                key = between(&value, "<Modulus>", "</Modulus>").map(|modulus| {
                    let exponent = between(&value, "<Exponent>", "</Exponent>").unwrap_or(EXPONENT);
                    (modulus.to_string(), exponent.to_string())
                });
            }
            "from" => poster = from_name(&value).to_string(),
            _ => {}
        }
    }
    let Some((modulus, exponent)) = key.filter(|_| !signature.is_empty()) else {
        return (None, poster);
    };
    let id = raw(&format!("<{msgid}>"));
    let mut whole = id.clone();
    whole.extend(body.join(&b"\r\n"[..]));
    whole.extend(b"\r\n");
    // Spotweb converts the From name from UTF-8 to ISO-8859-1 before checking.
    whole.extend(raw(&text(&poster)));
    let verified = rsa_verify(&id, &signature, &modulus, &exponent)
        || rsa_verify(&whole, &signature, &modulus, &exponent);
    (verified.then(|| spotter_id(&modulus)), poster)
}
