"""Spotnet: spots, their NZBs, comments and spam reports, read the way Spotweb reads them.

Spotnet doesn't post binaries itself; it posts small signed text articles:

* spots in free.pt: title, category, size and poster are in the overview (subject and From header), so the
  spot list is built from XOVER alone. The full spot (HEAD: description, website, image and the article
  ids of its NZB) is read afterwards, SPOTNET_FULL_PER_PASS spots per pass.
* NZBs in alt.binaries.ftd: compressed NZB files. A spot's NZB is downloaded the first time someone grabs
  the spot, then kept in the release's file list like any other release.
* comments in free.usenet, with an optional 1-10 rating in the message id.
* spam reports in free.willey: a spot reported by SPOTNET_REPORT_LIMIT different posters is removed.

Spots, comments and moderator/spotter "delete" messages are only accepted with a valid RSA signature
(or the hashcash of self-signed spots), as in Spotweb's Services_Format_Parsing and Services_Signing.
"""
import base64
import binascii
import hashlib
import logging
import os
import re
import time
import xml.etree.ElementTree as ET
import zlib
from collections import deque
from datetime import datetime, timedelta

from sqlalchemy import delete, func, select

from . import scanner
from .models import Release, SpotBlock, SpotComment, SpotnetState, SpotReport
from .parse import HD_RE, UHD_RE, classify, extract_title, release_info, searchname

log = logging.getLogger("spotnet")


def _on(name, default="0"):
    return os.getenv(name, default).strip().lower() in ("1", "true", "yes", "on")


SPOT_GROUP = os.getenv("SPOTNET_SPOT_GROUP", "free.pt")
NZB_GROUP = os.getenv("SPOTNET_NZB_GROUP", "alt.binaries.ftd")     # where spots point; read by message id
COMMENT_GROUP = os.getenv("SPOTNET_COMMENT_GROUP", "free.usenet")
REPORT_GROUP = os.getenv("SPOTNET_REPORT_GROUP", "free.willey")
DAYS = float(os.getenv("SPOTNET_DAYS", "30"))                       # first pull: this many days back (0 = INITIAL_ARTICLES)
FULL_PER_PASS = int(os.getenv("SPOTNET_FULL_PER_PASS", "500"))      # full spots (HEAD) read per pass
COMMENTS_PER_PASS = int(os.getenv("SPOTNET_COMMENTS_PER_PASS", "500"))  # comment articles read per pass (0 = no comments)
REPORT_LIMIT = int(os.getenv("SPOTNET_REPORT_LIMIT", "2"))          # remove a spot at this many reporters (0 = never)
MAX_NZB = 32 << 20

# Spotnet's public keys (Spotweb: Services_Upgrade_Settings::createRsaKeys). Key 2 signs moderator messages.
RSA_KEYS = {
    2: "ys8WSlqonQMWT8ubG0tAA2Q07P36E+CJmb875wSR1XH7IFhEi0CCwlUzNqBFhC+P",
    3: "uiyChPV23eguLAJNttC/o0nAsxXgdjtvUvidV2JL+hjNzc4Tc/PPo2JdYvsqUsat",
    4: "1k6RNDVD6yBYWR6kHmwzmSud7JkNV4SMigBrs+jFgOK5Ldzwl17mKXJhl+su/GR9",
}
EXPONENT = "AQAB"
GROUPS = {"spots": SPOT_GROUP, "comments": COMMENT_GROUP, "reports": REPORT_GROUP}
COMMANDS = ("delete", "dispose", "remove")
_TRIM = " \t\n\r\0\x0b"  # PHP's trim(): the signature is over the trimmed title, nothing more stripped


def enabled() -> bool:
    return _on("SPOTNET")


# ---------- signatures ----------
def unprepare_b64(s: str) -> str:
    """Spotnet's header-safe base64 ('-s' for '/', '-p' for '+', no padding) -> normal base64."""
    if len(s) % 4:
        s += "=" * (4 - len(s) % 4)
    return s.replace("-s", "/").replace("-p", "+")


def _b64(s: str) -> bytes:
    """Lenient like PHP's base64_decode: other characters and wrong padding are ignored."""
    s = re.sub(r"[^A-Za-z0-9+/]", "", s or "")
    if len(s) % 4 == 1:
        s = s[:-1]
    try:
        return base64.b64decode(s + "=" * (-len(s) % 4))
    except (binascii.Error, ValueError):
        return b""


_SHA1_INFO = bytes.fromhex("3021300906052b0e03021a05000414")
# Keys and signatures come from anyone who posts to the Spotnet groups, and pow() on them costs time in
# proportion to their size (2 KB inputs took 8 s, 60 KB minutes). Spotnet's own keys are 384 bits with the
# exponent 65537; this leaves room for much larger user keys but nothing that can tie up a worker.
MAX_MODULUS_BYTES = 512   # 4096 bits
MAX_EXPONENT_BYTES = 8


