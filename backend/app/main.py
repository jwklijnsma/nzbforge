import asyncio
import faulthandler
import logging
import os
import re
import secrets
import threading
from datetime import datetime
from contextlib import asynccontextmanager
from pathlib import Path

from fastapi import Depends, FastAPI, Header, HTTPException, Request
from fastapi.responses import RedirectResponse, Response
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, Field
from sqlalchemy import func, or_, select

from . import fts, newznab as nz
from . import cleanup, downloader, netacl, scanner, spotnet
from .db import SessionLocal, init_db
from .models import Collection, CollectionChunk, Group, Release, SpotComment, User
from .nzb import build_nzb, content_disposition
from .oidc import OIDC, OIDCError

log = logging.getLogger("nzbforge")

# Errors the app raises itself, with text meant for the user. Anything else (socket, TLS, parser errors) can
# carry provider host names or internals, so it is logged and the client gets a generic message.
EXPECTED_ERRORS = (LookupError, ValueError, RuntimeError)


def public_error(e: Exception, fallback: str) -> str:
    if isinstance(e, EXPECTED_ERRORS):
        return str(e)[:200]
    log.warning("%s: %s: %s", fallback, type(e).__name__, e)
    return fallback


PLACEHOLDER_KEYS = ("change-me", "changeme", "replace-me", "your-key", "example")
MIN_ADMIN_KEY = 12


def admin_key_problem(key: str) -> str | None:
    """Why ADMIN_KEY can't be used as the first admin's API key (None when it is fine)."""
    if len(key) < MIN_ADMIN_KEY:
        return f"is shorter than {MIN_ADMIN_KEY} characters"
    if key.lower().startswith(PLACEHOLDER_KEYS):
        return "is still the placeholder from the example file"
    return None


SECURITY_HEADERS = [
    (b"x-content-type-options", b"nosniff"),
    (b"referrer-policy", b"no-referrer"),
    (b"x-frame-options", b"DENY"),
    (b"cross-origin-opener-policy", b"same-origin"),
]
# The built UI loads one script and one style sheet from its own origin and talks to its own origin. Posters
# are images from any site a spotter names; the React inline styles need 'unsafe-inline' for style attributes.
UI_CSP = (b"default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; "
          b"img-src 'self' https: http: data:; connect-src 'self'; object-src 'none'; base-uri 'self'; "
          b"form-action 'self'; frame-ancestors 'none'")


class SecurityHeaders:
    """ASGI middleware: browser hardening headers on every response; no caching of API answers (they hold
    API keys: /web/sso-key, and the NZB links)."""

    def __init__(self, app):
        self.app = app

    async def __call__(self, scope, receive, send):
        if scope["type"] != "http":
            return await self.app(scope, receive, send)
        path = scope.get("path", "")
        api = path in ("/api", "/docs", "/redoc", "/openapi.json") or path.startswith(("/web", "/auth"))

        async def send_wrapper(message):
            if message["type"] == "http.response.start":
                have = {k.lower() for k, _ in message["headers"]}
                extra = [h for h in SECURITY_HEADERS if h[0] not in have]
                if not api and b"content-security-policy" not in have:
                    extra.append((b"content-security-policy", UI_CSP))
                if api and b"cache-control" not in have:
                    extra.append((b"cache-control", b"no-store"))
                message = {**message, "headers": [*message["headers"], *extra]}
            await send(message)

        await self.app(scope, receive, send_wrapper)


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
    fts.setup()  # word index for search; on a big existing database it is built in the background
    maint_stop = cleanup.start_background()  # daily retention/junk cleanup and database tidying
    with SessionLocal() as db:
        if not db.scalar(select(func.count()).select_from(User)):
            key = os.getenv("ADMIN_KEY", "").strip()
            if key and (problem := admin_key_problem(key)):
                # A key from the example file is public knowledge: refuse it instead of creating an admin with it
                raise RuntimeError(f"ADMIN_KEY {problem}. Set a long random value (for example: openssl rand -hex 16) "
                                   "or remove ADMIN_KEY to have one generated.")
            generated = not key
            key = key or secrets.token_hex(16)
            db.add(User(username="admin", api_key=key, is_admin=True))
            db.commit()
            # A generated key is shown once, here; a key you set yourself is never written to the log
            print(f"[nzbforge] created admin user, API key: {key}" if generated
                  else "[nzbforge] created admin user with the API key from ADMIN_KEY")
        scanner.tag_pending(db)  # Spotweb-style details for releases indexed before they existed
    stop = scanner.start_background() if scanner.enabled() else None
    watchdog = asyncio.create_task(_watchdog())
    yield
    if maint_stop:
        maint_stop.set()
    watchdog.cancel()
    faulthandler.cancel_dump_traceback_later()
    if stop:
        stop.set()
        scanner.wake()


