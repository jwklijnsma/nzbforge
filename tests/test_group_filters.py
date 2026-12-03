"""Group filters: popular groups only, dead groups and groups without binaries are switched off."""
from datetime import datetime, timedelta

from app import scanner
from app.db import SessionLocal
from app.models import Group
from conftest import ADMIN_KEY
from test_groups_import import fake_nntp

RECENT = (datetime.utcnow() - timedelta(days=1)).strftime("%a, %d %b %Y %H:%M:%S +0000")
OLD = "Mon, 05 Jan 2015 10:00:00 +0000"


def binaries(a, b, date=RECENT):
    return [f'{n}\t"Filter.Show.S01E01.720p.HDTV.x264-GRP.part{n % 5 + 1:02d}.rar" yEnc ({n % 20 + 1}/20)\t'
            f"p@x\t{date}\t<{n}@f>\t\t1000\t10" for n in range(a, b + 1)]


def chatter(a, b, date=RECENT):
    return [f"{n}\tRe: anyone still here?\tp@x\t{date}\t<{n}@c>\t\t1000\t10" for n in range(a, b + 1)]


class Server:
    """Three groups: active binaries, dead for years, and talk without binaries."""
    def __init__(self, *a, compress=None, **k):
        self.compressed, self.name = False, None

    def group(self, name):
        self.name = name
        return 1, 3000

    def xover(self, a, b):
        if self.name == "alt.binaries.f.dead":
            return binaries(a, b, OLD)
        if self.name == "alt.binaries.f.chat":
            return chatter(a, b)
        return binaries(a, b)

    def ping(self):
        pass

    def close(self):
        pass


def test_dead_and_junk_groups_are_switched_off(client, monkeypatch):
    monkeypatch.setattr(scanner, "NNTP", Server)
    monkeypatch.setattr(scanner, "SKIP_STALE_DAYS", 30)
    monkeypatch.setattr(scanner, "SKIP_JUNK_AFTER", 1000)
    monkeypatch.setattr(scanner, "BATCH", 500)
    with SessionLocal() as db:
        gs = [Group(name=n) for n in ("alt.binaries.f.live", "alt.binaries.f.dead", "alt.binaries.f.chat")]
        db.add_all(gs)
        db.commit()
        pool = scanner.Pool(2)
        try:
            headers = scanner.scan_groups(pool, db, gs)
        finally:
            pool.close()
        live, dead, chat = (db.query(Group).filter_by(name=n).one() for n in
                            ("alt.binaries.f.live", "alt.binaries.f.dead", "alt.binaries.f.chat"))
        assert live.active and live.last_article == 3000 and live.binaries_seen == 3000 and live.last_error is None
        assert not dead.active and dead.last_error.startswith("Skipped: no new posts since 2015-01-05")
        assert dead.last_article == 0 and dead.newest_post.year == 2015  # nothing of it was pulled
        assert not chat.active and chat.last_error.startswith("Skipped: 0 binary posts in")
        assert chat.last_article < 3000  # stopped soon after the first 1000 headers
        assert headers < 3000 + 3000

        # switched on again by hand: the counters start over, so it isn't switched off at once
        r = client.patch("/web/groups/alt.binaries.f.chat", json={"active": True}, headers={"X-Api-Key": ADMIN_KEY})
        assert r.status_code == 200
        db.refresh(chat)
        assert chat.active and chat.headers_seen is None and chat.last_error is None
        for g in (live, dead, chat):
            db.delete(g)
        db.commit()


def test_filters_can_be_turned_off(monkeypatch):
    monkeypatch.setattr(scanner, "NNTP", Server)
    monkeypatch.setattr(scanner, "SKIP_STALE_DAYS", 0)
    monkeypatch.setattr(scanner, "SKIP_JUNK_AFTER", 0)
    monkeypatch.setattr(scanner, "BATCH", 1000)
    with SessionLocal() as db:
        gs = [Group(name="alt.binaries.f.dead"), Group(name="alt.binaries.f.chat")]
        db.add_all(gs)
        db.commit()
        pool = scanner.Pool(1)
        try:
            scanner.scan_groups(pool, db, gs)
        finally:
            pool.close()
        assert all(g.active and g.last_article == 3000 for g in gs)
        for g in gs:
            db.delete(g)
        db.commit()


def test_popular_import_only(monkeypatch):
    lines = ["alt.binaries.teevee 5000 1 y", "alt.binaries.moovee 9000 1 y", "alt.binaries.obscure.thing 500 1 y",
             "alt.binaries.boneless 0 1 y"]  # boneless: empty on this server
    with SessionLocal() as db:
        before = {g.name: (g.active, g.last_error) for g in db.query(Group)}
        db.add(Group(name="alt.binaries.f.other"))
        db.add(Group(name="alt.binaries.mom", active=False, last_error="Skipped: no new posts since 2015-01-05"))
        db.commit()
        added, matched = scanner.import_groups(db, fake_nntp(lines), "popular", 1, only=True)
        assert matched == 2  # teevee and moovee; obscure.thing isn't popular, boneless is empty
        names = {g.name: g.active for g in db.query(Group)}
        assert names["alt.binaries.teevee"] and names["alt.binaries.moovee"]
        assert "alt.binaries.obscure.thing" not in names and "alt.binaries.boneless" not in names
        assert names["alt.binaries.f.other"] is False and names["alt.binaries.mom"] is False
        for g in db.query(Group).all():  # leave the other tests' groups as they were
            if g.name in before:
                g.active, g.last_error = before[g.name]
            elif g.name in ("alt.binaries.f.other", "alt.binaries.mom", "alt.binaries.teevee", "alt.binaries.moovee"):
                db.delete(g)
        db.commit()