def rsa_verify(message: bytes, signature_b64: str, modulus_b64: str, exponent_b64: str = EXPONENT) -> bool:
    """RSA PKCS#1 v1.5 with SHA-1, as PHP's openssl_verify / phpseclib do for Spotnet."""
    if len(modulus_b64 or "") > 2 * MAX_MODULUS_BYTES or len(exponent_b64 or "") > 2 * MAX_EXPONENT_BYTES \
            or len(signature_b64 or "") > 2 * MAX_MODULUS_BYTES:
        return False  # too big to be a real key: not even decoded
    sig, n, e = _b64(signature_b64), _b64(modulus_b64), _b64(exponent_b64)
    if not sig or not n or not e:
        return False
    if len(n.lstrip(b"\0")) > MAX_MODULUS_BYTES or len(e.lstrip(b"\0")) > MAX_EXPONENT_BYTES:
        return False
    n_int, e_int, k = int.from_bytes(n, "big"), int.from_bytes(e, "big"), len(n.lstrip(b"\0"))
    s = int.from_bytes(sig, "big")
    if not n_int or len(sig.lstrip(b"\0")) > k or s >= n_int:
        return False
    em = pow(s, e_int, n_int).to_bytes(k, "big")
    t = _SHA1_INFO + hashlib.sha1(message).digest()
    pad = k - 3 - len(t)
    return pad >= 8 and em == b"\x00\x01" + b"\xff" * pad + b"\x00" + t


def hashcash_ok(msgid: str) -> bool:
    return hashlib.sha1(f"<{msgid}>".encode("latin-1", "replace")).hexdigest().startswith("0000")


def spotter_id(pubkey_b64: str) -> str:
    crc = binascii.crc32(_b64(pubkey_b64)) & 0xFFFFFFFF
    return re.sub(r"[/+=]", "", base64.b64encode(crc.to_bytes(4, "little")).decode())


# ---------- spot header (XOVER) ----------
def _int(s, default=0):
    m = re.match(r"\s*-?\d+", s or "")
    return int(m.group()) if m else default


def _text(raw: str) -> str:
    """Raw header bytes (kept as latin-1 str) -> text: UTF-8 when it is, else latin-1."""
    b = raw.encode("latin-1", "replace")
    try:
        return b.decode("utf-8")
    except UnicodeDecodeError:
        return raw


def parse_subcats(s: str) -> dict:
    """'a09b04c00d05d11z01' (or the older 'a9b4c0d5d11') -> {'a': [9], 'b': [4], 'c': [0], 'd': [5, 11], 'z': [1]}."""
    out = {}
    for letter, num in re.findall(r"([abcdz])(\d+)", s.lower()):
        out.setdefault(letter, []).append(int(num))
    return out


def parse_header(subject: str, from_: str, msgid: str):
    """Spot overview -> dict, or None when it isn't a (verifiable) spot. Strings are raw bytes as latin-1.

    From: Nick <[KEY or RANDOM][.USERSIGNATURE]@[CAT][KEYID][SUBCATS].[SIZE].[RANDOM].[DATE].[...].[SIGNATURE]>
    """
    lt = from_.find("<")
    if lt < 0:
        return None
    parts = from_[lt + 1:-1].split("@")
    if len(parts) < 2:
        return None
    header = parts[1]
    sig_parts = parts[0].split(".")
    pubkey = unprepare_b64(sig_parts[0])
    user_sig = unprepare_b64(sig_parts[1]) if len(sig_parts) > 1 and sig_parts[1] else ""
    fields = header.split(".")
    if len(fields) < 6 or len(fields[0]) < 2:
        return None
    if "=?" in subject and "?=" in subject:
        return None  # pre-2011 encoded subjects: Spotweb's legacy parser, not supported here
    poster = from_[:max(lt - 1, 0)]
    keyid = _int(fields[0][1])
    if keyid <= 1:
        return None  # key 1: unsigned spots from before 2011
    tmp = subject.split("|")
    title = tmp[0].strip(_TRIM)
    tag = tmp[1].strip(_TRIM) if len(tmp) > 1 else ""
    sign = fields[-1]
    if not title or not poster or not sign:
        return None
    spot = {"msgid": msgid, "title": title, "tag": tag, "poster": poster, "keyid": keyid,
            "category": _int(fields[0][0]) - 1, "subcats": parse_subcats(fields[0][2:]),
            "size": max(0, _int(fields[1])), "spotterid": "", "personal": False, "verified": False}
    to_check = (title + header[:len(header) - len(sign) - 1] + poster).encode("latin-1", "replace")
    signature = unprepare_b64(sign)
    if keyid == 7:  # self-signed: hashcash on the message id, the spotter's own key in the header
        spot["verified"] = hashcash_ok(msgid)
        if spot["verified"] and rsa_verify(to_check, signature, pubkey):
            spot["spotterid"] = spotter_id(pubkey)
    elif keyid in RSA_KEYS:
        if keyid == 2 and len(pubkey) > 50:  # a spotter removing their own spot ("personal dispose")
            spot["personal"] = True
            spot["verified"] = hashcash_ok(msgid)
            if spot["verified"] and rsa_verify(to_check, signature, pubkey):
                spot["spotterid"] = spotter_id(pubkey)
        else:
            spot["verified"] = rsa_verify(to_check, signature, RSA_KEYS[keyid])
    if spot["verified"] and user_sig and pubkey.strip("="):
        # newer spots: the spotter also signed the message id with their own key
        spot["spotterid"] = spotter_id(pubkey)
        spot["verified"] = rsa_verify(f"<{msgid}>".encode("latin-1", "replace"), user_sig, pubkey)
    if not spot["verified"]:
        return None
    words = title.split(" ")
    if keyid == 2 and len(words) > 1 and words[0].lower() in COMMANDS:
        spot["command"] = (words[0].lower(), words[1].strip("<>"))
    spot["title"], spot["tag"], spot["poster"] = _text(title), _text(tag), _text(poster)
    return spot


