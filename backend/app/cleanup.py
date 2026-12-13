"""Keeping the database in check: retention, junk releases, and a daily maintenance job.

Like Spottarr's cleanup job. All off by default except the maintenance itself (which only tidies).

    RETENTION_DAYS=180       delete releases (and Spotnet comments/reports) posted longer ago than this
    SKIP_OBFUSCATED=1        no releases whose name is only a random string (Sonarr/Radarr and search can't
                             find them anyway); the cleanup also removes those already there
    IMPORT_ADULT=0           (scanner setting) no adult releases or spots; the cleanup also removes those
                             already there, with their Spotnet comments and reports
    MAINTENANCE_AT=04:30     daily, server time: cleanup, then ANALYZE/optimize, WAL checkpoint, and giving
                             freed space back to the disk where the database allows it
    MAINTENANCE_VACUUM=1     also a full VACUUM when the disk has room for it (blocks writes while it runs)
"""
import logging
import os
import re
import shutil
import threading
import time
from datetime import datetime, timedelta

from sqlalchemy import delete, func, select, text

from .db import URL, SessionLocal, engine
from .models import Release, SpotComment, SpotReport

log = logging.getLogger("nzbforge.cleanup")

RETENTION_DAYS = float(os.getenv("RETENTION_DAYS", "0"))
SKIP_OBFUSCATED = os.getenv("SKIP_OBFUSCATED", "0").strip().lower() in ("1", "true", "yes", "on")
MAINTENANCE_AT = os.getenv("MAINTENANCE_AT", "04:30")
MAINTENANCE_VACUUM = os.getenv("MAINTENANCE_VACUUM", "0").strip().lower() in ("1", "true", "yes", "on")
CHUNK = 10_000
SQLITE = URL.startswith("sqlite")

# A whole name that is just a random string: 16+ hex characters, or 20+ letters and digits mixed, with no
# separators (a real release name has dots, spaces, dashes or underscores between its words).
_HEX = re.compile(r"^[0-9a-fA-F]{16,}$")
_RANDOM = re.compile(r"^(?=[A-Za-z0-9]*\d)(?=[A-Za-z0-9]*[A-Za-z])[A-Za-z0-9]{20,}$")


def is_obfuscated(name):
    n = (name or "").strip()
    return bool(_HEX.match(n) or _RANDOM.match(n))


def _delete_releases(db, where, budget):
    """Delete matching releases CHUNK at a time (short transactions; the scanner keeps going)."""
    t0, gone = time.monotonic(), 0
    while time.monotonic() - t0 < budget:
        ids = db.scalars(select(Release.id).where(*where).limit(CHUNK)).all()
        if not ids:
            break
        db.execute(delete(Release).where(Release.id.in_(ids)))  # the word index follows by trigger
        db.commit()
        gone += len(ids)
    return gone


def apply_retention(db, budget=600):
    if RETENTION_DAYS <= 0:
        return 0
    cut = datetime.utcnow() - timedelta(days=RETENTION_DAYS)
    gone = _delete_releases(db, [Release.posted < cut], budget)
    db.execute(delete(SpotComment).where(SpotComment.posted < cut))
    old_spots = select(Release.spot_msgid).where(Release.spot_msgid.is_not(None))
    db.execute(delete(SpotReport).where(SpotReport.spot_msgid.not_in(old_spots)))
    db.commit()
    if gone:
        log.info("retention: deleted %d releases posted before %s", gone, f"{cut:%Y-%m-%d}")
    return gone


def drop_obfuscated(db, budget=600):
    """Remove releases with only a random name (category Other, not from Spotnet)."""
    if not SKIP_OBFUSCATED:
        return 0
    t0, gone, start = time.monotonic(), 0, 0
    while time.monotonic() - t0 < budget:
        rows = db.execute(select(Release.id, Release.name).where(
            Release.id > start, Release.category.between(7000, 7999), Release.spot_msgid.is_(None))
            .order_by(Release.id).limit(CHUNK)).all()
        if not rows:
            break
        start = rows[-1][0]
        ids = [i for i, name in rows if is_obfuscated(name)]
        if ids:
            db.execute(delete(Release).where(Release.id.in_(ids)))
            db.commit()
            gone += len(ids)
    if gone:
        log.info("cleanup: deleted %d releases with only a random name", gone)
    return gone


