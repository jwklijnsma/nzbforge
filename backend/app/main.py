import asyncio
import faulthandler
import os
import re
import secrets
import urllib.parse
from contextlib import asynccontextmanager
from pathlib import Path

from fastapi import Depends, FastAPI, Header, HTTPException, Request
from fastapi.responses import JSONResponse, Response
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel
from sqlalchemy import func, or_, select

from . import archive, direct, downloader, enrich, peers, scanner, sources, telegram
from . import newznab as nz
from .db import SessionLocal, init_db
from .models import Collection, DirectJob, Group, Peer, Release, TelegramChannel, User
from .nzb import build_nzb


async def _watchdog(stall=30):
    """If the web server stops answering for `stall` seconds, write every thread's stack to the log.

    faulthandler's timer runs in C, so it fires even when Python itself is stuck.
    """
    faulthandler.enable()
    while True:
        faulthandler.dump_traceback_later(stall, repeat=False)
        await asyncio.sleep(5)


@asynccontextmanager
async def lifespan(app: FastAPI):
    init_db()
    with SessionLocal() as db:
        if not db.scalar(select(func.count()).select_from(User)):
            key = os.getenv("ADMIN_KEY") or secrets.token_hex(16)
            db.add(User(username="admin", api_key=key, is_admin=True))
            db.commit()
            print(f"[nzbforge] created admin user, API key: {key}")
        scanner.tag_pending(db)  # Spotweb-style details for releases indexed before they existed
    stop = scanner.start_background() if scanner.enabled() else None
    sources_stop = sources.start_background() if os.getenv("SOURCES", "1") == "1" else asyncio.Event()
    watchdog = asyncio.create_task(_watchdog())
    yield
    sources_stop.set()
    watchdog.cancel()
    faulthandler.cancel_dump_traceback_later()
    if stop:
        stop.set()
        scanner.wake()


app = FastAPI(title="nzbforge", lifespan=lifespan)


def get_db():
    with SessionLocal() as db:
        yield db


def xml(body: str) -> Response:
    return Response(body, media_type="application/xml")


def to_int(v, default, lo=0, hi=10**9):
    try:
        return max(lo, min(hi, int(v)))
    except (TypeError, ValueError):
        return default


# ---------- Newznab API (what Prowlarr / Sonarr / Radarr talk to) ----------
def _user(db, key):
    return db.scalar(select(User).where(User.api_key == key)) if key else None


def _film_wanted(p):
    """(title, year) a film search asks for: from q, or from the IMDb id via Cinemeta."""
    q = (p.get("q") or "").strip()
    if q:
        m = re.search(r"\s((?:19|20)\d{2})$", q)
        return (q[:m.start()], int(m.group(1))) if m else (q, None)
    digits = re.sub(r"\D", "", p.get("imdbid") or "")
    if digits:
        try:
            meta = enrich._get(f"{enrich.CINEMETA_URL}/meta/movie/tt{digits.zfill(7)}.json").get("meta") or {}
            year = str(meta.get("year") or meta.get("releaseInfo") or "")[:4]
            return meta.get("name"), int(year) if year.isdigit() else None
        except Exception as e:  # Cinemeta down: no live archive.org search this time
            print(f"[nzbforge] Cinemeta lookup of tt{digits}: {e}")
    return None, None


def _newznab(request: Request, db, direct_only: bool):
    p = request.query_params
    t = p.get("t", "")
    base = str(request.base_url).rstrip("/")
    path = "/direct/api" if direct_only else "/api"
    if t == "caps":
        return xml(nz.caps_xml(base, "nzbforge direct (Telegram, archive.org)" if direct_only else nz.TITLE))

    user = _user(db, p.get("apikey", ""))
    if not user:
        return xml(nz.error_xml(100, "Incorrect user credentials"))

    if t in ("search", "tvsearch", "movie"):
        limit = to_int(p.get("limit"), 50, 1, 100)
        offset = to_int(p.get("offset"), 0)
        cats = [c.strip() for c in (p.get("cat") or "").split(",") if c.strip()]
        if direct_only and archive.ENABLED and t in ("movie", "search") and offset == 0 \
                and (not cats or any(c.startswith("2") for c in cats)):
            # the Archive is asked live; what it has is stored (with this IMDb id), so the search below finds it
            title, year = _film_wanted(p)
            digits = re.sub(r"\D", "", p.get("imdbid") or "")
            if title:
                archive.search(db, title, year, f"tt{digits.zfill(7)}" if digits else None)
        rows, total = nz.search(
            db, q=p.get("q"), cat=p.get("cat"), season=p.get("season"),
            ep=p.get("ep"), maxage=p.get("maxage"), limit=limit, offset=offset,
            tvdbid=p.get("tvdbid"), imdbid=p.get("imdbid"), tmdbid=p.get("tmdbid"), direct=direct_only,
        )
        return xml(nz.rss_xml(rows, total, offset, base, user.api_key, path))

    if t in ("get", "details"):
        rel = db.scalar(select(Release).where(Release.guid == p.get("id", "")))
        if not rel:
            return xml(nz.error_xml(300, "No such item"))
        if t == "details":
            return xml(nz.rss_xml([rel], 1, 0, base, user.api_key, path))
        rel.grabs += 1
        db.commit()
        body = direct.placeholder_nzb(rel) if direct.is_direct(rel) else build_nzb(rel)
        return Response(body, media_type="application/x-nzb",
                        headers={"Content-Disposition": f'attachment; filename="{rel.name}.nzb"'})

    return xml(nz.error_xml(202, "No such function"))