# ---------- categories ----------
GENRES = ["Action", "Adventure", "Animation", "Cabaret", "Comedy", "Crime", "Documentary", "Drama", "Family",
          "Fantasy", "Arthouse", "Television", "Horror", "Music", "Musical", "Mystery", "Romance",
          "Science Fiction", "Sport", "Short movie", "Thriller", "War", "Western"]
_EROTIC = {23, 24, 25, 26, *range(72, 90)}


def _type(hcat, sub) -> int:
    """Spotnet's z subcategory (0 movie, 1 series, 2 book, 3 erotica, 4 picture), derived when missing
    the way Spotweb's SpotCategories::createSubcatZ does."""
    if sub.get("z"):
        return sub["z"][0]
    if hcat != 0:
        return 0
    z = None
    for letter in "abd":
        for n in sub.get(letter, []):
            if letter == "d" and n in _EROTIC:
                z = 3
            elif (letter, n) in (("b", 4), ("d", 11)):
                z = 1
            elif letter == "a" and n in (5, 11):
                z = 2
            elif letter == "a" and n in (12, 13):
                z = 4
            elif z is None:
                z = 0
    return z or 0


def spot_category(hcat: int, sub: dict, title: str = "") -> int:
    """Spotnet category -> Newznab category (after Spotweb's SpotPage_newznabapi tables)."""
    a, z = set(sub.get("a", [])), _type(hcat, sub)
    if hcat == 0:  # image
        if z == 2 or a & {5, 11}:
            return 7020
        if z == 3:
            return 6000
        if z == 4:
            return 7000
        base = 5000 if z == 1 else 2000
        if 15 in a or UHD_RE.search(title):
            return base + 45
        if a & {4, 6, 7, 8, 9, 14} or HD_RE.search(title):
            return base + 40
        return base + 30
    if hcat == 1:  # sound
        if z == 3:
            return 3030
        return 3040 if a & {2, 4, 5, 7, 8} else 3010
    if hcat == 2:  # games
        if a & {0, 1, 2}:
            return 4050
        if a & {13, 14, 15}:
            return 4000
        return 1000
    if hcat == 3:  # applications
        return 4030 if a == {1} else 4000
    return 7000


def spot_info(hcat: int, sub: dict, title: str) -> dict:
    """release_info() of the title, completed with what the spot's subcategories say."""
    info = release_info(title)
    if hcat != 0:
        return {**info, "genres": None}
    a, b, c = set(sub.get("a", [])), set(sub.get("b", [])), set(sub.get("c", []))

    def merge(have, extra):
        out = [x for x in (have or "").split(", ") if x]
        out += [x for x in extra if x not in out]
        return ", ".join(out) or None

    subs = (["Dutch"] if c & {1, 2, 6} else []) + (["English"] if c & {3, 4, 7} else [])
    langs = [name for n, name in ((11, "Dutch"), (10, "English"), (12, "German"), (13, "French"),
                                  (14, "Spanish"), (15, "Asian")) if n in c]
    info["subtitles"] = merge(info["subtitles"], subs)
    info["languages"] = merge(info["languages"], langs)
    if not info["source"]:
        info["source"] = next((s for cond, s in ((11 in b, "WEB-DL"), (12 in b, "WEBRip"), (6 in a, "BluRay"),
                                                  (4 in b, "HDTV"), (bool(a & {3, 10}), "DVD"),
                                                  (bool(b & {0, 7, 8, 9}), "CAM")) if cond), None)
    if not info["resolution"] and 15 in a:
        info["resolution"] = "2160p"
    genres = [GENRES[n] for n in sub.get("d", []) if n < len(GENRES)]
    return {**info, "genres": ", ".join(dict.fromkeys(genres)) or None}


