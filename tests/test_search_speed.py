"""Word index (FTS5) for search, capped counts, and sorting/category queries that use indexes."""
from datetime import datetime, timedelta

from app import fts, newznab
from app.db import SessionLocal, engine
from app.models import Release
from conftest import ADMIN_KEY
from sqlalchemy import text

H = {"X-Api-Key": ADMIN_KEY}


def add(db, guid, name, category=2040, age=1):
    r = Release(guid=guid, name=name, searchname=name.lower().replace(".", " "), group_name="alt.binaries.fts",
                poster="p@x", posted=datetime.utcnow() - timedelta(days=age), size=1000, category=category,
                files_data=[], enriched_at=datetime.utcnow(), genres="")
    db.add(r)
    db.commit()
    return r


def test_word_index_follows_releases(client):
    assert fts.READY
    with SessionLocal() as db:
        add(db, "f" * 40, "The.Matrix.Reloaded.2003.1080p.BluRay.x264-FTS")
        a = add(db, "e" * 40, "Fts.Weird.Name.2021.720p.WEB-DL-FTS")
        names = lambda q: [i["name"] for i in client.get("/web/search", params={"q": q}, headers=H).json()["items"]]
        assert "The.Matrix.Reloaded.2003.1080p.BluRay.x264-FTS" in names("matrix reloaded")
        assert "The.Matrix.Reloaded.2003.1080p.BluRay.x264-FTS" in names("matr")      # start of a word
        assert "The.Matrix.Reloaded.2003.1080p.BluRay.x264-FTS" not in names("matrix 1999")  # every word must match
        a.searchname = "fts renamed thing"  # the update trigger keeps the index right
        db.commit()
        assert names("weird") == [] and names("renamed thing") == ["Fts.Weird.Name.2021.720p.WEB-DL-FTS"]
        db.delete(a)  # and the delete trigger
        db.commit()
        assert names("renamed") == []
        plan = " ".join(str(r) for r in db.execute(text(
            "EXPLAIN QUERY PLAN SELECT rowid FROM releases_fts WHERE releases_fts MATCH '\"matrix\"*'")))
        assert "VIRTUAL TABLE" in plan  # the index, not a scan of releases


def test_index_is_built_for_releases_from_before(client, tmp_path, monkeypatch):
    """An existing database without the index gets it built, resuming where it stopped."""
    import sqlite3
    path = tmp_path / "old.db"
    con = sqlite3.connect(path)
    con.execute("CREATE TABLE releases (id INTEGER PRIMARY KEY, searchname VARCHAR(512))")
    con.executemany("INSERT INTO releases (searchname) VALUES (?)", [(f"old release {i}",) for i in range(250)])
    con.commit()
    con.close()
    from sqlalchemy import create_engine
    eng = create_engine(f"sqlite:///{path}")
    monkeypatch.setattr(fts, "engine", eng)
    monkeypatch.setattr(fts, "READY", False)
    monkeypatch.setattr(fts, "CHUNK", 100)
    fts.build_now()
    with eng.connect() as c:
        assert c.execute(text("SELECT count(*) FROM releases_fts WHERE releases_fts MATCH 'release'")).scalar() == 250
        assert c.execute(text("SELECT value FROM nzbforge_meta WHERE key='fts_built_to'")).scalar() == "250"
        c.execute(text("INSERT INTO releases (searchname) VALUES ('brand new one')"))
        c.commit()
        assert c.execute(text("SELECT rowid FROM releases_fts WHERE releases_fts MATCH 'brand'")).scalar() == 251
    assert fts.READY
    eng.dispose()


def test_counts_are_capped_and_cached(client, monkeypatch):
    monkeypatch.setattr(newznab, "COUNT_CAP", 3)
    with SessionLocal() as db:
        for i in range(5):
            add(db, f"{i:040d}", f"Capped.Count.{i}.2020.1080p.WEB-DL-FTS")
    r = client.get("/web/search", params={"q": "capped count"}, headers=H).json()
    assert (r["total"], r["more"], len(r["items"])) == (3, True, 5)  # all 5 shown, the count stops at 3
    r = client.get("/web/search", params={"q": "capped count 4"}, headers=H).json()
    assert (r["total"], r["more"]) == (1, False)
    newznab._cache.clear()
    total = client.get("/web/categories", headers=H).json()["total"]
    with SessionLocal() as db:
        assert total == db.query(Release).count()


def test_sorting_and_big_categories_use_indexes():
    with engine.connect() as c:
        def plan(where_order):
            return " ".join(str(r) for r in c.execute(text("EXPLAIN QUERY PLAN SELECT id FROM releases " + where_order)))
        assert "ix_releases_size" in plan("ORDER BY size DESC LIMIT 50")
        assert "TEMP B-TREE" not in plan("ORDER BY size DESC LIMIT 50")
        # "category + 0": walk the date index and filter, instead of sorting a whole big category
        assert "ix_releases_posted" in plan("WHERE category + 0 BETWEEN 7000 AND 7999 ORDER BY posted DESC LIMIT 50")
