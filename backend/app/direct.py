"""Fetching Telegram and archive.org releases for Sonarr/Radarr: a small SABnzbd look-alike.

Sonarr/Radarr only know two kinds of download: torrents and NZBs. So, as tgarr does it, nzbforge
offers these releases on its own Newznab endpoint (/direct/api), and plays the download client for them
(/sabnzbd/api, add it as an SABnzbd client and tie the indexer to it):

  1. Radarr grabs a release from /direct/api: it gets a small NZB that only names the release.
  2. Radarr hands that NZB to "SABnzbd" - nzbforge - which fetches the file itself into
     DIRECT_DIR/<category>/<release name>/.
  3. Radarr sees the job in the history as Completed and imports the folder, as with real SABnzbd.

DIRECT_DIR must be reachable by Sonarr/Radarr under the same path, or set a Remote Path Mapping there.
"""
import logging
import os
import re
import secrets
import shutil
import threading
import time
from datetime import datetime
from xml.sax.saxutils import escape, quoteattr

from sqlalchemy import select

from . import archive, telegram
from .db import SessionLocal
from .models import DirectJob, Release

log = logging.getLogger("nzbforge.direct")

DIR = os.getenv("DIRECT_DIR", "/data/downloads")
ORIGINS = ("telegram", "archive")
CATEGORIES = ["tv", "movies", "sonarr", "radarr", "tv-sonarr", "radarr-movies", "music", "lidarr", "books", "readarr",
              *[c.strip() for c in os.getenv("DIRECT_CATEGORIES", "").split(",") if c.strip()]]
GUID_RX = re.compile(r"nzbforge-direct-([0-9a-f]{40})")
_wake = threading.Event()


def is_direct(rel):
    return rel.origin in ORIGINS


def placeholder_nzb(rel):
    """What /direct/api?t=get hands out: an NZB with one dummy file (Sonarr/Radarr refuse an NZB without
    files) whose only job is to carry the release's guid to the download client below."""
    tag = f"nzbforge-direct-{rel.guid}"
    return ('<?xml version="1.0" encoding="UTF-8"?>\n<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">\n'
            f'<head><meta type="name">{escape(rel.name)}</meta><meta type="nzbforge">{tag}</meta></head>\n'
            f'<file poster="nzbforge" date="0" subject={quoteattr(rel.name + " (" + tag + ")")}>'
            f'<groups><group>nzbforge.direct</group></groups><segments>'
            f'<segment bytes="{max(1, rel.size)}" number="1">{tag}@nzbforge</segment></segments></file>\n</nzb>\n')


def _safe(name):
    return re.sub(r'[\\/:*?"<>|\x00-\x1f]+', "_", name).strip(" .")[:200] or "release"


def add(db, rel, category=""):
    """Queue a fetch for this release; returns the job's nzo_id."""
    job = DirectJob(nzo_id="SABnzbd_nzo_" + secrets.token_hex(6), guid=rel.guid, name=rel.name,
                    category=(category or "")[:64], total_bytes=rel.size, added=datetime.utcnow())
    db.add(job)
    rel.grabs += 1
    db.commit()
    _wake.set()
    return job.nzo_id


def add_nzb(db, data, category=""):
    """addfile/addurl: find the release a placeholder NZB (or a /direct/api link) names, queue it."""
    m = GUID_RX.search(data) or re.search(r"[?&]id=([0-9a-f]{40})", data)
    if not m:
        raise ValueError("not a nzbforge direct release: add real NZBs to your real downloader")
    rel = db.scalar(select(Release).where(Release.guid == m.group(1)))
    if not rel or not is_direct(rel):
        raise ValueError("unknown release")
    return add(db, rel, category)


def _hms(seconds):
    seconds = int(max(0, seconds))
    return f"{seconds // 3600}:{seconds // 60 % 60:02d}:{seconds % 60:02d}"


def _queue(db):
    jobs = db.scalars(select(DirectJob).where(DirectJob.status.in_(("Queued", "Downloading")))
                      .order_by(DirectJob.id)).all()
    slots = []
    for i, j in enumerate(jobs):
        total = max(j.total_bytes, j.done_bytes)
        left = max(0, total - j.done_bytes)
        slots.append({"index": i, "nzo_id": j.nzo_id, "filename": j.name, "cat": j.category or "*",
                      "status": j.status, "priority": "Normal", "mb": f"{total / 1e6:.2f}",
                      "mbleft": f"{left / 1e6:.2f}", "percentage": str(int(100 * j.done_bytes / total) if total else 0),
                      "timeleft": _hms(left / 5e6) if j.status == "Downloading" else "0:00:00"})
    return {"queue": {"status": "Downloading" if slots else "Idle", "paused": False, "speedlimit": "100",
                      "noofslots": len(slots), "slots": slots}}


