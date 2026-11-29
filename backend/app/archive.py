"""The Internet Archive (archive.org) as a source of films.

Nothing of the Archive is indexed ahead of time: a film search on /direct/api (Radarr) also asks the
Archive, and the films it has are stored as releases with origin "archive", so that t=get and the
download client (direct.py) can find them again. Anyone may download these items over plain HTTPS,
without an account.

    search(db, title, year, imdbid)   ask the Archive, store what matches, return the releases
    download(ref, dest, progress)     fetch the chosen file

Idea and approach after tgarr (MIT, https://github.com/tgarrpro/tgarr).
"""
import hashlib
import json
import logging
import os
import re
import threading
import time
import urllib.parse
import urllib.request
from datetime import datetime

from sqlalchemy import select

from .models import Release
from .parse import release_info, searchname

log = logging.getLogger("nzbforge.archive")

ENABLED = os.getenv("ARCHIVE_ORG", "0") == "1"
BASE = os.getenv("ARCHIVE_ORG_URL", "https://archive.org").rstrip("/")
UA = "nzbforge (+https://github.com/jwklijnsma/nzbforge)"
MAX_ITEMS = int(os.getenv("ARCHIVE_ORG_ITEMS", "5"))  # items looked at closely per search
MAX_BYTES = 16 << 30
CACHE_SECONDS = 3600
ID_RX = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$")
WEB_VIDEO = ("mp4", "m4v", "webm")
OTHER_VIDEO = ("mkv", "avi", "mpg", "mpeg", "mov", "ogv", "wmv")
SMALL_COPY = re.compile(r"(_64kb|_512kb|_small|\.ia)\.(mp4|ogv)$", re.I)

_cache, _cache_lock = {}, threading.Lock()


def _get_json(url, timeout=20):
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Accept": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.load(r)


def _words(s):
    return re.findall(r"[^\W_]+", (s or "").lower())


def _norm(s):
    return " ".join(_words(re.sub(r"^(the|a|an)\s+", "", (s or "").strip(), flags=re.I)))


def search_url(title, rows=25):
    words = " AND ".join(f'title:"{w}"' for w in _words(title)[:12])
    q = (f"({words}) AND " if words else "") + "mediatype:movies AND NOT access-restricted-item:true"
    params = [("q", q)] + [("fl[]", f) for f in ("identifier", "title", "year", "date", "creator", "item_size")]
    params += [("rows", str(rows)), ("sort[]", "downloads desc"), ("output", "json")]
    return f"{BASE}/advancedsearch.php?" + urllib.parse.urlencode(params)


def parse_search(body):
    docs = ((body or {}).get("response") or {}).get("docs") or []
    out = []
    for d in docs:
        ident = str(d.get("identifier") or "")
        if not ID_RX.match(ident):
            continue
        year = str(d.get("year") or d.get("date") or "")[:4]
        title = d.get("title")
        title = ", ".join(title) if isinstance(title, list) else str(title or ident)
        creator = d.get("creator")
        creator = (creator[0] if isinstance(creator, list) and creator else creator) or "archive.org"
        out.append({"id": ident, "title": title[:300], "year": int(year) if year.isdigit() else None,
                    "creator": str(creator)[:200]})
    return out


def is_the_film(found_title, found_year, title, year):
    """Same title (ignoring a leading article and punctuation), and, when both are known, the same year
    give or take one."""
    if _norm(found_title) != _norm(title):
        return False
    return not (year and found_year) or abs(found_year - year) <= 1


def pick_file(meta):
    """The one file worth fetching: the biggest original web-playable video, else the biggest other
    video, never the Archive's small derivative copies. {name, size, height} or None."""
    files = []
    for f in (meta or {}).get("files") or []:
        name = str(f.get("name") or "")
        ext = name.rsplit(".", 1)[-1].lower() if "." in name else ""
        if not name or name.startswith("__") or "/__" in name or SMALL_COPY.search(name):
            continue
        if ext not in WEB_VIDEO + OTHER_VIDEO:
            continue
        try:
            size = int(f.get("size") or 0)
        except ValueError:
            size = 0
        if size <= 0 or size > MAX_BYTES:
            continue
        try:
            height = int(f.get("height") or 0)
        except ValueError:
            height = 0
        files.append({"name": name, "size": size, "height": height, "ext": ext,
                      "original": f.get("source") == "original"})
    for exts in (WEB_VIDEO, OTHER_VIDEO):
        cand = [f for f in files if f["ext"] in exts]
        if cand:
            best = max(cand, key=lambda f: (f["original"], f["size"]))
            return {"name": best["name"], "size": best["size"], "height": best["height"]}
    return None