@app.get("/api")
def newznab_api(request: Request, db=Depends(get_db)):
    """Usenet releases: NZBs for your own downloader."""
    return _newznab(request, db, direct_only=False)


@app.get("/direct/api")
def newznab_direct(request: Request, db=Depends(get_db)):
    """Telegram and archive.org releases, fetched by nzbforge itself (pair with the /sabnzbd client)."""
    return _newznab(request, db, direct_only=True)


@app.api_route("/sabnzbd/api", methods=["GET", "POST"])
async def sabnzbd_api(request: Request, db=Depends(get_db)):
    """SABnzbd look-alike for the direct releases (direct.py). Sonarr/Radarr: add a SABnzbd client with
    this host and port, URL base /sabnzbd, and a nzbforge API key."""
    p = dict(request.query_params)
    body = await request.body() if request.method == "POST" else b""
    if body and "multipart/form-data" not in request.headers.get("content-type", ""):
        p.update({k: v for k, v in urllib.parse.parse_qsl(body.decode("utf-8", "replace"))})
    if not _user(db, p.get("apikey", "")):
        return JSONResponse({"status": False, "error": "API Key Incorrect"})
    try:
        return JSONResponse(direct.sab_api(db, p, body.decode("utf-8", "replace")))
    except ValueError as e:
        return JSONResponse({"status": False, "error": str(e)})


@app.get("/share/v1/releases")
def share_releases(request: Request, after_id: int = 0, limit: int = 200, x_api_key: str = Header(""),
                   db=Depends(get_db)):
    """The shared index (peers.py): what this install found, for another install with an API key."""
    if not peers.SHARE:
        raise HTTPException(404, "Sharing is off (SHARE=1)")
    if not _user(db, x_api_key or request.query_params.get("apikey", "")):
        raise HTTPException(401, "Incorrect API key")
    return peers.export(db, to_int(after_id, 0), to_int(limit, 200, 1, 1000))


# ---------- JSON API for the React front end ----------
def current_user(x_api_key: str = Header(""), db=Depends(get_db)) -> User:
    user = db.scalar(select(User).where(User.api_key == x_api_key))
    if not user:
        raise HTTPException(401, "Invalid API key")
    return user


def admin_user(user: User = Depends(current_user)) -> User:
    if not user.is_admin:
        raise HTTPException(403, "Admin only")
    return user


@app.get("/web/me")
def me(user: User = Depends(current_user)):
    return {"username": user.username, "is_admin": user.is_admin, "downloader": downloader.name()}


INFO_FIELDS = ("resolution", "source", "video_codec", "hdr", "audio", "languages", "subtitles", "edition",
               "release_group", "genres")


def _summary(r: Release) -> dict:
    return {
        "guid": r.guid, "name": r.name, "category": r.category, "category_name": nz.cat_name(r.category),
        "size": r.size, "posted": r.posted.isoformat() + "Z", "grabs": r.grabs, "files": r.files,
        "group": r.group_name, "poster": r.poster, "title": r.meta_title or r.title, "year": r.year,
        "poster_url": r.poster_url, "rating": r.rating, "season": r.season, "episode": r.episode,
        "origin": r.origin or "usenet", "shared_from": r.shared_from,
        **{f: getattr(r, f) for f in INFO_FIELDS},
    }


SORTS = {"date": Release.posted, "size": Release.size, "title": Release.searchname,
         "rating": Release.rating, "grabs": Release.grabs}