def _guid(msgid):
    return hashlib.sha1(f"spot|{msgid}".encode()).hexdigest()


def make_release(spot: dict, posted: datetime) -> Release:
    title = spot["title"][:512]
    hcat, sub = spot["category"], spot["subcats"]
    cat = spot_category(hcat, sub, title)
    clean, year = extract_title(re.sub(r"[()\[\]{}]", " ", title))
    season = episode = None
    if 5000 <= cat < 6000:
        _, season, episode = classify(title)
    return Release(
        guid=_guid(spot["msgid"]), name=title, searchname=searchname(title)[:512], group_name=SPOT_GROUP,
        poster=spot["poster"][:255], posted=posted, size=spot["size"], category=cat, season=season,
        episode=episode, files=1, files_data=[], title=clean, year=year, info_at=datetime.utcnow(),
        spot_msgid=spot["msgid"], spot_tag=spot["tag"][:128] or None, spotter_id=spot["spotterid"] or None,
        **spot_info(hcat, sub, title),
    )


# ---------- full spot (HEAD) and NZB ----------
def _headers(lines: list[bytes]) -> list[tuple[str, str]]:
    """[(lowercase name, value)] with values as latin-1 str; folded lines joined."""
    out = []
    for raw in lines:
        line = raw.decode("latin-1")
        if line[:1] in (" ", "\t") and out:
            out[-1] = (out[-1][0], out[-1][1] + line)
        elif ":" in line:
            name, _, value = line.partition(":")
            out.append((name.strip().lower(), value.removeprefix(" ")))
    return out


def _cdata(xml: str, names) -> str:
    """Some clients post unescaped text in these elements (Spotweb: correctElmContents)."""
    for name in names:
        xml = re.sub(rf"(<{name}>)(?!<!\[CDATA\[)(.*?)(</{name}>)", r"\1<![CDATA[\2]]>\3", xml,
                     flags=re.DOTALL | re.IGNORECASE)
    return xml


def _ubb(text: str) -> str:
    text = re.sub(r"\[br\]", "\n", text, flags=re.IGNORECASE)
    text = re.sub(r"\[/?(b|i|u|s|center|left|right|quote|size(=\d+)?|color(=[#\w]+)?)\]", "", text, flags=re.IGNORECASE)
    return text.strip()


def parse_full(header_lines: list[bytes]) -> dict:
    """HEAD of a spot -> description, website, image url, tag and the NZB's article ids."""
    xml = "".join(v for k, v in _headers(header_lines) if k == "x-xml")
    raw = xml.encode("latin-1")
    try:
        xml = raw.decode("utf-8")
    except UnicodeDecodeError:
        xml = raw.decode("latin-1")
    if len(xml) > 50 * 1024:
        return {}
    xml = xml.replace("spot.net></Segment>", "spot.net</Segment>").replace("spot.ne</Segment>", "spot.net</Segment>")
    xml = re.sub(r"[\x00-\x08\x0b\x0c\x0e-\x1f]", "", xml)
    xml = _cdata(xml, ("Title", "Description", "Image", "Tag", "Website"))
    out = {}
    try:
        root = ET.fromstring(xml)
        post = root.find("Posting")
        post = post if post is not None else root

        def txt(name):
            el = post.find(name)
            return (el.text or "").strip() if el is not None else ""

        out["description"] = _ubb(txt("Description"))
        out["website"] = txt("Website")
        out["tag"] = txt("Tag")
        img = post.find("Image")
        if img is not None and img.find("Segment") is None:
            out["image"] = (img.text or "").strip()
        out["nzb"] = [(s.text or "").strip() for s in post.findall("NZB/Segment") if (s.text or "").strip()]
    except ET.ParseError:
        nzb = re.search(r"<NZB>(.*?)</NZB>", xml, re.DOTALL)
        out["nzb"] = re.findall(r"<Segment>([^<]+)</Segment>", nzb[1]) if nzb else []
        desc = re.search(r"<Description>(?:<!\[CDATA\[)?(.*?)(?:\]\]>)?</Description>", xml, re.DOTALL)
        out["description"] = _ubb(desc[1]) if desc else ""
    if any(not m or "<" in m or ">" in m for m in out.get("nzb", [])):
        out["nzb"] = []  # Spotweb: one bad message id and the NZB is not used
    return out


def apply_full(rel: Release, full: dict):
    rel.spot_full_at = datetime.utcnow()
    if full.get("description"):
        rel.spot_description = full["description"][:20000]
    if full.get("nzb"):
        rel.spot_nzb = full["nzb"]
    if full.get("website", "").startswith(("http://", "https://")) and not rel.website:
        rel.website = full["website"][:512]
    if full.get("image", "").startswith(("http://", "https://")) and not rel.poster_url:
        rel.poster_url = full["image"][:512]


