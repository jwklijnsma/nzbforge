import os
from sqlalchemy import create_engine, event, inspect, text
from sqlalchemy.orm import sessionmaker, DeclarativeBase

URL = os.getenv("DATABASE_URL", "sqlite:///./nzbforge.db")
engine = create_engine(
    URL,
    # timeout: web requests and the scanner thread share the SQLite file
    connect_args={"check_same_thread": False, "timeout": 30} if URL.startswith("sqlite") else {},
    pool_pre_ping=True,
)
SessionLocal = sessionmaker(engine, expire_on_commit=False)

if URL.startswith("sqlite"):
    @event.listens_for(engine, "connect")
    def _sqlite_pragmas(dbapi_conn, _):
        # WAL: the scanner writes while the web UI keeps reading; NORMAL sync is safe with WAL and much faster
        cur = dbapi_conn.cursor()
        for pragma in ("journal_mode=WAL", "synchronous=NORMAL", "cache_size=-131072", "temp_store=MEMORY",
                       "journal_size_limit=536870912",  # WAL file back to <= 512 MB after a checkpoint
                       "auto_vacuum=INCREMENTAL",  # new databases: freed space can be given back (cleanup.py)
                       "foreign_keys=ON"):  # deleting a collection also deletes its chunks
            cur.execute(f"PRAGMA {pragma}")
        cur.close()


class Base(DeclarativeBase):
    pass


def init_db():
    from . import models  # noqa: F401  (registers tables)
    Base.metadata.create_all(engine)
    _add_missing_columns()


def _add_missing_columns():
    """Tiny migration: new nullable columns are added to tables that already exist."""
    insp = inspect(engine)
    with engine.begin() as conn:
        for table in Base.metadata.sorted_tables:
            have = {c["name"] for c in insp.get_columns(table.name)}
            for col in table.columns:
                if col.name not in have:
                    conn.execute(text(f"ALTER TABLE {table.name} ADD COLUMN {col.name} {col.type.compile(engine.dialect)}"))
        # sorting in the web interface (size, grabs, rating) without sorting every release
        for c in ("imdbid", "tvdbid", "tmdbid", "resolution", "source", "size", "grabs", "rating"):
            conn.execute(text(f"CREATE INDEX IF NOT EXISTS ix_releases_{c} ON releases ({c})"))
        # batch lookup of collections by name (scanner.ingest)
        conn.execute(text("CREATE INDEX IF NOT EXISTS ix_collections_group_base ON collections (group_id, base)"))
        # no longer used (release building walks by id; group_base covers group_id): every header batch and
        # every delete paid for them on a table that grows to millions of rows
        conn.execute(text("DROP INDEX IF EXISTS ix_collections_updated"))
        conn.execute(text("DROP INDEX IF EXISTS ix_collections_group_id"))
        conn.execute(text("CREATE INDEX IF NOT EXISTS ix_releases_title ON releases (title)"))
        conn.execute(text("CREATE INDEX IF NOT EXISTS ix_releases_spot_msgid ON releases (spot_msgid)"))