def quality(height):
    return "2160p" if height >= 2000 else "1080p" if height >= 1000 else "720p" if height >= 700 else "480p"


def release_name(title, year, height):
    words = re.findall(r"[^\W_]+", title)
    name = ".".join(w[:1].upper() + w[1:] for w in words) or "Film"
    return f"{name}{'.' + str(year) if year else ''}.{quality(height)}.WEBRip.x264-ARCHIVE"


def _cached(key, fn):
    now = time.monotonic()
    with _cache_lock:
        hit = _cache.get(key)
        if hit and now - hit[0] < CACHE_SECONDS:
            return hit[1]
    value = fn()
    with _cache_lock:
        _cache[key] = (now, value)
        if len(_cache) > 2000:
            _cache.pop(next(iter(_cache)))
    return value


def _store(db, item, f, imdbid=None):
    guid = hashlib.sha1(f"archive|{item['id']}|{f['name']}".encode()).hexdigest()
    rel = db.scalar(select(Release).where(Release.guid == guid))
    if rel:
        if imdbid and not rel.imdbid:
            rel.imdbid = imdbid
        return rel
    name = release_name(item["title"], item["year"], f["height"])
    rel = Release(guid=guid, name=name, searchname=searchname(name), group_name="archive.org",
                  poster=item["creator"], posted=item.get("posted") or datetime.utcnow(), size=f["size"],
                  category=2040 if f["height"] >= 700 else 2030, files=1,
                  files_data=[{"name": f["name"], "total": 1, "parts": [[1, "archive", f["size"]]]}],
                  title=item["title"], year=item["year"], imdbid=imdbid,
                  website=f"{BASE}/details/{item['id']}", origin="archive",
                  origin_ref={"id": item["id"], "file": f["name"]}, info_at=datetime.utcnow(),
                  **release_info(name))
    db.add(rel)
    return rel


def search(db, title, year=None, imdbid=None):
    """Films on the Archive that are this title (and year): stored as releases and returned."""
    if not ENABLED or not title:
        return []
    try:
        items = _cached(("s", _norm(title)), lambda: parse_search(_get_json(search_url(title))))
    except Exception as e:
        log.warning("archive.org search for %r failed: %s", title, e)
        return []
    out = []
    for item in [i for i in items if is_the_film(i["title"], i["year"], title, year)][:MAX_ITEMS]:
        try:
            meta = _cached(("m", item["id"]), lambda i=item: _get_json(f"{BASE}/metadata/{i['id']}"))
        except Exception as e:
            log.warning("archive.org item %s: %s", item["id"], e)
            continue
        f = pick_file(meta)
        if not f:
            continue
        added = (meta.get("metadata") or {}).get("addeddate") or ""
        try:
            item["posted"] = datetime.strptime(added[:19], "%Y-%m-%d %H:%M:%S")
        except ValueError:
            pass
        out.append(_store(db, item, f, imdbid))
    db.commit()
    return out


def download(ref, dest_dir, progress=lambda done, total: None):
    """Fetch the file of a release into dest_dir; returns its path."""
    ident, name = ref["id"], ref["file"]
    if not ID_RX.match(ident):
        raise ValueError("bad archive.org identifier")
    url = f"{BASE}/download/{urllib.parse.quote(ident)}/{urllib.parse.quote(name)}"
    os.makedirs(dest_dir, exist_ok=True)
    path = os.path.join(dest_dir, os.path.basename(name))
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=60) as r, open(path + ".part", "wb") as out:
        total, done = int(r.headers.get("Content-Length") or 0), 0
        while True:
            chunk = r.read(1 << 20)
            if not chunk:
                break
            out.write(chunk)
            done += len(chunk)
            progress(done, total)
    os.replace(path + ".part", path)
    return path