@app.get("/web/search")
def web_search(q: str = "", cat: str = "", resolution: str = "", source: str = "", lang: str = "",
               maxage: str = "", sort: str = "date", order: str = "desc", limit: int = 50, offset: int = 0,
               user: User = Depends(current_user), db=Depends(get_db)):
    conds = nz._conditions(db, q, cat, None, None, maxage)
    if resolution:
        conds.append(Release.resolution.in_(resolution.split(",")))
    if source:
        conds.append(Release.source.in_(source.split(",")))
    if lang == "dutch":  # spoken Dutch or Dutch subtitles, like Spotweb's NL filter
        conds.append(or_(Release.languages.like("%Dutch%"), Release.subtitles.like("%Dutch%")))
    elif lang == "nlsubs":
        conds.append(Release.subtitles.like("%Dutch%"))
    col = SORTS.get(sort, Release.posted)
    col = col.asc() if order == "asc" else col.desc()
    total = db.scalar(select(func.count()).select_from(Release).where(*conds)) or 0
    rows = db.scalars(select(Release).where(*conds).order_by(col.nulls_last(), Release.posted.desc())
                      .limit(to_int(limit, 50, 1, 200)).offset(to_int(offset, 0))).all()
    return {"total": total, "items": [_summary(r) for r in rows]}


@app.get("/web/categories")
def web_categories(user: User = Depends(current_user), db=Depends(get_db)):
    """Category tree with counts for the sidebar."""
    counts = dict(db.execute(select(Release.category, func.count()).group_by(Release.category)).all())
    tree = []
    for pid, (pname, subs) in nz.CATS.items():
        n = sum(v for k, v in counts.items() if pid <= k < pid + 1000)
        tree.append({"id": pid, "name": pname, "count": n,
                     "subs": [{"id": sid, "name": sn, "count": counts.get(sid, 0)} for sid, sn in subs.items()]})
    return {"total": sum(counts.values()), "categories": tree}


@app.get("/web/release/{guid}")
def web_release(guid: str, user: User = Depends(current_user), db=Depends(get_db)):
    r = db.scalar(select(Release).where(Release.guid == guid))
    if not r:
        raise HTTPException(404, "No such release")
    return {
        **_summary(r),
        "title": r.meta_title or r.title or r.name,
        "overview": r.overview, "imdbid": r.imdbid, "tvdbid": r.tvdbid, "tmdbid": r.tmdbid, "nfo": r.nfo,
        "website": r.website,
        "file_list": [
            {"name": fd["name"], "parts": len(fd["parts"]), "total": fd["total"],
             "size": sum(p[2] for p in fd["parts"])}
            for fd in r.files_data
        ],
    }


@app.post("/web/release/{guid}/send")
def send_to_downloader(guid: str, user: User = Depends(current_user), db=Depends(get_db)):
    r = db.scalar(select(Release).where(Release.guid == guid))
    if not r:
        raise HTTPException(404, "No such release")
    if direct.is_direct(r):  # Telegram / archive.org: nzbforge fetches it itself
        nzo = direct.add(db, r, "movies" if 2000 <= r.category < 3000 else "tv" if 5000 <= r.category < 6000 else "")
        return {"ok": True, "downloader": "nzbforge", "job": nzo}
    try:
        downloader.send(build_nzb(r), r.name, r.category)
    except Exception as e:
        raise HTTPException(502, str(e))
    r.grabs += 1
    db.commit()
    return {"ok": True, "downloader": downloader.name()}


@app.get("/web/stats")
def stats(user: User = Depends(current_user), db=Depends(get_db)):
    return {
        "releases": db.scalar(select(func.count()).select_from(Release)) or 0,
        "groups": db.scalar(select(func.count()).select_from(Group)) or 0,
        "newest": (lambda d: d.isoformat() + "Z" if d else None)(db.scalar(select(func.max(Release.posted)))),
    }


class GroupIn(BaseModel):
    name: str


def _group(g: Group) -> dict:
    backlog = None
    if g.server_last:
        start = g.last_article or max(g.server_first or 0, g.server_last - scanner.INITIAL)
        backlog = max(0, g.server_last - start)
    return {"name": g.name, "active": g.active, "last_article": g.last_article, "server_first": g.server_first,
            "server_last": g.server_last, "backlog": backlog, "scanned_at": g.scanned_at.isoformat() + "Z" if g.scanned_at else None,
            "error": g.last_error}


@app.get("/web/groups")
def list_groups(admin: User = Depends(admin_user), db=Depends(get_db)):
    return [_group(g) for g in db.scalars(select(Group).order_by(Group.name))]


@app.post("/web/groups")
def add_group(body: GroupIn, admin: User = Depends(admin_user), db=Depends(get_db)):
    name = body.name.strip().lower()
    if not name or db.scalar(select(Group).where(Group.name == name)):
        raise HTTPException(400, "Group is empty or already added")
    db.add(Group(name=name))
    db.commit()
    return {"ok": True}


class GroupPatch(BaseModel):
    active: bool


@app.patch("/web/groups/{name}")
def set_group_active(name: str, body: GroupPatch, admin: User = Depends(admin_user), db=Depends(get_db)):
    g = db.scalar(select(Group).where(Group.name == name))
    if not g:
        raise HTTPException(404, "No such group")
    g.active = body.active
    db.commit()
    return _group(g)