# The interactive API docs (/docs, /redoc, /openapi.json) list every route without a key: off unless asked for.
_DOCS = os.getenv("API_DOCS", "0").strip().lower() in ("1", "true", "yes", "on")
app = FastAPI(title="nzbforge", lifespan=lifespan, docs_url="/docs" if _DOCS else None,
              redoc_url="/redoc" if _DOCS else None, openapi_url="/openapi.json" if _DOCS else None)
app.add_middleware(SecurityHeaders)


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


@app.get("/healthz")
async def healthz():
    """Container health: 200 while the web server answers and, if the scanner is on, its loop thread is alive.

    Deliberately no database query and no worker thread (async): while the scanner writes heavily to SQLite a
    query here can wait for the lock, and a failing health check makes the unit kill a busy but healthy container.
    """
    if scanner.enabled() and not scanner.loop_alive():
        return Response("scanner thread stopped", status_code=503, media_type="text/plain")
    return Response("ok", media_type="text/plain")


# ---------- Newznab API (what Prowlarr / Sonarr / Radarr talk to) ----------
@app.get("/api")
def newznab_api(request: Request, db=Depends(get_db)):
    p = request.query_params
    t = p.get("t", "")
    base = str(request.base_url).rstrip("/")
    if t == "caps":
        return xml(nz.caps_xml(base))

    user = db.scalar(select(User).where(User.api_key == p.get("apikey", "")))
    if not user:
        return xml(nz.error_xml(100, "Incorrect user credentials"))
    if not _key_ip_ok(request):
        return xml(nz.error_xml(100, "API key not allowed from this IP address"))

    if t in ("search", "tvsearch", "movie"):
        limit = to_int(p.get("limit"), 50, 1, 100)
        offset = to_int(p.get("offset"), 0)
        rows, total = nz.search(
            db, q=p.get("q"), cat=p.get("cat"), season=p.get("season"),
            ep=p.get("ep"), maxage=p.get("maxage"), limit=limit, offset=offset,
            tvdbid=p.get("tvdbid"), imdbid=p.get("imdbid"), tmdbid=p.get("tmdbid"),
        )
        return xml(nz.rss_xml(rows, total, offset, base, user.api_key))

    if t in ("get", "details"):
        rel = db.scalar(select(Release).where(Release.guid == p.get("id", "")))
        if not rel:
            return xml(nz.error_xml(300, "No such item"))
        if t == "details":
            return xml(nz.rss_xml([rel], 1, 0, base, user.api_key))
        try:
            spotnet.ensure_nzb(db, rel)  # a spot's NZB is downloaded on its first grab
        except Exception as e:
            db.rollback()
            return xml(nz.error_xml(300, f"NZB not available: {public_error(e, 'the NZB could not be fetched')}"))
        try:
            body = build_nzb(rel)
        except ValueError as e:
            return xml(nz.error_xml(300, f"NZB not available: {e}"))
        rel.grabs += 1
        db.commit()
        return Response(
            body,
            media_type="application/x-nzb",
            headers={"Content-Disposition": content_disposition(rel.name)},
        )

    return xml(nz.error_xml(202, "No such function"))


# ---------- JSON API for the React front end ----------
def _key_ip_ok(request: Request) -> bool:
    """API keys may be limited to NZBFORGE_API_ALLOWED_IPS (see netacl.py). A browser with a live SSO session
    is exempt: it authenticated at the provider and only uses its key as a handle."""
    if netacl.ip_allowed(netacl.client_ip(request)):
        return True
    return bool(OIDC_CLIENT and OIDC_CLIENT.session(request.cookies.get(OIDC_CLIENT.cookie)))


def current_user(request: Request, x_api_key: str = Header(""), db=Depends(get_db)) -> User:
    user = db.scalar(select(User).where(User.api_key == x_api_key))
    if not user:
        raise HTTPException(401, "Invalid API key")
    if not _key_ip_ok(request):
        raise HTTPException(403, "This API key may not be used from your IP address")
    return user


def admin_user(user: User = Depends(current_user)) -> User:
    if not user.is_admin:
        raise HTTPException(403, "Admin only")
    return user


# ---------- maintenance (admin) ----------
_maint = {"running": None, "last": None}


