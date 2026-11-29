"""Public Telegram channels as a source.

Reading: each channel in TELEGRAM_CHANNELS (or added in the UI) is read through Telegram's own web
preview, https://t.me/s/<name> - a web page, so no account is needed. Every post with a file whose
name reads like a release (a film, an episode, music, a book) becomes a release with origin
"telegram". Videos without a file name are taken when their caption reads like one.

Fetching: the web preview does not hand out files. Fetching one (direct.py) needs your own Telegram
account: TELEGRAM_API_ID / TELEGRAM_API_HASH (from https://my.telegram.org) and a session string from
`python -m app.cli telegram-login`.

Idea and approach after tgarr (MIT, https://github.com/tgarrpro/tgarr).
"""
import asyncio
import hashlib
import html
import logging
import os
import re
import urllib.request
from datetime import datetime, timezone

from sqlalchemy import select

from .models import Release, TelegramChannel
from .parse import categorize, extract_title, release_info, searchname

log = logging.getLogger("nzbforge.telegram")

CHANNELS = [c.strip().lstrip("@") for c in os.getenv("TELEGRAM_CHANNELS", "").split(",") if c.strip()]
EVERY = int(os.getenv("TELEGRAM_EVERY", "1800"))
BACKFILL_PAGES = int(os.getenv("TELEGRAM_BACKFILL_PAGES", "25"))  # ~20 posts a page, first read only
API_ID = os.getenv("TELEGRAM_API_ID", "")
API_HASH = os.getenv("TELEGRAM_API_HASH", "")
SESSION = os.getenv("TELEGRAM_SESSION", "")
PREVIEW = os.getenv("TELEGRAM_PREVIEW_URL", "https://t.me").rstrip("/")
UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36"
NAME_RX = re.compile(r"^[A-Za-z][A-Za-z0-9_]{3,31}$")

_WRAP = re.compile(r'(?=<div class="tgme_widget_message_wrap)')
_POST = re.compile(r'data-post="([^"/]+)/(\d+)"')
_TIME = re.compile(r'<time[^>]+datetime="([^"]+)"')
_TEXT = re.compile(r'<div class="tgme_widget_message_text[^"]*"[^>]*>(.*?)</div>', re.S)
_DOC = re.compile(r'<a class="tgme_widget_message_document_wrap[^"]*" href="https?://t\.me/[^/"]+/(\d+)[^"]*"'
                  r'.*?tgme_widget_message_document_title[^>]*>(.*?)</div>'
                  r'.*?tgme_widget_message_document_extra[^>]*>(.*?)</div>', re.S)
_VIDEO = re.compile(r'<a class="tgme_widget_message_video_player[^"]*" href="https?://t\.me/[^/"]+/(\d+)[^"]*"', re.S)
_TITLE = re.compile(r'<meta property="og:title" content="([^"]*)"')
_SIZE = re.compile(r"([\d.,]+)\s*([KMGT]?B)\b", re.I)
_UNITS = {"B": 1, "KB": 1 << 10, "MB": 1 << 20, "GB": 1 << 30, "TB": 1 << 40}
_TAGS = re.compile(r"<[^>]+>")
KEEP_EXT = {"mkv", "mp4", "avi", "m4v", "webm", "ts", "flac", "mp3", "m4a", "m4b", "epub", "mobi", "azw3", "pdf",
            "cbz", "cbr", "rar", "zip", "7z"}
RELEASE_LIKE = re.compile(r"\b(19|20)\d{2}\b|\bS\d{1,2}E\d{1,3}\b|\b(720|1080|2160)p\b", re.I)


def text_of(fragment):
    s = re.sub(r"<br\s*/?>", "\n", fragment or "", flags=re.I)
    return html.unescape(_TAGS.sub("", s)).replace("\xa0", " ").strip()


def parse_size(s):
    m = _SIZE.search(s or "")
    if not m:
        return 0
    try:
        return int(float(m.group(1).replace(",", ".")) * _UNITS[m.group(2).upper()])
    except (ValueError, KeyError):
        return 0


def parse_page(page):
    """One t.me/s page -> (channel title, [post]), oldest first. A post: {id, date, text, files: [{msg,
    name, size}], videos: [msg]}."""
    title = _TITLE.search(page)
    posts = []
    for chunk in _WRAP.split(page)[1:]:
        m = _POST.search(chunk)
        if not m:
            continue
        t = _TIME.search(chunk)
        try:
            date = datetime.fromisoformat(t.group(1)).astimezone(timezone.utc).replace(tzinfo=None) if t else None
        except ValueError:
            date = None
        text = _TEXT.search(chunk)
        posts.append({
            "id": int(m.group(2)), "date": date, "text": text_of(text.group(1)) if text else "",
            "files": [{"msg": int(d[0]), "name": text_of(d[1]), "size": parse_size(text_of(d[2]))}
                      for d in _DOC.findall(chunk)],
            "videos": [int(v) for v in _VIDEO.findall(chunk)],
        })
    posts.sort(key=lambda p: p["id"])
    return (html.unescape(title.group(1)) if title else None), posts


def fetch_page(name, before=None):
    url = f"{PREVIEW}/s/{name}" + (f"?before={before}" if before else "")
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept-Language": "en"})
    with urllib.request.urlopen(req, timeout=30) as r:
        if "/s/" not in r.geturl():  # Telegram does not preview this channel: it redirects to t.me/<name>
            raise ValueError("no web preview for this channel (private, or previews are off)")
        return r.read().decode("utf-8", "replace")