_UNSPECIAL = {b"A": b"\0", b"B": b"\r", b"C": b"\n", b"D": b"="}


def decode_nzb(bodies: list[list[bytes]]) -> bytes:
    """Bodies of the NZB articles -> NZB XML (Spotweb: unspecialZipStr + gzinflate)."""
    data = b"".join(b"".join(lines) for lines in bodies)
    data = re.sub(rb"=([ABCD])", lambda m: _UNSPECIAL[m[1]], data)
    for wbits in (-15, 47):  # raw deflate as Spotnet posts it; zlib/gzip just in case
        try:
            d = zlib.decompressobj(wbits)
            out = d.decompress(data, MAX_NZB)
            if d.unconsumed_tail:
                raise ValueError("NZB too large")
            return out
        except zlib.error:
            continue
    if data.lstrip()[:5] in (b"<?xml", b"<nzb ", b"<!DOC"):
        return data
    raise ValueError("NZB could not be decoded")


def _local(tag):
    return tag.rsplit("}", 1)[-1]


def parse_nzb(xml: bytes) -> list[dict]:
    """NZB -> files_data (with the NZB's own subject, poster, date and groups per file)."""
    root = ET.fromstring(xml)
    files = []
    for f in root:
        if _local(f.tag) != "file":
            continue
        subject = f.get("subject", "")
        m = re.search(r'"([^"]+)"', subject)
        groups = [g.text.strip() for el in f if _local(el.tag) == "groups" for g in el if g.text]
        parts = []
        for el in f:
            if _local(el.tag) != "segments":
                continue
            for s in el:
                if s.text and s.text.strip():
                    parts.append([_int(s.get("number"), 1), s.text.strip(), _int(s.get("bytes"))])
        parts.sort()
        files.append({"name": (m[1] if m else subject)[:255] or "file", "total": len(parts), "parts": parts,
                      "subject": subject, "poster": f.get("poster"), "date": _int(f.get("date")) or None,
                      "groups": groups or [NZB_GROUP]})
    return files


def ensure_nzb(db, rel: Release, conn=None):
    """Download a spot's NZB into rel.files_data (once). Raises LookupError/ValueError when it can't."""
    if rel.files_data or not rel.spot_msgid:
        return
    own = conn is None
    if own:
        if not scanner.HOST:
            raise LookupError("NNTP_HOST is not set")
        conn = scanner.NNTP(scanner.HOST, scanner.PORT, scanner.USER, scanner.PASS, scanner.USE_SSL, compress=False)
    try:
        if not rel.spot_nzb:
            head = conn.head(rel.spot_msgid)
            if head is None:
                raise LookupError("spot is no longer on the server")
            apply_full(rel, parse_full(head))
        if not rel.spot_nzb:
            raise LookupError("spot has no NZB")
        bodies = []
        for msgid in rel.spot_nzb:
            body = conn.body(msgid)
            if body is None:
                raise LookupError(f"NZB article <{msgid}> is not on the server")
            bodies.append(body)
        files = parse_nzb(decode_nzb(bodies))
        if not files:
            raise ValueError("NZB has no files")
    finally:
        if own:
            conn.close()
    rel.files_data = files
    rel.files = sum(1 for f in files if not f["name"].lower().endswith(".par2")) or 1
    rel.size = sum(p[2] for f in files for p in f["parts"]) or rel.size
    db.commit()


# ---------- pulling ----------
def _state(db, name) -> SpotnetState:
    st = db.get(SpotnetState, name)
    if st is None:
        st = SpotnetState(name=name, group=GROUPS[name], last_article=0, found=0)
        db.add(st)
    elif st.group != GROUPS[name]:  # group changed in the settings: start over there
        st.group, st.last_article = GROUPS[name], 0
    return st


def _overview(lines):
    """XOVER lines -> [(subject, from, date, msgid, references)] (raw latin-1 strings)."""
    out = []
    for line in lines:
        f = line.split("\t")
        if len(f) >= 5:
            out.append((f[1], f[2], f[3], f[4].strip().strip("<>"), f[5] if len(f) > 5 else ""))
    return out


def _known(db, col, values) -> set:
    values, out = list(values), set()
    for i in range(0, len(values), 500):
        out |= set(db.scalars(select(col).where(col.in_(values[i:i + 500]))))
    return out


def _remove_spots(db, msgids, reason):
    """Remove spots (and their comments) and remember not to index them again."""
    msgids = set(msgids) - _known(db, SpotBlock.msgid, msgids)
    if not msgids:
        return 0
    now = datetime.utcnow()
    for m in msgids:
        db.add(SpotBlock(msgid=m, reason=reason[:64], at=now))
    ids = list(msgids)
    n = 0
    for i in range(0, len(ids), 500):
        chunk = ids[i:i + 500]
        n += db.execute(delete(Release).where(Release.spot_msgid.in_(chunk))).rowcount or 0
        db.execute(delete(SpotComment).where(SpotComment.spot_msgid.in_(chunk)))
        db.execute(delete(SpotComment).where(SpotComment.msgid.in_(chunk)))  # a moderated comment
    return n


