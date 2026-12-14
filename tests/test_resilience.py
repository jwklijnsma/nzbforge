"""Dropped idle connections, timeouts and cross-group pipelining (the 'EOFError: connection closed' runs)."""
import threading
import time

from app import scanner
from app.db import SessionLocal
from app.models import Collection, Group


def overview(a, b, name="Pipe.Show.S01E01"):
    return [f'{n}\t"{name}.720p.HDTV.x264-GRP.part{n % 5 + 1:02d}.rar" yEnc ({n % 20 + 1}/20)\t'
            f"p@x\tMon, 23 Nov 2026 20:00:00 +0000\t<{n}@x>\t\t1000\t10" for n in range(a, b + 1)]


class Fake:
    made = []

    def __init__(self, *a, compress=None, **k):
        self.compressed = bool(compress)
        self.dead = False
        self.group_name = None
        Fake.made.append(self)

    def ping(self):
        if self.dead:
            raise EOFError("connection closed")

    def group(self, name):
        if self.dead:
            raise EOFError("connection closed")
        self.group_name = name
        return 1, 100

    def xover(self, a, b):
        if self.dead:
            raise EOFError("connection closed")
        return overview(a, b)

    def close(self):
        pass


def test_dead_idle_connections_are_replaced(monkeypatch):
    Fake.made = []
    monkeypatch.setattr(scanner, "NNTP", Fake)
    monkeypatch.setattr(scanner, "IDLE_CHECK", 0)
    pool = scanner.Pool(3)
    try:
        futs = [pool.xover("alt.binaries.x", i, i + 4) for i in range(1, 30, 5)]
        assert all(len(f.result()) == 5 for f in futs)
        for c in list(Fake.made):  # provider drops every idle connection (e.g. during finalize)
            c.dead = True
        before = len(Fake.made)
        futs = [pool.xover("alt.binaries.x", i, i + 4) for i in range(1, 30, 5)]
        assert all(len(f.result()) == 5 for f in futs)  # no EOFError reaches the caller
        assert len(Fake.made) > before
    finally:
        pool.close()


def test_dropped_connection_keeps_compression_on(monkeypatch):
    calls = []

    class Drop(Fake):
        def xover(self, a, b):
            calls.append(1)
            if len(calls) == 1:
                raise EOFError("connection closed inside compressed XOVER")
            return super().xover(a, b)

    Fake.made = []
    monkeypatch.setattr(scanner, "NNTP", Drop)
    pool = scanner.Pool(1)
    pool.compress = True
    try:
        assert len(pool.xover("alt.binaries.x", 1, 5).result()) == 5
        assert pool.compress is True
    finally:
        pool.close()


def test_timed_out_range_is_fetched_in_halves(client, monkeypatch):
    class Slow(Fake):
        def group(self, name):
            super().group(name)
            return 1, 800

        def xover(self, a, b):
            if b - a + 1 > 250:  # provider can't answer big ranges in time
                raise TimeoutError("The read operation timed out")
            return super().xover(a, b)

    Fake.made = []
    monkeypatch.setattr(scanner, "NNTP", Slow)
    monkeypatch.setattr(scanner, "BATCH", 800)
    monkeypatch.setattr(scanner, "INITIAL", 1000)
    with SessionLocal() as db:
        g = Group(name="alt.binaries.slowrange")
        db.add(g)
        db.commit()
        pool = scanner.Pool(2)
        try:
            assert scanner.scan_group(pool, db, g) == 800
        finally:
            pool.close()
        assert g.last_article == 800 and g.last_error is None
        db.query(Collection).filter_by(group_id=g.id).delete()
        db.commit()


def test_small_groups_are_pulled_in_parallel(client, monkeypatch):
    lock, active, peak = threading.Lock(), [0], [0]

    def busy(seconds):
        with lock:
            active[0] += 1
            peak[0] = max(peak[0], active[0])
        try:
            time.sleep(seconds)
        finally:
            with lock:
                active[0] -= 1

    class Latent(Fake):
        def group(self, name):
            busy(0.03)
            self.group_name = name
            return 1, 10

        def xover(self, a, b):
            busy(0.03)
            return overview(a, b, self.group_name.replace(".", "_"))

    Fake.made = []
    monkeypatch.setattr(scanner, "NNTP", Latent)
    with SessionLocal() as db:
        groups = [Group(name=f"alt.binaries.small{i:02d}") for i in range(24)]
        db.add_all(groups)
        db.commit()
        done = []
        pool = scanner.Pool(8)
        t = time.monotonic()
        try:
            total = scanner.scan_groups(pool, db, groups, done=lambda i, g, n, e: done.append((i, n, e)))
        finally:
            pool.close()
        took = time.monotonic() - t
        assert total == 240 and [d[0] for d in done] == list(range(24)) and all(d[2] is None for d in done)
        assert all(g.last_article == 10 for g in groups)
        # Parallelism is checked by counting overlapping NNTP calls, not by wall time: on a busy CI runner
        # (three Python versions at once on one self-hosted machine) the timing alone was flaky.
        assert peak[0] > 1, peak[0]
        # one group after the other takes >= 1.44 s; stay clearly under that.
        assert took < 24 * 0.06, took
        for g in groups:
            db.query(Collection).filter_by(group_id=g.id).delete()
        db.commit()


