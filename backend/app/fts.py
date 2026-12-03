"""Full-text search on release names (SQLite FTS5), like Spotweb's full-text search.

`searchname LIKE '%word%'` cannot use an index: every search read every release, and a release row also
holds its whole part list, so with millions of releases one search read gigabytes (30+ seconds). FTS5
keeps a word index next to the releases table and is kept up to date by triggers.

On a database that has releases but no index yet, the index is built in the background in chunks of
CHUNK releases (each its own short transaction, so the scanner never waits long), resuming after a
restart. Until it is done, search falls back to LIKE. Only for SQLite; other databases keep LIKE.

A word matches whole words and words starting with it: "matrix" finds "The.Matrix.1999" and
"Matrix.Reloaded", "mat" finds them too, but "atrix" does not.
"""
import logging
import re
import threading
import time

from sqlalchemy import Integer, text

from .db import URL, engine

log = logging.getLogger("nzbforge.fts")

ENABLED = URL.startswith("sqlite")
CHUNK = 50_000
READY = False
_TOKEN = re.compile(r"[^\W_]+")


def match_query(q):
    """User words -> an FTS5 query: every word must be there, as a word or the start of one."""
    tokens = _TOKEN.findall((q or "").lower())
    return " ".join(f'"{t}"*' for t in tokens[:12])


def usable(db):
    """The index is there and this session uses nzbforge's own database (not, say, a test's)."""
    return READY and db.get_bind() is engine


def ids_matching(q):
    """Subquery of release ids whose name has all the words of q."""
    return text("SELECT rowid FROM releases_fts WHERE releases_fts MATCH :m").bindparams(
        m=match_query(q)).columns(rowid=Integer)


def setup(background=True):
    """Create the index and its triggers; build it if needed (in a thread, or here). Called once at start."""
    global READY
    if not ENABLED:
        return
    with engine.begin() as c:
        c.execute(text("CREATE TABLE IF NOT EXISTS nzbforge_meta (key VARCHAR(64) PRIMARY KEY, value TEXT)"))
        c.execute(text("CREATE VIRTUAL TABLE IF NOT EXISTS releases_fts USING fts5(searchname, content='releases', "
                       "content_rowid='id', tokenize='unicode61 remove_diacritics 2')"))
        c.execute(text("CREATE TRIGGER IF NOT EXISTS releases_fts_ai AFTER INSERT ON releases BEGIN "
                       "INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END"))
        c.execute(text("CREATE TRIGGER IF NOT EXISTS releases_fts_ad AFTER DELETE ON releases BEGIN "
                       "INSERT INTO releases_fts(releases_fts, rowid, searchname) "
                       "VALUES ('delete', old.id, old.searchname); END"))
        c.execute(text("CREATE TRIGGER IF NOT EXISTS releases_fts_au AFTER UPDATE OF searchname ON releases BEGIN "
                       "INSERT INTO releases_fts(releases_fts, rowid, searchname) "
                       "VALUES ('delete', old.id, old.searchname); "
                       "INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END"))
        done = c.execute(text("SELECT value FROM nzbforge_meta WHERE key = 'fts_built_to'")).scalar()
        top = c.execute(text("SELECT max(id) FROM releases")).scalar() or 0
        if done is None:
            # Releases from here on are indexed by the triggers; the ones before need the build.
            c.execute(text("INSERT INTO nzbforge_meta (key, value) VALUES ('fts_built_to', '0'), ('fts_build_top', :t)"),
                      {"t": str(top)})
    with engine.connect() as c:
        built = int(c.execute(text("SELECT value FROM nzbforge_meta WHERE key = 'fts_built_to'")).scalar() or 0)
        target = int(c.execute(text("SELECT value FROM nzbforge_meta WHERE key = 'fts_build_top'")).scalar() or 0)
    if built >= target:
        READY = True
    elif background:
        threading.Thread(target=_build, args=(built, target), name="fts-build", daemon=True).start()
    else:
        _build(built, target)


def _build(start, target):
    """Index releases start+1..target (the ones from before the triggers), CHUNK at a time."""
    global READY
    log.info("search index: building for %d releases", target - start)
    t0 = time.monotonic()
    pos = start
    try:
        while pos < target:
            end = min(pos + CHUNK, target)
            with engine.begin() as c:
                c.execute(text("INSERT INTO releases_fts(rowid, searchname) "
                               "SELECT id, searchname FROM releases WHERE id > :a AND id <= :b"), {"a": pos, "b": end})
                c.execute(text("UPDATE nzbforge_meta SET value = :v WHERE key = 'fts_built_to'"), {"v": str(end)})
            pos = end
            time.sleep(0.05)  # let the scanner commit in between
        READY = True
        log.info("search index: ready (%.0f s)", time.monotonic() - t0)
    except Exception:
        log.exception("search index: build stopped at release %d (continues at the next start)", pos)


def build_now():
    """For tests and the CLI: create and build the index in this thread."""
    setup(background=False)