def _maint_run(name, fn):
    def go():
        try:
            with SessionLocal() as db:
                _maint["last"] = {"job": name, "result": fn(db), "at": datetime.utcnow().isoformat() + "Z"}
        except Exception as e:
            _maint["last"] = {"job": name, "error": str(e), "at": datetime.utcnow().isoformat() + "Z"}
        finally:
            _maint["running"] = None
    if _maint["running"]:
        raise HTTPException(409, f"{_maint['running']} is still running")
    _maint["running"] = name
    threading.Thread(target=go, name=f"maint-{name}", daemon=True).start()
    return {"started": name}


@app.post("/web/maintenance/reindex")
def web_reindex(since: str | None = None, category: int | None = None, admin: User = Depends(admin_user)):
    """Run the current parser over existing releases (after a parser improvement)."""
    try:
        when = datetime.fromisoformat(since) if since else None
    except ValueError:
        raise HTTPException(400, "since must be a date like 2026-01-31")
    return _maint_run("reindex", lambda db: dict(zip(("seen", "changed"), scanner.reindex(db, when, category))))


@app.post("/web/maintenance/cleanup")
def web_cleanup(admin: User = Depends(admin_user)):
    """Retention, junk releases and database tidying now, instead of at MAINTENANCE_AT."""
    return _maint_run("cleanup", cleanup.run)


@app.get("/web/maintenance")
def web_maintenance(admin: User = Depends(admin_user), db=Depends(get_db)):
    return {**_maint, **cleanup.stats(db)}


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
        **{f: getattr(r, f) for f in INFO_FIELDS},
        "spot": bool(r.spot_msgid), "spot_comments": r.spot_comments, "spot_rating": r.spot_rating,
        "spot_reports": r.spot_reports, "spot_tag": r.spot_tag,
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
    key = col.asc() if order == "asc" else col.desc()
    if col is Release.rating:
        key = key.nulls_last()  # only rating can be empty; NULLS LAST on the others stops SQLite using their index
    total, more = nz.count(db, conds)
    rows = db.scalars(select(Release).where(*conds).order_by(key, Release.posted.desc())
                      .limit(to_int(limit, 50, 1, 200)).offset(to_int(offset, 0))).all()
    return {"total": total, "more": more, "items": [_summary(r) for r in rows]}


@app.get("/web/categories")
def web_categories(user: User = Depends(current_user), db=Depends(get_db)):
    """Category tree with counts for the sidebar."""
    counts = nz.category_counts(db)  # cached for a minute: counting millions of releases takes ~1 s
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
        "website": r.website, "spot_description": r.spot_description, "spotter_id": r.spotter_id,
        "spot_msgid": r.spot_msgid,
        "comments": [
            {"poster": c.poster, "posted": c.posted.isoformat() + "Z", "rating": c.rating or None, "body": c.body,
             "spotter_id": c.spotter_id}
            for c in (db.scalars(select(SpotComment).where(SpotComment.spot_msgid == r.spot_msgid,
                                                           SpotComment.verified.is_(True))
                                .order_by(SpotComment.posted).limit(200)) if r.spot_msgid else [])
        ],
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
    try:
        spotnet.ensure_nzb(db, r)
        downloader.send(build_nzb(r), r.name, r.category)
    except Exception as e:
        db.rollback()
        raise HTTPException(502, public_error(e, "the downloader request failed"))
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
    name: str = Field(max_length=255)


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
    if not scanner.GROUP_NAME.match(name):
        raise HTTPException(400, "Not a valid group name (letters, digits and . + _ - only)")
    if db.scalar(select(Group).where(Group.name == name)):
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
    if body.active and not g.active:  # switched on by hand: forget why it was switched off
        g.headers_seen = g.binaries_seen = None
        if (g.last_error or "").startswith(scanner.SKIPPED):
            g.last_error = None
    g.active = body.active
    db.commit()
    return _group(g)


@app.delete("/web/groups/{name}")
def delete_group(name: str, admin: User = Depends(admin_user), db=Depends(get_db)):
    g = db.scalar(select(Group).where(Group.name == name))
    if not g:
        raise HTTPException(404, "No such group")
    db.execute(CollectionChunk.__table__.delete().where(CollectionChunk.collection_id.in_(
        select(Collection.id).where(Collection.group_id == g.id))))
    db.execute(Collection.__table__.delete().where(Collection.group_id == g.id))
    db.delete(g)
    db.commit()
    return {"ok": True}