def store_spots(db, lines, since=None) -> int:
    since = since or datetime.utcnow() - timedelta(days=DAYS or 36500)
    spots, commands = [], []
    for subject, from_, date, msgid, _ in _overview(lines):
        sp = parse_header(subject, from_, msgid)
        if not sp:
            continue
        sp["posted"] = min(scanner.parse_date(date), datetime.utcnow())
        if sp.get("command"):
            commands.append(sp)
        elif sp["keyid"] != 2 and sp["posted"] >= since:
            spots.append(sp)
    ids = [s["msgid"] for s in spots]
    skip = _known(db, Release.spot_msgid, ids) | _known(db, SpotBlock.msgid, ids)
    added = 0
    for sp in spots:
        if sp["msgid"] not in skip:
            skip.add(sp["msgid"])
            rel = make_release(sp, sp["posted"])
            if not scanner.IMPORT_ADULT and 6000 <= rel.category < 7000:
                continue  # IMPORT_ADULT=0, like Spottarr's IMPORTADULTCONTENT=false
            db.add(rel)
            added += 1
    db.flush()
    for cmd in commands:
        _, target = cmd["command"]
        if cmd["personal"]:
            # only the spotter themselves, and within 5 days of the spot (Spotweb: removeInvalidDisposes)
            rel = db.scalar(select(Release).where(Release.spot_msgid == target))
            if not rel or not cmd["spotterid"] or rel.spotter_id != cmd["spotterid"] \
                    or abs(cmd["posted"] - rel.posted) > timedelta(days=5):
                continue
            _remove_spots(db, [target], "removed by the spotter")
        else:
            _remove_spots(db, [target], "removed by a moderator")
    return added


def _comment_ref(msgid):
    """'abc.7.1.2@spot.net' -> ('abc@spot.net', 7): the spot it is about and its rating (0 = none)."""
    at = msgid.find("@")
    if at < 0:
        return None, 0
    parts = msgid.split(".")
    rating = _int(parts[1]) if len(parts) == 5 and parts[1].isdigit() else 0
    return parts[0].split("@")[0] + msgid[at:], rating if 1 <= rating <= 10 else 0


def store_comments(db, lines) -> int:
    found = []
    for _subject, from_, date, msgid, _ in _overview(lines):
        ref, rating = _comment_ref(msgid)
        if ref:
            found.append((msgid, ref, rating, date, from_))
    spots = _known(db, Release.spot_msgid, {f[1] for f in found})
    have = _known(db, SpotComment.msgid, [f[0] for f in found if f[1] in spots])
    added = 0
    for msgid, ref, rating, date, from_ in found:
        if ref in spots and msgid not in have:
            have.add(msgid)
            poster = from_[:from_.find("<")].strip(_TRIM) if "<" in from_ else from_
            db.add(SpotComment(msgid=msgid, spot_msgid=ref, rating=rating, posted=scanner.parse_date(date),
                               poster=_text(poster)[:255]))
            added += 1
    return added


def store_reports(db, lines) -> int:
    found = {}
    for subject, from_, _, msgid, _ in _overview(lines):
        words = subject.split(" ")
        if len(words) > 2:
            found[msgid] = (words[1][1:-1], words[0][:32], from_[:255])
    have = _known(db, SpotReport.msgid, found)
    touched, added = set(), 0
    for msgid, (ref, keyword, reporter) in found.items():
        if msgid not in have and ref:
            db.add(SpotReport(msgid=msgid, spot_msgid=ref, keyword=_text(keyword), reporter=_text(reporter)))
            touched.add(ref)
            added += 1
    db.flush()
    _apply_reports(db, touched)
    return added


def _apply_reports(db, spot_msgids):
    over = []
    for ref in spot_msgids:
        n = db.scalar(select(func.count(func.distinct(SpotReport.reporter))).where(SpotReport.spot_msgid == ref)) or 0
        if REPORT_LIMIT and n >= REPORT_LIMIT:
            over.append(ref)
        else:
            for rel in db.scalars(select(Release).where(Release.spot_msgid == ref)):
                rel.spot_reports = n
    if over:
        _remove_spots(db, over, f"reported as spam ({REPORT_LIMIT}+ reporters)")


def _window(pool, st):
    """(first, last, start) of a group; start = first article of the last SPOTNET_DAYS on a first pull."""
    def run(c):
        c.current_group = None
        first, last = c.group(st.group)
        c.current_group = st.group
        start = None
        if not st.last_article and DAYS and last >= first:
            start = scanner.article_at(c, first, last, datetime.utcnow() - timedelta(days=DAYS))
        return first, last, start
    return pool.submit(run).result()