@app.delete("/web/groups/{name}")
def delete_group(name: str, admin: User = Depends(admin_user), db=Depends(get_db)):
    g = db.scalar(select(Group).where(Group.name == name))
    if not g:
        raise HTTPException(404, "No such group")
    db.execute(Collection.__table__.delete().where(Collection.group_id == g.id))
    db.delete(g)
    db.commit()
    return {"ok": True}


class GroupImport(BaseModel):
    pattern: str = "alt.binaries.*"
    min_articles: int = 1


@app.post("/web/groups/import", status_code=202)
def import_groups(body: GroupImport, admin: User = Depends(admin_user)):
    """Starts the import in the background; follow it with GET /web/jobs."""
    if not scanner.HOST:
        raise HTTPException(400, "NNTP_HOST is not set")
    if not scanner.start_import(body.pattern.strip() or "*", max(0, body.min_articles)):
        raise HTTPException(409, "An import is already running")
    return scanner.status()["import"]


class PullIn(BaseModel):
    groups: list[str] = []


@app.post("/web/pull", status_code=202)
def pull(body: PullIn, admin: User = Depends(admin_user), db=Depends(get_db)):
    """'Pull now': scan all active groups, or only the given ones, in the background."""
    if not scanner.HOST:
        raise HTTPException(400, "NNTP_HOST is not set")
    names = [n.strip().lower() for n in body.groups if n.strip()]
    if names:
        known = set(db.scalars(select(Group.name).where(Group.name.in_(names))))
        if missing := sorted(set(names) - known):
            raise HTTPException(404, f"Unknown group: {', '.join(missing)}")
    scanner.request_pull(names or None)
    return scanner.status()["scanner"]


@app.get("/web/jobs")
def jobs(user: User = Depends(current_user)):
    return scanner.status()


# ---------- extra sources: Telegram channels, peers, direct fetches ----------
class ChannelIn(BaseModel):
    name: str


@app.get("/web/sources")
def web_sources(admin: User = Depends(admin_user), db=Depends(get_db)):
    def iso(d):
        return d.isoformat() + "Z" if d else None
    counts = dict(db.execute(select(Release.origin, func.count()).group_by(Release.origin)).all())
    return {
        "archive": {"enabled": archive.ENABLED, "releases": counts.get("archive", 0)},
        "telegram": {"can_download": telegram.can_download(), "releases": counts.get("telegram", 0),
                     "channels": [{"name": c.name, "title": c.title, "active": c.active, "last_post": c.last_post,
                                   "scanned_at": iso(c.scanned_at), "last_error": c.last_error}
                                  for c in db.scalars(select(TelegramChannel).order_by(TelegramChannel.name))]},
        "sharing": {"enabled": peers.SHARE, "categories": peers.CATEGORIES,
                    "from_peers": db.scalar(select(func.count()).select_from(Release)
                                            .where(Release.shared_from.is_not(None))) or 0,
                    "peers": [{"url": x.url, "received": x.received, "pulled_at": iso(x.pulled_at),
                               "last_error": x.last_error} for x in db.scalars(select(Peer).order_by(Peer.url))]},
        "jobs": [{"nzo_id": j.nzo_id, "name": j.name, "status": j.status, "done": j.done_bytes,
                  "total": j.total_bytes, "error": j.error, "storage": j.storage, "added": iso(j.added)}
                 for j in db.scalars(select(DirectJob).order_by(DirectJob.id.desc()).limit(50))],
    }


@app.post("/web/telegram")
def add_channel(body: ChannelIn, admin: User = Depends(admin_user), db=Depends(get_db)):
    name = body.name.strip().lstrip("@").rstrip("/").rsplit("/", 1)[-1]
    if not telegram.NAME_RX.match(name):
        raise HTTPException(400, "Not a public channel name (like @example or https://t.me/example)")
    if db.scalar(select(TelegramChannel).where(func.lower(TelegramChannel.name) == name.lower())):
        raise HTTPException(409, "Already added")
    db.add(TelegramChannel(name=name))
    db.commit()
    sources.wake()
    return {"ok": True, "name": name}


@app.delete("/web/telegram/{name}")
def delete_channel(name: str, admin: User = Depends(admin_user), db=Depends(get_db)):
    ch = db.scalar(select(TelegramChannel).where(TelegramChannel.name == name))
    if not ch:
        raise HTTPException(404, "No such channel")
    db.delete(ch)
    db.commit()
    return {"ok": True}


# Serve the built React app (run `npm run build` in frontend/). Mounted last so /api and /web win.
DIST = Path(__file__).resolve().parents[2] / "frontend" / "dist"
if DIST.exists():
    app.mount("/", StaticFiles(directory=DIST, html=True), name="ui")