def _history(db, category=None, start=0, limit=100):
    q = select(DirectJob).where(DirectJob.status.in_(("Completed", "Failed")))
    if category and category != "*":
        q = q.where(DirectJob.category == category)
    jobs = db.scalars(q.order_by(DirectJob.id.desc()).offset(start).limit(limit or 100)).all()
    return {"history": {"noofslots": len(jobs), "slots": [
        {"nzo_id": j.nzo_id, "name": j.name, "nzb_name": j.name + ".nzb", "category": j.category or "*",
         "bytes": j.done_bytes, "download_time": int(((j.finished or j.added) - j.added).total_seconds()),
         "status": j.status, "fail_message": j.error or "", "storage": j.storage or "",
         "completed": int(((j.finished or j.added) - datetime(1970, 1, 1)).total_seconds())}
        for j in jobs]}}


def _delete(db, nzo_ids, del_files=False):
    for j in db.scalars(select(DirectJob).where(DirectJob.nzo_id.in_(nzo_ids))).all():
        if del_files and j.storage and j.storage.startswith(os.path.abspath(DIR) + os.sep):
            shutil.rmtree(j.storage, ignore_errors=True)
        db.delete(j)
    db.commit()
    return {"status": True}


def config():
    cats = [{"name": "*", "order": 0, "pp": "3", "script": "Default", "dir": "", "priority": 0}]
    cats += [{"name": c, "order": i + 1, "pp": "", "script": "Default", "dir": c, "priority": -100}
             for i, c in enumerate(dict.fromkeys(CATEGORIES))]
    return {"config": {"misc": {"complete_dir": DIR, "download_dir": os.path.join(DIR, "incomplete"),
                                "pre_check": 0, "history_retention": "", "enable_tv_sorting": 0,
                                "enable_movie_sorting": 0, "enable_date_sorting": 0},
                       "categories": cats, "sorters": []}}


def sab_api(db, p, upload=None):
    """One SABnzbd API call (the subset Sonarr, Radarr and Lidarr use). `p`: the query/form values."""
    mode, name = p.get("mode", ""), p.get("name", "")
    if mode == "version":
        return {"version": "4.4.1"}
    if mode == "get_config":
        return config()
    if mode == "fullstatus":
        return {"status": {"completedir": DIR, "downloaddir": os.path.join(DIR, "incomplete"), "paused": False}}
    if mode == "queue":
        if name == "delete":
            return _delete(db, p.get("value", "").split(","), p.get("del_files") == "1")
        return _queue(db)
    if mode == "history":
        if name == "delete":
            return _delete(db, p.get("value", "").split(","), p.get("del_files") == "1")
        try:
            start, limit = int(p.get("start") or 0), int(p.get("limit") or 100)
        except ValueError:
            start, limit = 0, 100
        return _history(db, p.get("category"), start, limit)
    if mode in ("addfile", "addlocalfile"):
        return {"status": True, "nzo_ids": [add_nzb(db, upload or "", p.get("cat", ""))]}
    if mode == "addurl":
        return {"status": True, "nzo_ids": [add_nzb(db, name, p.get("cat", ""))]}
    if mode in ("pause", "resume", "retry", "change_cat", "switch", "set_config"):
        return {"status": True}
    return {"status": False, "error": f"not supported: {mode}"}


# ---------- the worker ----------
FETCHERS = {"archive": archive.download, "telegram": telegram.download}


def run_one(db):
    """Fetch the oldest queued job; False when there is none."""
    job = db.scalar(select(DirectJob).where(DirectJob.status == "Queued").order_by(DirectJob.id).limit(1))
    if not job:
        return False
    rel = db.scalar(select(Release).where(Release.guid == job.guid))
    job.status = "Downloading"
    db.commit()
    dest = os.path.join(DIR, _safe(job.category) if job.category else "", _safe(job.name))
    last = [0.0]

    def progress(done, total):
        now = time.monotonic()
        if now - last[0] >= 2:
            last[0] = now
            job.done_bytes, job.total_bytes = done, total or job.total_bytes
            db.commit()

    try:
        if not rel or not is_direct(rel):
            raise RuntimeError("the release is gone")
        path = FETCHERS[rel.origin](rel.origin_ref, dest, progress)
        job.status, job.storage = "Completed", dest
        job.done_bytes = job.total_bytes = os.path.getsize(path)
    except Exception as e:
        log.warning("fetching %s failed: %s", job.name, e)
        job.status, job.error = "Failed", str(e)[:500]
    job.finished = datetime.utcnow()
    db.commit()
    return True


def worker(stop):
    with SessionLocal() as db:  # a job that was running when nzbforge stopped starts again
        for j in db.scalars(select(DirectJob).where(DirectJob.status == "Downloading")).all():
            j.status = "Queued"
        db.commit()
    while not stop.is_set():
        try:
            with SessionLocal() as db:
                while run_one(db) and not stop.is_set():
                    pass
        except Exception:
            log.exception("direct worker")
        _wake.wait(30)
        _wake.clear()