class GroupImport(BaseModel):
    pattern: str = Field("alt.binaries.*", max_length=255)   # or "popular": the busy groups most indexers start with
    min_articles: int = 1
    only: bool = False                # switch off every group not matched (nothing is deleted)


@app.post("/web/groups/import", status_code=202)
def import_groups(body: GroupImport, admin: User = Depends(admin_user)):
    """Starts the import in the background; follow it with GET /web/jobs."""
    if not scanner.HOST:
        raise HTTPException(400, "NNTP_HOST is not set")
    pattern = body.pattern.strip() or "*"
    if not scanner.GROUP_PATTERN.match(pattern):
        raise HTTPException(400, "Not a valid group pattern")
    if not scanner.start_import(pattern, max(0, body.min_articles), body.only):
        raise HTTPException(409, "An import is already running")
    return scanner.status()["import"]


class PullIn(BaseModel):
    groups: list[str] = Field([], max_length=5000)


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


@app.get("/web/spotnet")
def spotnet_status(admin: User = Depends(admin_user), db=Depends(get_db)):
    """Spotnet groups (spots, comments, reports): how far they were read, spots indexed, spots removed."""
    return spotnet.status(db)


@app.get("/web/jobs")
def jobs(user: User = Depends(current_user)):
    return scanner.status()


# ---------- single sign-on (optional OIDC, see oidc.py) ----------
# The browser logs in at the provider, then fetches its own API key from /web/sso-key: the UI and
# the NZB links keep working on API keys. Users are created on their first login; members of
# NZBFORGE_OIDC_ADMIN_GROUPS are admin (set on every login).
OIDC_CLIENT = OIDC.from_env("NZBFORGE", "nzbforge_session")
SSO_ADMIN_GROUPS = {g.strip() for g in os.getenv("NZBFORGE_OIDC_ADMIN_GROUPS", "").split(",") if g.strip()}


def _sso_off():
    return Response("single sign-on is not configured", status_code=404, media_type="text/plain")


@app.get("/web/sso")
def sso_info():
    return {"enabled": OIDC_CLIENT is not None}


@app.get("/auth/login")
def sso_login(next: str = "/"):  # noqa: A002 - query parameter name
    if OIDC_CLIENT is None:
        return _sso_off()
    try:
        return RedirectResponse(OIDC_CLIENT.login_url(next), status_code=302)
    except (OIDCError, OSError, ValueError, KeyError):
        return Response("login failed: the identity provider did not answer", status_code=502,
                        media_type="text/plain")


@app.get("/auth/callback")
def sso_callback(request: Request):
    if OIDC_CLIENT is None:
        return _sso_off()
    try:
        sid, nxt = OIDC_CLIENT.callback(dict(request.query_params))
    except OIDCError:
        return Response("login failed", status_code=403, media_type="text/plain")
    except (OSError, ValueError, KeyError):
        return Response("login failed: the identity provider did not answer", status_code=502,
                        media_type="text/plain")
    r = RedirectResponse(nxt, status_code=302)
    r.headers["Set-Cookie"] = OIDC_CLIENT.cookie_header(sid)
    return r


@app.get("/auth/logout")
def sso_logout(request: Request):
    if OIDC_CLIENT is None:
        return _sso_off()
    r = RedirectResponse(OIDC_CLIENT.logout(request.cookies.get(OIDC_CLIENT.cookie)), status_code=302)
    r.headers["Set-Cookie"] = OIDC_CLIENT.cookie_header("", 0)
    return r


@app.get("/web/sso-key")
def sso_key(request: Request, db=Depends(get_db)):
    """The API key of the signed-in SSO user (created on the first login)."""
    sess = OIDC_CLIENT.session(request.cookies.get(OIDC_CLIENT.cookie)) if OIDC_CLIENT else None
    if not sess:
        raise HTTPException(401, "not signed in")
    user = db.scalar(select(User).where(User.username == sess["user"]))
    admin = bool(SSO_ADMIN_GROUPS & set(sess.get("groups") or []))
    if user is None:
        user = User(username=sess["user"], api_key=secrets.token_hex(16), is_admin=admin)
        db.add(user)
    elif SSO_ADMIN_GROUPS:
        user.is_admin = admin
    db.commit()
    return {"api_key": user.api_key, "username": user.username, "is_admin": user.is_admin}


# Serve the built React app (run `npm run build` in frontend/). Mounted last so /api and /web win.
DIST = Path(__file__).resolve().parents[2] / "frontend" / "dist"
if DIST.exists():
    app.mount("/", StaticFiles(directory=DIST, html=True), name="ui")
