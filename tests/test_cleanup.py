"""Retention, junk releases, collection cap, adult toggle, profile, reindex and maintenance."""
import os
import subprocess
import sys
from datetime import datetime, timedelta

from app import cleanup, scanner
from app.db import SessionLocal, engine
from app.models import Collection, Group, Release
from conftest import ADMIN_KEY
from sqlalchemy import text

H = {"X-Api-Key": ADMIN_KEY}


def rel(guid, name, days, category=2040, spot=None):
    return Release(guid=guid, name=name, searchname=name.lower().replace(".", " "), group_name="alt.binaries.c",
                   poster="p@x", posted=datetime.utcnow() - timedelta(days=days), size=1, category=category,
                   files_data=[], spot_msgid=spot, enriched_at=datetime.utcnow(), genres="")


def test_is_obfuscated():
    for name in ("5210df1a68b45a897c91a71c6678a8ab", "d577a5a4b43c0d6e1caa6b3facbadd19", "aB3dE5fG7hJ9kL1mN3pQ5rS"):
        assert cleanup.is_obfuscated(name), name
    for name in ("The.Matrix.1999.1080p.BluRay.x264-GRP", "Some Show S01E02", "abc123", "Interstellar2014",
                 "documentarycollection"):
        assert not cleanup.is_obfuscated(name), name


def test_retention_and_junk_cleanup(client, monkeypatch):
    monkeypatch.setattr(cleanup, "RETENTION_DAYS", 30)
    monkeypatch.setattr(cleanup, "SKIP_OBFUSCATED", True)
    monkeypatch.setattr(cleanup, "CHUNK", 2)  # several chunks
    with SessionLocal() as db:
        db.add_all([rel("1" * 40, "Old.Film.2001.720p-CLN", 40), rel("2" * 40, "New.Film.2021.720p-CLN", 3),
                    rel("3" * 40, "Old.Spot.Title.2002", 50, spot="<old@spot>"),
                    rel("4" * 40, "0cb6607259221b93b4f8f8d55ea2d2", 2, category=7010),
                    rel("5" * 40, "0cb6607259221b93b4f8f8d55ea2d3", 2, category=7010),
                    rel("6" * 40, "Real.Name.In.Other.2020", 2, category=7010),
                    rel("7" * 40, "aaaaaaaaaaaaaaaaaaaaaaaaaaaa1234", 2, category=7010, spot="<s@spot>")])
        db.commit()
        out = cleanup.run(db)
        assert out == {"retention": 2, "obfuscated": 2, "adult": 0}
        left = {r.guid[0] for r in db.query(Release).filter(Release.group_name == "alt.binaries.c")}
        assert left == {"2", "6", "7"}  # a spot keeps its name even when it looks random
        names = [i["name"] for i in client.get("/web/search", params={"q": "old film"}, headers=H).json()["items"]]
        assert "Old.Film.2001.720p-CLN" not in names  # the word index followed the delete
        db.query(Release).filter(Release.group_name == "alt.binaries.c").delete()
        db.commit()


def test_cleanup_drops_adult_when_off(monkeypatch):
    from app.models import SpotComment, SpotReport
    monkeypatch.setattr(cleanup, "CHUNK", 2)  # several chunks
    rows = [rel("a" * 40, "Adult.Clip.2020.1080p", 1, category=6000),
            rel("b" * 40, "Adult.Clip.2021.2160p", 1, category=6040),
            rel("c" * 40, "Adult Spot Title", 1, category=6000, spot="<adult@spot>"),
            rel("d" * 40, "Normal.Film.2020.1080p", 1, category=2040)]
    with SessionLocal() as db:
        db.add_all(rows)
        db.add(SpotComment(msgid="<c1@spot>", spot_msgid="<adult@spot>", poster="p", body="b",
                           posted=datetime.utcnow()))
        db.add(SpotReport(msgid="<r1@spot>", spot_msgid="<adult@spot>", reporter="r", keyword="spam"))
        db.commit()
        assert cleanup.drop_adult(db) == 0  # IMPORT_ADULT=1 (default): kept
        monkeypatch.setattr(scanner, "IMPORT_ADULT", False)
        assert cleanup.drop_adult(db) == 3
        left = {r.guid[0] for r in db.query(Release).filter(Release.group_name == "alt.binaries.c")}
        assert left == {"d"}
        assert db.query(SpotComment).filter_by(spot_msgid="<adult@spot>").count() == 0
        assert db.query(SpotReport).filter_by(spot_msgid="<adult@spot>").count() == 0
        db.query(Release).filter(Release.group_name == "alt.binaries.c").delete()
        db.commit()