def drop_adult(db, budget=3600):
    """With IMPORT_ADULT=0, also remove the adult (6000) releases and spots that are already there."""
    from . import scanner  # scanner imports this module
    if scanner.IMPORT_ADULT:
        return 0
    adult = [Release.category.between(6000, 6999)]
    t0, gone = time.monotonic(), 0
    while time.monotonic() - t0 < budget:
        rows = db.execute(select(Release.id, Release.spot_msgid).where(*adult).limit(CHUNK)).all()
        if not rows:
            break
        spots = [m for _, m in rows if m]
        if spots:
            db.execute(delete(SpotComment).where(SpotComment.spot_msgid.in_(spots)))
            db.execute(delete(SpotReport).where(SpotReport.spot_msgid.in_(spots)))
        db.execute(delete(Release).where(Release.id.in_([i for i, _ in rows])))  # word index follows by trigger
        db.commit()
        gone += len(rows)
    if gone:
        log.info("cleanup: deleted %d adult releases and spots (IMPORT_ADULT=0)", gone)
    return gone


def optimize():
    """ANALYZE/optimize, WAL checkpoint, free pages back to the disk (SQLite)."""
    if not SQLITE:
        return
    with engine.connect() as c:
        c.execute(text("PRAGMA analysis_limit=1000"))
        c.execute(text("PRAGMA optimize"))
        c.execute(text("PRAGMA wal_checkpoint(TRUNCATE)"))
        auto = c.execute(text("PRAGMA auto_vacuum")).scalar()
        free = c.execute(text("PRAGMA freelist_count")).scalar() or 0
        pages = c.execute(text("PRAGMA page_count")).scalar() or 1
        size = c.execute(text("PRAGMA page_size")).scalar() or 4096
        if auto == 2 and free:  # INCREMENTAL: give freed pages back a bit at a time
            c.execute(text("PRAGMA incremental_vacuum(262144)"))  # 1 GB with 4 KB pages
        elif MAINTENANCE_VACUUM and free > 0.1 * pages:
            path = engine.url.database
            room = shutil.disk_usage(os.path.dirname(os.path.abspath(path))).free
            if room > 1.1 * pages * size:
                log.info("maintenance: VACUUM (%d of %d pages free)", free, pages)
                c.execute(text("PRAGMA auto_vacuum=INCREMENTAL"))  # from now on space can be given back
                c.execute(text("VACUUM"))
            else:
                log.info("maintenance: %.1f GB could be freed with VACUUM, but the disk has %.1f GB free and "
                         "VACUUM needs about %.1f GB", free * size / 1e9, room / 1e9, pages * size / 1e9)
        c.commit()


def run(db=None):
    """One maintenance round: retention, junk, adult (when off), then database tidying. Returns what was deleted."""
    own = db is None
    db = db or SessionLocal()
    try:
        out = {"retention": apply_retention(db), "obfuscated": drop_obfuscated(db), "adult": drop_adult(db)}
    finally:
        if own:
            db.close()
    optimize()
    log.info("maintenance: done %s", out)
    return out


def _next(now, at):
    hh, mm = (int(x) for x in at.split(":"))
    t = now.replace(hour=hh, minute=mm, second=0, microsecond=0)
    return t if t > now else t + timedelta(days=1)


def start_background():
    """Daily maintenance at MAINTENANCE_AT (server time). MAINTENANCE_AT= (empty) turns it off."""
    if not MAINTENANCE_AT.strip():
        return None
    stop = threading.Event()

    def loop():
        while not stop.is_set():
            wait = (_next(datetime.now(), MAINTENANCE_AT) - datetime.now()).total_seconds()
            if stop.wait(max(1, wait)):
                break
            try:
                run()
            except Exception:
                log.exception("maintenance")

    threading.Thread(target=loop, name="maintenance", daemon=True).start()
    return stop


def stats(db):
    """For the Stats page: what retention and junk removal would touch."""
    out = {"retention_days": RETENTION_DAYS, "skip_obfuscated": SKIP_OBFUSCATED, "maintenance_at": MAINTENANCE_AT}
    if RETENTION_DAYS > 0:
        cut = datetime.utcnow() - timedelta(days=RETENTION_DAYS)
        out["older_than_retention"] = db.scalar(select(func.count()).select_from(
            select(Release.id).where(Release.posted < cut).limit(1_000_001).subquery()))
    return out