def _xover(pool, group, x, y, min_size=None):
    """XOVER x-y of a Spotnet group. A range that keeps timing out (providers are slow on old articles of the
    big free.usenet group) is fetched again as two halves, down to min_size; a piece that still fails is
    skipped with a warning, so one bad range can't stop the group at the same article on every pass."""
    min_size = min_size or max(100, scanner.BATCH // 16)
    try:
        return _xover_one(pool, group, x, y).result()
    except RuntimeError as e:  # 423: no articles in that range
        if not str(e).startswith("XOVER: 423"):
            raise
        return []
    except (OSError, EOFError) as e:
        if y - x + 1 <= min_size:
            log.warning("spotnet %s: skipping %d-%d after %s: %s", group, x, y, type(e).__name__, e)
            return []
        mid = (x + y) // 2
        log.info("spotnet %s: %d-%d failed (%s); fetching it in two halves", group, x, y, e)
        return _xover(pool, group, x, mid, min_size) + _xover(pool, group, mid + 1, y, min_size)


def _xover_one(pool, group, x, y):
    return pool.submit(lambda c: c.xover(x, y, encoding="latin-1"), group)


def pull_group(pool, db, name, store) -> int:
    """Read new articles of one Spotnet group with XOVER and hand each batch (in order) to store()."""
    st = _state(db, name)
    db.commit()
    try:
        first, last, start = _window(pool, st)
    except RuntimeError as e:  # e.g. 411 no such group
        st.last_error = str(e)[:255]
        db.commit()
        log.warning("%s: %s", st.group, e)
        return 0
    st.server_first, st.server_last, st.last_error = first, last, None
    if last < first or last == 0:
        st.scanned_at = datetime.utcnow()
        db.commit()
        return 0
    if st.last_article > last:
        st.last_article = 0
    a = st.last_article + 1 if st.last_article else (start or max(first, last - scanner.INITIAL))
    ranges = deque((x, min(x + scanner.BATCH - 1, last)) for x in range(a, last + 1, scanner.BATCH))
    inflight = deque()
    total = 0
    scanner._set("scanner", state=f"spotnet: {name}", group=st.group, article_from=a, article_to=last,
                 article=a - 1)
    try:
        while ranges or inflight:
            while ranges and len(inflight) < max(2, pool.size):
                x, y = ranges.popleft()
                inflight.append((x, y, _xover_one(pool, st.group, x, y)))
            x, y, fut = inflight.popleft()
            try:
                lines = fut.result()
            except RuntimeError as e:  # 423: no articles in that range
                if not str(e).startswith("XOVER: 423"):
                    raise
                lines = []
            except (OSError, EOFError) as e:  # timed out twice: split the range instead of failing the group
                log.info("spotnet %s: %d-%d failed (%s); fetching it in two halves", st.group, x, y, e)
                mid = (x + y) // 2
                lines = _xover(pool, st.group, x, mid) + _xover(pool, st.group, mid + 1, y)
            n = store(db, lines)
            total += n
            st.found = (st.found or 0) + n
            st.last_article = y
            db.commit()
            scanner._set("scanner", article=y)
            log.info("spotnet %s: %d/%d, %d new", st.group, y, last, n)
    except Exception as e:
        db.rollback()
        st = _state(db, name)
        st.last_error = f"{type(e).__name__}: {e}"[:255]
        db.commit()
        raise
    finally:
        for *_, fut in inflight:
            fut.cancel()
    st.scanned_at = datetime.utcnow()
    db.commit()
    return total


def fetch_full(pool, db, limit=FULL_PER_PASS) -> int:
    """Read the full spot (HEAD) of the newest spots that don't have it yet."""
    if limit <= 0:
        return 0
    rels = db.scalars(select(Release).where(Release.spot_msgid.is_not(None), Release.spot_full_at.is_(None))
                      .order_by(Release.posted.desc()).limit(limit)).all()
    futs = [(r, pool.submit(lambda c, m=r.spot_msgid: c.head(m))) for r in rels]
    done = 0
    for r, fut in futs:
        try:
            head = fut.result()
        except Exception as e:
            log.warning("full spot %s: %s", r.spot_msgid, e)
            continue
        apply_full(r, parse_full(head) if head else {})
        done += 1
    db.commit()
    return done


def _user_key(value: str):
    m = re.search(r"<Modulus>([^<]+)</Modulus>", value)
    e = re.search(r"<Exponent>([^<]+)</Exponent>", value)
    return (m[1].strip(), e[1].strip() if e else EXPONENT) if m else None


def verify_comment(msgid: str, headers: list[bytes], body: list[bytes]):
    """-> (verified, spotter id, poster) for a comment article (Spotweb: Services_Signing_Base::verifyComment)."""
    sig, key, from_name = "", None, ""
    for name, value in _headers(headers):
        if name == "x-user-signature":
            sig = unprepare_b64(value.strip())
        elif name == "x-user-key":
            key = _user_key(value)
        elif name == "from":
            from_name = value[:value.find("<")].strip(_TRIM) if "<" in value else value.strip(_TRIM)
    if not sig or not key:
        return False, None, from_name
    # Spotweb converts the From name from UTF-8 to ISO-8859-1 before checking
    name_bytes = _text(from_name).encode("latin-1", "replace")
    head = f"<{msgid}>".encode("latin-1", "replace")
    ok = rsa_verify(head, sig, *key) or rsa_verify(head + b"\r\n".join(body) + b"\r\n" + name_bytes, sig, *key)
    return ok, spotter_id(key[0]) if ok else None, from_name


def fetch_comments(pool, db, limit=COMMENTS_PER_PASS) -> int:
    """Read and verify the newest comments not read yet; update their spots' comment count and rating."""
    if limit <= 0:
        return 0
    rows = db.scalars(select(SpotComment).where(SpotComment.verified.is_(None))
                      .order_by(SpotComment.posted.desc()).limit(limit)).all()
    futs = [(c, pool.submit(lambda conn, m=c.msgid: conn.article(m))) for c in rows]
    touched = set()
    for com, fut in futs:
        try:
            art = fut.result()
        except Exception as e:
            log.warning("comment %s: %s", com.msgid, e)
            continue
        touched.add(com.spot_msgid)
        if not art:
            com.verified = False
            continue
        ok, sid, poster = verify_comment(com.msgid, *art)
        com.verified, com.spotter_id = ok, sid
        if ok:
            text = b"\n".join(art[1]).decode("utf-8", "replace") if art[1] else ""
            com.body = _ubb(text)[:10240]
            com.poster = _text(poster)[:255] or com.poster
    db.flush()
    update_counts(db, touched)
    db.commit()
    return len(futs)


def update_counts(db, spot_msgids):
    for ref in spot_msgids:
        n = db.scalar(select(func.count()).where(SpotComment.spot_msgid == ref, SpotComment.verified.is_(True)))
        rated = db.scalar(select(func.avg(SpotComment.rating)).where(
            SpotComment.spot_msgid == ref, SpotComment.verified.is_(True), SpotComment.rating > 0))
        for rel in db.scalars(select(Release).where(Release.spot_msgid == ref)):
            rel.spot_comments = n or None
            rel.spot_rating = round(rated, 1) if rated else None


def pull(pool, db, summary=None) -> dict:
    """One Spotnet round: reports, spots, comments, then full spots and comment articles."""
    out = {}
    t0 = time.monotonic()
    steps = [("reports", lambda: pull_group(pool, db, "reports", store_reports)),
             ("spots", lambda: pull_group(pool, db, "spots", store_spots))]
    if COMMENTS_PER_PASS > 0:
        steps.append(("comments", lambda: pull_group(pool, db, "comments", store_comments)))
    steps.append(("full spots", lambda: (scanner._set("scanner", state="spotnet: full spots", group=None),
                                         fetch_full(pool, db))[1]))
    if COMMENTS_PER_PASS > 0:
        steps.append(("comment articles", lambda: (scanner._set("scanner", state="spotnet: comments", group=None),
                                                   fetch_comments(pool, db))[1]))
    for name, step in steps:
        try:
            out[name] = step()
        except Exception as e:
            db.rollback()
            log.warning("spotnet %s failed: %s", name, e)
            if summary is not None:
                summary["errors"].append(f"spotnet {name}: {type(e).__name__}: {e}")
    log.info("spotnet: %s in %.0fs", out, time.monotonic() - t0)
    if summary is not None:
        summary["spotnet"] = out
        summary["releases"] += out.get("spots", 0) or 0
    return out


def status(db) -> dict:
    states = {s.name: s for s in db.scalars(select(SpotnetState))}
    groups = []
    for name, group in GROUPS.items():
        if name == "comments" and COMMENTS_PER_PASS <= 0:
            continue
        s = states.get(name)
        groups.append({"name": name, "group": group, "last_article": s.last_article if s else 0,
                       "server_last": s.server_last if s else None, "found": s.found if s else 0,
                       "scanned_at": s.scanned_at.isoformat() + "Z" if s and s.scanned_at else None,
                       "error": s.last_error if s else None})
    return {"enabled": enabled(), "nzb_group": NZB_GROUP, "days": DAYS, "report_limit": REPORT_LIMIT,
            "spots": db.scalar(select(func.count()).select_from(Release).where(Release.spot_msgid.is_not(None))) or 0,
            "blocked": db.scalar(select(func.count()).select_from(SpotBlock)) or 0, "groups": groups}
