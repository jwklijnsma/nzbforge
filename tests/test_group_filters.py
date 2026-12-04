"""Group filters: popular groups only, dead groups and groups without binaries are switched off."""
from datetime import datetime, timedelta

from app import scanner
from app.db import SessionLocal
from app.models import Collection, Group


def _drop(db, groups):
    """Remove test groups with what they collected (chunks go with their collection)."""
    ids = [g.id for g in groups]
    db.query(Collection).filter(Collection.group_id.in_(ids)).delete(synchronize_session=False)
    for g in groups:
        db.delete(g)
    db.commit()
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
        _drop(db, [live, dead, chat])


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
        _drop(db, gs)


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


class Dated:
    """Article n was posted (LAST - n) minutes ago; articles 50,000-50,999 are gone (a gap)."""
    LAST = 2_000_000
    calls = []

    def __init__(self, *a, compress=None, **k):
        self.compressed = False

    def group(self, name):
        return 1, Dated.LAST

    def xover(self, a, b):
        Dated.calls.append((a, b))
        now = datetime.utcnow()
        out = []
        for n in range(a, b + 1):
            if 50_000 <= n < 51_000:
                continue
            when = (now - timedelta(minutes=Dated.LAST - n)).strftime("%a, %d %b %Y %H:%M:%S +0000")
            out.append(f'{n}\t"Dated.Show.S01E01.720p.HDTV.x264-GRP.part01.rar" yEnc (1/9)\tp@x\t{when}\t<{n}@d>\t\t1\t1')
        return out

    def ping(self):
        pass

    def close(self):
        pass


def test_article_at_finds_the_date_like_spotweb():
    c = Dated()
    since = datetime.utcnow() - timedelta(days=1)  # 1,440 minutes back
    Dated.calls = []
    n = scanner.article_at(c, 1, Dated.LAST, since)
    assert Dated.LAST - 1440 - 1000 <= n <= Dated.LAST - 1440
    assert len(Dated.calls) < 40 and all(b - a < 50 for a, b in Dated.calls)  # tiny requests only
    assert scanner.article_at(c, 1, Dated.LAST, datetime(2000, 1, 1)) == 1  # all newer than that
    assert scanner._date_near(c, 50_000, Dated.LAST) is not None  # steps over the gap


def test_new_group_starts_at_initial_days(monkeypatch):
    monkeypatch.setattr(scanner, "NNTP", Dated)
    monkeypatch.setattr(scanner, "INITIAL_DAYS", 2)
    monkeypatch.setattr(scanner, "INITIAL", 20_000_000)  # the count alone would read the whole group
    monkeypatch.setattr(scanner, "BATCH", 5000)
    with SessionLocal() as db:
        g = Group(name="alt.binaries.f.dated")
        db.add(g)
        db.commit()
        pool = scanner.Pool(2)
        try:
            headers = scanner.scan_groups(pool, db, [g])
        finally:
            pool.close()
        assert 2880 <= headers <= 2880 + 1000 and g.last_article == Dated.LAST and g.active
        _drop(db, [g])


def test_group_far_behind_catches_up(monkeypatch):
    monkeypatch.setattr(scanner, "NNTP", Dated)
    monkeypatch.setattr(scanner, "CATCH_UP_DAYS", 1)
    monkeypatch.setattr(scanner, "BATCH", 5000)
    with SessionLocal() as db:
        behind = Group(name="alt.binaries.f.behind", last_article=1000)             # ~1.4M headers behind
        close = Group(name="alt.binaries.f.close", last_article=Dated.LAST - 500)   # nearly up to date
        db.add_all([behind, close])
        db.commit()
        pool = scanner.Pool(2)
        try:
            headers = scanner.scan_groups(pool, db, [behind, close])
        finally:
            pool.close()
        assert behind.last_article == close.last_article == Dated.LAST
        assert headers <= 1440 + 1000 + 500  # one day of the far one, the 500 of the near one
        _drop(db, [behind, close])

    monkeypatch.setattr(scanner, "CATCH_UP_DAYS", 0)  # off: a group behind reads all it missed
    with SessionLocal() as db:
        g = Group(name="alt.binaries.f.behind2", last_article=Dated.LAST - 20_000)
        db.add(g)
        db.commit()
        pool = scanner.Pool(2)
        try:
            assert scanner.scan_groups(pool, db, [g]) == 20_000
        finally:
            pool.close()
        _drop(db, [g])


def test_health_check(monkeypatch):
    from app import health

    class Answer:
        status = 200
        def __enter__(self):
            return self
        def __exit__(self, *a):
            pass

    monkeypatch.setattr(health.urllib.request, "urlopen", lambda url, timeout: Answer())
    assert health.main() == 0

    def down(url, timeout):
        raise OSError("connection refused")
    monkeypatch.setattr(health.urllib.request, "urlopen", down)
    assert health.main() == 1


def test_verdict_waits_for_the_pull_to_pass():
    """While catching up on week-old headers, a week-old post is not 'done' until the pull is past it."""
    now = datetime.utcnow()
    week = now - timedelta(days=7)
    v = scanner._verdict
    # incomplete, a week old by posting date, but the pull is right there: wait
    assert v(now, week, week + timedelta(minutes=5), 10, 100, 1, 1, None) is None
    # same post once the pull is 7 hours of posting time further: stale
    assert v(now, week, week + timedelta(hours=7), 10, 100, 1, 1, None) == "stale"
    # complete: ready as soon as the pull is 10 minutes past it
    assert v(now, week, week + timedelta(minutes=11), 100, 100, 1, 1, None) == "ready"
    # no pull position (older install): wall clock as before
    assert v(now, week, None, 10, 100, 1, 1, None) == "stale"
    assert v(now, now - timedelta(minutes=5), None, 100, 100, 1, 1, None) is None