def releases_of(channel, post):
    """The releases one post holds: (guid, name, size, msg, file name or None)."""
    out = []
    for f in post["files"]:
        stem, _, ext = f["name"].rpartition(".")
        if ext.lower() not in KEEP_EXT or not stem:
            continue
        name = stem.strip()
        out.append((name, f["size"], f["msg"], f["name"], ext.lower()))
    if not out and post["videos"]:
        caption = (post["text"].splitlines() or [""])[0].strip()
        if caption and RELEASE_LIKE.search(caption):
            for i, v in enumerate(post["videos"]):
                out.append((caption if len(post["videos"]) == 1 else f"{caption} {i + 1}", 0, v, None, "mp4"))
    return [(hashlib.sha1(f"telegram|{channel}|{msg}".encode()).hexdigest(), name[:500], size, msg, fname, ext)
            for name, size, msg, fname, ext in out]


def store(db, channel, posts):
    """Add the releases of these posts; returns how many were new."""
    new = 0
    for post in posts:
        for guid, name, size, msg, fname, ext in releases_of(channel, post):
            if db.scalar(select(Release.id).where(Release.guid == guid)):
                continue
            cat, season, episode = categorize(name, {ext})
            if cat == 7000 and ext not in ("epub", "mobi", "azw3", "pdf", "cbz", "cbr", "flac", "mp3", "m4b"):
                continue  # neither film, series, music nor book
            title, year = extract_title(name)
            db.add(Release(guid=guid, name=name, searchname=searchname(name), group_name=f"telegram/{channel}",
                           poster=f"@{channel}", posted=post["date"] or datetime.utcnow(), size=size,
                           category=cat, season=season, episode=episode, files=1,
                           files_data=[{"name": fname or f"{name}.{ext}", "total": 1, "parts": [[1, "telegram", size]]}],
                           title=title, year=year, overview=post["text"][:2000] or None,
                           website=f"https://t.me/{channel}/{msg}", origin="telegram",
                           origin_ref={"channel": channel, "msg": msg, "file": fname}, info_at=datetime.utcnow(),
                           **release_info(name)))
            new += 1
    return new


def crawl(db, ch, fetch=fetch_page):
    """Read new posts of one channel: newest page first, going back until what was read before (or,
    the first time, BACKFILL_PAGES pages)."""
    before, pages, new, newest = None, 0, 0, ch.last_post
    first = ch.last_post == 0
    while pages < (BACKFILL_PAGES if first else 50):
        title, posts = parse_page(fetch(ch.name, before))
        pages += 1
        ch.title = (title or ch.title or "")[:255] or None
        fresh = [p for p in posts if p["id"] > ch.last_post]
        new += store(db, ch.name, fresh)
        if posts:
            newest = max(newest, posts[-1]["id"])
        if not posts or len(fresh) < len(posts) or posts[0]["id"] <= 1:
            break
        before = posts[0]["id"]
    ch.last_post, ch.scanned_at, ch.last_error = newest, datetime.utcnow(), None
    db.commit()
    return new


def sync_channels(db):
    """Channels named in TELEGRAM_CHANNELS are added once (removing one there does not delete it)."""
    have = set(db.scalars(select(TelegramChannel.name)))
    for name in CHANNELS:
        if NAME_RX.match(name) and name.lower() not in {h.lower() for h in have}:
            db.add(TelegramChannel(name=name))
    db.commit()


def crawl_all(db, fetch=fetch_page):
    sync_channels(db)
    total = 0
    for ch in db.scalars(select(TelegramChannel).where(TelegramChannel.active.is_(True))).all():
        try:
            n = crawl(db, ch, fetch)
            total += n
            log.info("telegram @%s: %d new releases (up to post %d)", ch.name, n, ch.last_post)
        except Exception as e:
            db.rollback()
            ch.last_error, ch.scanned_at = str(e)[:255], datetime.utcnow()
            db.commit()
            log.warning("telegram @%s: %s", ch.name, e)
    return total


def can_download():
    return bool(API_ID and API_HASH and SESSION)


def download(ref, dest_dir, progress=lambda done, total: None):
    """Fetch the file of one post with your own account (Telethon); returns its path."""
    if not can_download():
        raise RuntimeError("set TELEGRAM_API_ID, TELEGRAM_API_HASH and TELEGRAM_SESSION to fetch from Telegram")
    from telethon import TelegramClient
    from telethon.sessions import StringSession

    async def run():
        client = TelegramClient(StringSession(SESSION), int(API_ID), API_HASH)
        await client.connect()  # not start(): that would ask for a phone number on the console
        try:
            if not await client.is_user_authorized():
                raise RuntimeError("TELEGRAM_SESSION is not signed in (run: python -m app.cli telegram-login)")
            msg = await client.get_messages(ref["channel"], ids=int(ref["msg"]))
            if not msg or not msg.media:
                raise RuntimeError("the post or its file is gone")
            os.makedirs(dest_dir, exist_ok=True)
            name = ref.get("file") or (msg.file.name if msg.file and msg.file.name else f"{ref['msg']}{msg.file.ext or ''}")
            path = os.path.join(dest_dir, os.path.basename(name))
            await client.download_media(msg, file=path + ".part", progress_callback=progress)
            os.replace(path + ".part", path)
            return path
        finally:
            await client.disconnect()

    return asyncio.run(run())


def login():
    """Interactive: sign in once and print the session string for TELEGRAM_SESSION."""
    from telethon.sessions import StringSession
    from telethon.sync import TelegramClient
    api_id = API_ID or input("API id (from https://my.telegram.org): ").strip()
    api_hash = API_HASH or input("API hash: ").strip()
    with TelegramClient(StringSession(), int(api_id), api_hash) as client:
        print("\nTELEGRAM_SESSION=" + client.session.save())
        print("Keep it secret: it signs in as you. Put it in your .env with TELEGRAM_API_ID/TELEGRAM_API_HASH.")