def test_ingest_bulk_new_and_existing_collections(client):
    with SessionLocal() as db:
        g = Group(name="alt.binaries.bulk")
        db.add(g)
        db.commit()
        scanner.ingest(db, g, overview(1, 10, "Bulk.A") + overview(1, 3, "Bulk.B"))
        scanner.ingest(db, g, overview(11, 20, "Bulk.A"))  # same collection, next batch
        cols = {c.base: c for c in db.query(Collection).filter_by(group_id=g.id)}
        assert len(cols) == 2
        a = next(c for b, c in cols.items() if b.startswith("Bulk.A"))
        assert sum(len(f["parts"]) for f in scanner.collection_data(db, a).values()) == 20
        assert a.have == 20 and len(a.data) and db.query(scanner.CollectionChunk).filter_by(collection_id=a.id).count() == 1
        db.query(Collection).filter_by(group_id=g.id).delete()
        db.commit()


def test_big_upload_over_many_batches_becomes_one_complete_release(client):
    """Parts arriving over many batches end up in one release with every segment, in order."""
    with SessionLocal() as db:
        g = Group(name="alt.binaries.chunks")
        db.add(g)
        db.commit()
        old = "Mon, 23 Nov 2026 20:00:00 +0000"

        def lines(parts):
            return [f'{n}\t[{n % 3 + 1}/3] - "Big.Upload.2024.1080p.part{n % 3 + 1}.rar" yEnc ({n // 3 + 1}/10)\t'
                    f"p@x\t{old}\t<{n}@x>\t\t100\t1" for n in parts]

        for a in range(0, 30, 4):  # 8 batches, each adding a few parts to the same collection
            scanner.ingest(db, g, lines(range(a, min(a + 4, 30))))
        col = db.query(Collection).filter_by(group_id=g.id).one()
        assert col.have == 30 and col.files == {f"Big.Upload.2024.1080p.part{i}.rar": 10 for i in (1, 2, 3)}
        assert scanner.finalize(db) >= 1
        rel = db.query(scanner.Release).filter_by(name="Big.Upload.2024.1080p", group_name=g.name).one()
        assert [len(f["parts"]) for f in rel.files_data] == [10, 10, 10]
        assert [p[0] for p in rel.files_data[0]["parts"]] == list(range(1, 11))
        assert db.query(Collection).filter_by(group_id=g.id).count() == 0
        assert db.query(scanner.CollectionChunk).count() == 0  # chunks went with the collection
        rel.enriched_at, rel.genres = scanner.datetime.utcnow(), ""
        db.commit()


def test_collection_from_before_counters_is_upgraded(client):
    with SessionLocal() as db:
        g = Group(name="alt.binaries.legacy")
        db.add(g)
        db.commit()
        when = scanner.datetime(2026, 11, 20)
        db.add(Collection(group_id=g.id, poster="p@x", base="Legacy.Show.S01E01.720p", set_total=None, posted=when,
                          updated=when, data={"Legacy.Show.S01E01.720p.mkv": {"total": 2, "parts": {"1": ["<1@x>", 5]}}}))
        db.commit()
        scanner.ingest(db, g, [f'2\t"Legacy.Show.S01E01.720p.mkv" yEnc (2/2)\tp@x\tFri, 20 Nov 2026 00:00:00 +0000'
                               f"\t<2@x>\t\t5\t1"])
        col = db.query(Collection).filter_by(group_id=g.id).one()
        assert col.have == 2 and col.files == {"Legacy.Show.S01E01.720p.mkv": 2}
        assert scanner.finalize(db) >= 1
        rel = db.query(scanner.Release).filter_by(group_name=g.name).one()
        assert [p[1] for p in rel.files_data[0]["parts"]] == ["<1@x>", "<2@x>"]
        rel.enriched_at, rel.genres = scanner.datetime.utcnow(), ""  # keep it out of the metadata tests
        db.commit()


def test_fast_date_parser_matches_email_parser():
    from email.utils import parsedate_to_datetime
    from datetime import timezone
    for s in ("Mon, 23 Nov 2026 20:00:00 +0000", "Mon, 23 Nov 2026 21:30:05 +0130", "23 Nov 2026 20:00:00 GMT",
              "Tue, 1 Dec 2026 01:02:03 -0500", "Mon, 23 Nov 2026 20:00 +0000", "Mon, 23 Nov 2026 20:00:00 CET",
              "1 jan 2026 00:00:00 +0000"):
        d = parsedate_to_datetime(s)
        assert scanner.parse_date(s) == (d.astimezone(timezone.utc).replace(tzinfo=None) if d.tzinfo else d), s
