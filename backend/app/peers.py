"""A shared index between nzbforge installs.

Every install reads other newsgroups and other Telegram channels; with sharing on they can search
what any of them found. What is shared are names and pointers - the release name, its size and
category, the message-ids an NZB is built from, the Telegram post a file is in - never files, and
nothing about who downloads what.

    SHARE=1                       this install answers GET /share/v1/releases (for users with an API key)
    PEERS=https://a:8000#KEY,...  the installs this one pulls from, each with an API key it gave you

Only releases found here are handed on (not ones taken from a peer), only in SHARE_CATEGORIES, and
never ones whose name matches SHARE_BLOCK. The same rules apply to what comes in.
"""
import hashlib
import json
import logging
import os
import re
import urllib.parse
import urllib.request
from datetime import datetime

from sqlalchemy import select

from .models import Peer, Release
from .parse import release_info, searchname
from .telegram import NAME_RX

log = logging.getLogger("nzbforge.peers")

SHARE = os.getenv("SHARE", "0") == "1"
EVERY = int(os.getenv("PEER_EVERY", "900"))
CATEGORIES = [int(c) for c in os.getenv("SHARE_CATEGORIES", "2000,3000,5000,7000").split(",") if c.strip().isdigit()]
BLOCK = re.compile(os.getenv("SHARE_BLOCK", "") or r"(?!x)x", re.I)  # default: matches nothing
MAX_PARTS = 200_000
MSGID_RX = re.compile(r"^<?[^\s<>]{3,250}>?$")
FIELDS = ("guid", "name", "group_name", "poster", "size", "category", "season", "episode", "files", "files_data",
          "title", "year", "imdbid", "tvdbid", "tmdbid", "origin", "origin_ref")


def peers():
    """[(url, key)] from PEERS."""
    out = []
    for item in os.getenv("PEERS", "").split(","):
        url, _, key = item.strip().partition("#")
        if url.startswith(("http://", "https://")) and key:
            out.append((url.rstrip("/"), key))
    return out


def shareable(category, name):
    return any(c <= category < c + 1000 if c % 1000 == 0 else category == c for c in CATEGORIES) \
        and not BLOCK.search(name or "")


def export(db, after_id=0, limit=200):
    """Releases found by this install, after release id `after_id`, oldest first."""
    rows = db.scalars(select(Release).where(Release.id > after_id, Release.shared_from.is_(None),
                                            (Release.origin.is_(None)) | (Release.origin != "archive"))
                      .order_by(Release.id).limit(limit)).all()
    out = []
    for r in rows:
        if shareable(r.category, r.name):
            d = {f: getattr(r, f) for f in FIELDS}
            d["posted"] = r.posted.isoformat()
            out.append(d)
    return {"releases": out, "next": rows[-1].id if rows else after_id}


def _valid_files(files_data):
    if not isinstance(files_data, list) or not files_data:
        return False
    parts = 0
    for f in files_data:
        if not isinstance(f, dict) or not isinstance(f.get("name"), str) or not isinstance(f.get("total"), int):
            return False
        for p in f.get("parts") or []:
            if not (isinstance(p, list) and len(p) == 3 and isinstance(p[0], int) and isinstance(p[1], str)
                    and isinstance(p[2], int) and MSGID_RX.match(p[1])):
                return False
            parts += 1
    return 0 < parts <= MAX_PARTS


def _clean(d, peer_url):
    """A release from a peer as Release fields, or None when it is not acceptable."""
    try:
        name, cat = str(d["name"])[:512], int(d["category"])
        origin = d.get("origin")
        if origin not in (None, "usenet", "telegram") or not shareable(cat, name):
            return None
        ref = d.get("origin_ref")
        if origin == "telegram":
            if not (isinstance(ref, dict) and NAME_RX.match(str(ref.get("channel", ""))) and str(ref.get("msg", "")).isdigit()):
                return None
            ref = {"channel": ref["channel"], "msg": int(ref["msg"]), "file": str(ref.get("file") or "")[:255] or None}
        else:
            ref = None
        if not _valid_files(d.get("files_data")):
            return None
        guid = str(d.get("guid") or "")
        if not re.fullmatch(r"[0-9a-f]{40}", guid):
            guid = hashlib.sha1(f"peer|{d.get('group_name')}|{d.get('poster')}|{name}".encode()).hexdigest()
        out = {
            "guid": guid, "name": name, "searchname": searchname(name), "group_name": str(d["group_name"])[:255],
            "poster": str(d.get("poster") or "")[:255], "posted": datetime.fromisoformat(str(d["posted"])[:26]),
            "size": max(0, int(d.get("size") or 0)), "category": cat, "files": max(1, int(d.get("files") or 1)),
            "files_data": d["files_data"], "origin": origin, "origin_ref": ref,
            "shared_from": urllib.parse.urlsplit(peer_url).hostname, "info_at": datetime.utcnow(),
            **release_info(name),
        }
        for k in ("season", "episode", "year", "tvdbid", "tmdbid"):
            v = d.get(k)
            out[k] = int(v) if isinstance(v, int) or (isinstance(v, str) and v.isdigit()) else None
        out["title"] = str(d["title"])[:512] if d.get("title") else None
        out["imdbid"] = d["imdbid"] if isinstance(d.get("imdbid"), str) and re.fullmatch(r"tt\d{1,10}", d["imdbid"]) else None
        return out
    except (KeyError, TypeError, ValueError):
        return None


def _fetch(url, key, after_id, limit=500):
    req = urllib.request.Request(f"{url}/share/v1/releases?after_id={after_id}&limit={limit}",
                                 headers={"X-Api-Key": key, "Accept": "application/json",
                                          "User-Agent": "nzbforge-peer"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)


def pull(db, url, key, fetch=_fetch, max_pages=20):
    """Take what a peer found since last time; returns how many new releases."""
    peer = db.scalar(select(Peer).where(Peer.url == url))
    if peer is None:
        peer = Peer(url=url)
        db.add(peer)
        db.commit()
    new = kept = 0
    try:
        for _ in range(max_pages):
            body = fetch(url, key, peer.after_id)
            items = body.get("releases") or []
            for d in items:
                rel = _clean(d, url)
                if rel and not db.scalar(select(Release.id).where(Release.guid == rel["guid"])):
                    db.add(Release(**rel))
                    new += 1
            nxt = int(body.get("next") or peer.after_id)
            if nxt <= peer.after_id:
                break
            peer.after_id = nxt
            db.commit()
            kept = new
        peer.last_error = None
        kept = new
    except Exception as e:
        db.rollback()
        peer.last_error = str(e)[:255]
        log.warning("peer %s: %s", url, e)
    peer.pulled_at, peer.received = datetime.utcnow(), peer.received + kept
    db.commit()
    if kept:
        log.info("peer %s: %d new releases", url, kept)
    return kept


def pull_all(db, fetch=_fetch):
    return sum(pull(db, url, key, fetch) for url, key in peers())