def test_release_building_skips_unwanted(monkeypatch):
    monkeypatch.setattr(cleanup, "SKIP_OBFUSCATED", True)
    monkeypatch.setattr(scanner, "IMPORT_ADULT", False)
    old = datetime.utcnow() - timedelta(days=1)
    with SessionLocal() as db:
        g = Group(name="alt.binaries.c.build")
        db.add(g)
        db.commit()
        part = {"total": 1, "parts": {"1": ["<x@y>", 10]}}
        for base in ("5210df1a68b45a897c91a71c6678a8ab", "Wanted.Film.2020.1080p.WEB-DL-GRP", "Some.XXX.Thing.2020.1080p"):
            db.add(Collection(group_id=g.id, poster="p", base=base, set_total=1, posted=old, updated=old,
                              data={base + ".mkv": part}))
        db.commit()
        scanner.finalize(db)
        names = [r.name for r in db.query(Release).filter(Release.group_name == g.name)]
        assert names == ["Wanted.Film.2020.1080p.WEB-DL-GRP"]
        assert db.query(Collection).filter_by(group_id=g.id).count() == 0  # the others are gone, not waiting
        db.query(Release).filter(Release.group_name == g.name).delete()
        db.delete(g)
        db.commit()


def test_collection_cap(monkeypatch):
    now = datetime.utcnow()
    args = (now, now - timedelta(days=2), None, 10, 100, 1, 1, None)  # incomplete, 2 days old
    assert scanner._verdict(*args) is None  # EXPIRE_DAYS is 3: still waiting
    monkeypatch.setattr(scanner, "COLLECTION_MAX_DAYS", 1)
    assert scanner._verdict(*args) == "stale"


def test_reindex(client):
    with SessionLocal() as db:
        r = rel("8" * 40, "Reindex.Show.S02E05.720p.HDTV.x264-GRP", 1, category=7010)
        r.title, r.season = "wrong", None
        db.add(r)
        db.commit()
        seen, changed = scanner.reindex(db, category=7000)
        assert seen >= 1 and changed >= 1
        r = db.query(Release).filter(Release.guid == "8" * 40).one()
        assert (r.category // 1000, r.season, r.episode, r.title) == (5, 2, 5, "Reindex Show")
        assert r.enriched_at is None  # new title: metadata looked up again
        r.enriched_at, r.genres = datetime.utcnow(), ""
        db.commit()
    assert client.post("/web/maintenance/reindex", headers=H).json() == {"started": "reindex"}
    import time
    for _ in range(50):
        m = client.get("/web/maintenance", headers=H).json()
        if not m["running"]:
            break
        time.sleep(0.1)
    assert m["last"]["job"] == "reindex" and "seen" in m["last"]["result"]
    with SessionLocal() as db:
        db.query(Release).filter(Release.guid == "8" * 40).delete()
        db.commit()


def test_maintenance_tidies_database(client):
    cleanup.optimize()  # ANALYZE/optimize and a checkpoint; must not fail on a live database
    with engine.connect() as c:
        assert c.execute(text("SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat1'")).scalar() == 1
    assert cleanup._next(datetime(2026, 12, 5, 10, 0), "04:30") == datetime(2026, 12, 6, 4, 30)
    assert cleanup._next(datetime(2026, 12, 5, 3, 0), "04:30") == datetime(2026, 12, 5, 4, 30)


def test_profile_spotnet():
    code = ("import os, app; print(os.environ['SPOTNET'], os.environ['BINARIES'], os.environ['RETENTION_DAYS'], "
            "os.environ['SPOTNET_DAYS'])")
    env = {k: v for k, v in os.environ.items() if k not in ("SPOTNET", "BINARIES", "RETENTION_DAYS", "SPOTNET_DAYS")}
    backend = os.path.join(os.path.dirname(__file__), "..", "backend")
    out = subprocess.run([sys.executable, "-c", code], env={**env, "PROFILE": "spotnet"}, cwd=backend,
                         capture_output=True, text=True, check=True).stdout.split()
    assert out == ["1", "0", "365", "365"]
    out = subprocess.run([sys.executable, "-c", code], env={**env, "PROFILE": "spotnet", "RETENTION_DAYS": "90"},
                         cwd=backend, capture_output=True, text=True, check=True).stdout.split()
    assert out[2] == "90"  # what you set yourself wins
