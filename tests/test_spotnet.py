from concurrent.futures import Future
from datetime import datetime

import pytest
from app import spotnet
from app.db import SessionLocal
from app.models import Release, SpotBlock, SpotComment, SpotnetState, SpotReport
from conftest import ADMIN_KEY
from spotfake import (
    Key,
    comment_article,
    hashcash_msgid,
    nzb_articles,
    prepare,
    spot_head,
    spot_overview,
)
from sqlalchemy import select

H = {"X-Api-Key": ADMIN_KEY}
KEY = Key(seed=11)      # a spotter's own key
MOD = Key(seed=12)      # stands in for Spotnet's moderator key 2 (its private key is not public)
OTHER = Key(seed=13)
NOW = datetime.utcnow().strftime("%a, %d %b %Y %H:%M:%S +0000")
NZB = (b'<?xml version="1.0" encoding="UTF-8"?>\n<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
       b'<file poster="up@loader" date="1764504000" subject="Dune [1/2] - &quot;dune.mkv&quot; yEnc (1/2)">'
       b'<groups><group>alt.binaries.hdtv</group></groups><segments>'
       b'<segment bytes="700000" number="2">p2@up</segment><segment bytes="750000" number="1">p1@up</segment>'
       b'</segments></file>'
       b'<file poster="up@loader" date="1764504000" subject="Dune [2/2] - &quot;dune.par2&quot; yEnc (1/1)">'
       b'<groups><group>alt.binaries.hdtv</group></groups><segments>'
       b'<segment bytes="1000" number="1">par@up</segment></segments></file></nzb>')


@pytest.fixture
def mod_key(monkeypatch):
    monkeypatch.setitem(spotnet.RSA_KEYS, 2, MOD.modulus)


def test_rsa_and_base64():
    sig = KEY.sign(b"hello")
    assert spotnet.rsa_verify(b"hello", sig, KEY.modulus)
    assert not spotnet.rsa_verify(b"hellO", sig, KEY.modulus)
    assert not spotnet.rsa_verify(b"hello", sig, OTHER.modulus)
    assert not spotnet.rsa_verify(b"hello", "", KEY.modulus)
    # Spotnet's header form ('-s', '-p', no padding) decodes to the same key and signature
    assert spotnet.rsa_verify(b"hello", spotnet.unprepare_b64(prepare(sig)), spotnet.unprepare_b64(prepare(KEY.modulus)))
    assert spotnet.hashcash_ok(hashcash_msgid())
    assert spotnet.parse_subcats("a09b04c00d05d11z01") == {"a": [9], "b": [4], "c": [0], "d": [5, 11], "z": [1]}


def test_parse_header_self_signed():
    line, msgid = spot_overview(KEY, "Dune Part Two (2024) 2160p", tag="FLUX", subcats="a15b11c02c11d17z00")
    f = line.split("\t")
    spot = spotnet.parse_header(f[1], f[2], msgid)
    assert spot["verified"] and spot["title"] == "Dune Part Two (2024) 2160p" and spot["tag"] == "FLUX"
    assert spot["category"] == 0 and spot["size"] == 1234567 and spot["poster"] == "Spotter"
    assert spot["spotterid"] == spotnet.spotter_id(KEY.modulus)
    # no hashcash, or the spotter's signature is for another message id: refused
    assert spotnet.parse_header(f[1], f[2], "nohashcash@spot.net") is None
    assert spotnet.parse_header(f[1], f[2], hashcash_msgid("elders")) is None
    line, msgid = spot_overview(KEY, "Other", sign_key=OTHER, user_sig=False)
    f = line.split("\t")
    assert spotnet.parse_header(f[1], f[2], msgid)["spotterid"] == ""  # hashcash only, as in Spotweb
    line, msgid = spot_overview(KEY, "Other", sign_key=OTHER)
    f = line.split("\t")
    assert spotnet.parse_header(f[1], f[2], msgid)["verified"]  # header signature isn't required for key 7


def test_parse_header_spotnet_key(monkeypatch):
    monkeypatch.setitem(spotnet.RSA_KEYS, 3, OTHER.modulus)
    line, msgid = spot_overview(KEY, "Flikken Maastricht S18E01", keyid="3", sign_key=OTHER, user_sig=False,
                                msgid="abc@spot.net", subcats="a09b04c11d11z01")
    f = line.split("\t")
    spot = spotnet.parse_header(f[1], f[2], msgid)
    assert spot["verified"] and spot["keyid"] == 3
    assert spotnet.parse_header(f[1], f[2].replace("1234567", "1234568"), msgid) is None


@pytest.mark.parametrize("hcat,subcats,title,cat", [
    (0, "a15b11z00", "Dune", 2045),
    (0, "a09b11z00", "Dune", 2040),
    (0, "a00z00", "Old film", 2030),
    (0, "a09b04d11", "Show S01E01", 5040),     # no z: b4/d11 means series
    (0, "a05z02", "Een boek", 7020),
    (0, "a09d23", "x", 6000),
    (1, "a08z00", "Album", 3040),
    (1, "a00z00", "Album", 3010),
    (1, "a00z03", "Luisterboek", 3030),
    (2, "a00", "Game", 4050),
    (2, "a12", "PS3 game", 1000),
    (3, "a01", "Mac app", 4030),
    (3, "a00", "Win app", 4000),
])
def test_categories(hcat, subcats, title, cat):
    assert spotnet.spot_category(hcat, spotnet.parse_subcats(subcats), title) == cat


def test_spot_info_from_subcats():
    info = spotnet.spot_info(0, spotnet.parse_subcats("a15b11c02c11d04d17z00"), "Dune Part Two")
    assert info["resolution"] == "2160p" and info["source"] == "WEB-DL"
    assert info["subtitles"] == "Dutch" and info["languages"] == "Dutch"
    assert info["genres"] == "Comedy, Science Fiction"


def test_parse_full_and_nzb():
    full = spotnet.parse_full(spot_head("x@spot.net", nzb_ids=("n1@spot.net", "n2@spot.net")))
    assert full["nzb"] == ["n1@spot.net", "n2@spot.net"]
    assert full["description"] == "Mooi & goed\ntweede regel"  # unescaped & repaired, [br] -> newline
    assert full["image"].startswith("https://") and "imdb" in full["website"]
    files = spotnet.parse_nzb(spotnet.decode_nzb(nzb_articles(NZB, size=100)))
    assert [f["name"] for f in files] == ["dune.mkv", "dune.par2"]
    assert files[0]["parts"] == [[1, "p1@up", 750000], [2, "p2@up", 700000]]
    assert files[0]["groups"] == ["alt.binaries.hdtv"] and files[0]["poster"] == "up@loader"


def _spots(db, lines):
    return spotnet.store_spots(db, lines)


def test_store_spots_moderation_and_reports(client, mod_key):
    l1, m1 = spot_overview(KEY, "Ftdtest Film (2024) 1080p", tag="GRP", subcats="a09b11c02d04z00", date=NOW)
    l2, m2 = spot_overview(KEY, "Ftdtest Serie S02E03", subcats="a09b04c11z01", date=NOW, number=2)
    l3, m3 = spot_overview(KEY, "Ftdtest Spam", subcats="a09z00", date=NOW, number=3)
    old, _ = spot_overview(KEY, "Ftdtest Oud", date="Mon, 01 Jan 2001 00:00:00 +0000", number=4)
    with SessionLocal() as db:
        assert _spots(db, [l1, l2, l3, old, "garbage"]) == 3
        assert _spots(db, [l1]) == 0  # already there
        db.commit()
        film = db.scalar(select(Release).where(Release.spot_msgid == m1))
        assert film.category == 2040 and film.title == "Ftdtest Film" and film.year == 2024
        assert film.spot_tag == "GRP" and film.genres == "Comedy" and film.subtitles == "Dutch"
        serie = db.scalar(select(Release).where(Release.spot_msgid == m2))
        assert (serie.category, serie.season, serie.episode, serie.languages) == (5040, 2, 3, "Dutch")

        # a moderator's delete: the spot goes and won't come back
        cmd, _ = spot_overview(MOD, f"delete {m2}", keyid="2", sign_key=MOD, user_sig=False, date=NOW,
                               msgid="mod1@spot.net", left="r4nd0m")
        _spots(db, [cmd])
        db.commit()
        assert db.scalar(select(Release).where(Release.spot_msgid == m2)) is None
        assert _spots(db, [l2]) == 0 and db.get(SpotBlock, m2).reason == "removed by a moderator"

        # a forged delete (not signed with the moderator key) does nothing
        fake, _ = spot_overview(OTHER, f"delete {m1}", keyid="2", sign_key=OTHER, user_sig=False, date=NOW,
                                msgid="mod2@spot.net", left="r4nd0m")
        _spots(db, [fake])
        assert db.scalar(select(Release).where(Release.spot_msgid == m1)) is not None

        # spam reports: one reporter is counted, the second one removes the spot
        rep = lambda n, who: "\t".join([str(n), f"SPAM <{m3}> spam", f"{who} <r@spot.net>", NOW, f"<rep{n}@spot.net>",
                                        "", "10", "1"])
        assert spotnet.store_reports(db, [rep(1, "A"), rep(1, "A")]) == 1
        db.commit()
        assert db.scalar(select(Release).where(Release.spot_msgid == m3)).spot_reports == 1
        spotnet.store_reports(db, [rep(2, "B")])
        db.commit()
        assert db.scalar(select(Release).where(Release.spot_msgid == m3)) is None
        assert db.scalar(select(SpotReport.spot_msgid).where(SpotReport.msgid == "rep2@spot.net")) == m3

    r = client.get("/web/search", params={"q": "ftdtest film"}, headers=H).json()
    assert r["total"] == 1 and r["items"][0]["spot"] and r["items"][0]["spot_tag"] == "GRP"
    assert client.get("/api", params={"t": "search", "q": "ftdtest", "apikey": ADMIN_KEY}).text.count("<item>") == 1


def test_personal_dispose(client):
    line, msgid = spot_overview(KEY, "Eigen spot weg", date=NOW)
    with SessionLocal() as db:
        _spots(db, [line])
        db.commit()
        # signed by someone else: ignored; by the spotter's own key: removed
        for key, gone in ((OTHER, False), (KEY, True)):
            mid = hashcash_msgid(f"disp{gone}")
            cmd, _ = spot_overview(key, f"dispose {msgid}", keyid="2", user_sig=False, date=NOW, msgid=mid)
            _spots(db, [cmd])
            db.commit()
            assert (db.scalar(select(Release).where(Release.spot_msgid == msgid)) is None) == gone


class FakeConn:
    def __init__(self, articles):
        self.articles, self.asked = articles, []

    def head(self, m):
        self.asked.append(("HEAD", m))
        return self.articles.get(("HEAD", m))

    def body(self, m):
        self.asked.append(("BODY", m))
        return self.articles.get(("BODY", m))

    def article(self, m):
        return self.articles.get(("ARTICLE", m))

    def close(self):
        pass


class FakePool:
    size = 2

    def __init__(self, conn):
        self.conn = conn

    def submit(self, fn, group=None):
        f = Future()
        try:
            f.set_result(fn(self.conn))
        except Exception as e:
            f.set_exception(e)
        return f


def test_full_spot_nzb_and_comments(client, monkeypatch):
    line, msgid = spot_overview(KEY, "Ftdtest Grab Film (2023)", subcats="a09b11z00", date=NOW)
    parts = nzb_articles(NZB, size=120)
    ids = [f"nzbpart{i}@spot.net" for i in range(len(parts))]
    arts = {("HEAD", msgid): spot_head(msgid, nzb_ids=ids)}
    arts.update({("BODY", m): p for m, p in zip(ids, parts, strict=True)})
    c1, c2 = f"{msgid.split('@')[0]}.8.1.2@spot.net", f"{msgid.split('@')[0]}.3.1.3@spot.net"
    arts[("ARTICLE", c1)] = comment_article(KEY, c1, ["Top kwaliteit!"])
    arts[("ARTICLE", c2)] = comment_article(OTHER, "someother@spot.net", ["nep"])  # signature for another article
    conn = FakeConn(arts)
    pool = FakePool(conn)
    com = lambda n, m: "\t".join([str(n), "Re: film", "Lezer <c@spot.net>", NOW, f"<{m}>", f"<{msgid}>", "10", "1"])
    with SessionLocal() as db:
        _spots(db, [line])
        assert spotnet.store_comments(db, [com(1, c1), com(2, c2), com(3, "x.5.1.1@spot.net")]) == 2
        db.commit()
        assert spotnet.fetch_full(pool, db) >= 1
        assert spotnet.fetch_comments(pool, db) == 2
        rel = db.scalar(select(Release).where(Release.spot_msgid == msgid))
        assert rel.spot_nzb == ids and rel.spot_description.startswith("Mooi & goed")
        assert rel.poster_url == "https://img.example/p.jpg"
        assert (rel.spot_comments, rel.spot_rating) == (1, 8.0)
        assert db.scalar(select(SpotComment.verified).where(SpotComment.msgid == c2)) is False
        guid = rel.guid

    d = client.get(f"/web/release/{guid}", headers=H).json()
    assert d["spot_description"].startswith("Mooi") and d["file_list"] == []
    assert [c["body"] for c in d["comments"]] == ["Top kwaliteit!"] and d["comments"][0]["rating"] == 8

    # first grab: the NZB is downloaded from alt.binaries.ftd, then kept
    monkeypatch.setattr(spotnet.scanner, "HOST", "news.example")
    monkeypatch.setattr(spotnet.scanner, "NNTP", lambda *a, **k: conn)
    r = client.get("/api", params={"t": "get", "id": guid, "apikey": ADMIN_KEY})
    assert r.headers["content-type"].startswith("application/x-nzb")
    assert "<group>alt.binaries.hdtv</group>" in r.text and "p1@up" in r.text and 'poster="up@loader"' in r.text
    import xml.etree.ElementTree as ET  # compare the parsed subject: the serializer may quote it either way
    subjects = [f.get("subject") for f in ET.fromstring(r.text.split("\n", 2)[2]) if f.tag.endswith("file")]
    assert 'Dune [1/2] - "dune.mkv" yEnc (1/2)' in subjects
    asked = len(conn.asked)
    client.get("/api", params={"t": "get", "id": guid, "apikey": ADMIN_KEY})
    assert len(conn.asked) == asked  # not downloaded twice
    d = client.get(f"/web/release/{guid}", headers=H).json()
    assert [f["name"] for f in d["file_list"]] == ["dune.mkv", "dune.par2"] and d["size"] == 1451000 and d["files"] == 1


def test_grab_without_nzb_gives_error(client, monkeypatch):
    line, msgid = spot_overview(KEY, "Ftdtest Kapot", date=NOW)
    with SessionLocal() as db:
        _spots(db, [line])
        db.commit()
        guid = db.scalar(select(Release.guid).where(Release.spot_msgid == msgid))
    monkeypatch.setattr(spotnet.scanner, "HOST", "news.example")
    monkeypatch.setattr(spotnet.scanner, "NNTP", lambda *a, **k: FakeConn({}))
    r = client.get("/api", params={"t": "get", "id": guid, "apikey": ADMIN_KEY})
    assert 'code="300"' in r.text and "no longer on the server" in r.text


def test_pull_group_reads_in_batches(client, monkeypatch):
    lines = [spot_overview(KEY, f"Ftdtest Batch {i}", date=NOW, number=100 + i)[0] for i in range(5)]

    class Conn(FakeConn):
        current_group = None

        def group(self, name):
            assert name == "free.pt"
            return 100, 104

        def xover(self, a, b, encoding="utf-8"):
            assert encoding == "latin-1"
            return [ln for ln in lines if a <= int(ln.split("\t")[0]) <= b]

    monkeypatch.setattr(spotnet, "DAYS", 0)
    monkeypatch.setattr(spotnet.scanner, "BATCH", 2)
    pool = FakePool(Conn({}))
    with SessionLocal() as db:
        assert spotnet.pull_group(pool, db, "spots", spotnet.store_spots) == 5
        st = db.get(SpotnetState, "spots")
        assert (st.last_article, st.found, st.last_error) == (104, 5, None)
        assert spotnet.pull_group(pool, db, "spots", spotnet.store_spots) == 0  # nothing new

    s = client.get("/web/spotnet", headers=H).json()
    spots = next(g for g in s["groups"] if g["name"] == "spots")
    assert spots["group"] == "free.pt" and spots["last_article"] == 104 and s["spots"] >= 5


def test_pull_group_splits_ranges_that_time_out(client, monkeypatch):
    """A big XOVER range that times out is fetched in halves; a small piece that keeps failing is skipped,
    so the group moves on instead of stopping at the same article on every pass."""
    numbers = [100, 150, 200, 250, 300, 450]
    lines = [spot_overview(KEY, f"Ftdtest Split {n}", date=NOW, number=n)[0] for n in numbers]
    asked = []

    class Conn(FakeConn):
        current_group = None

        def group(self, name):
            return 100, 499

        def xover(self, a, b, encoding="utf-8"):
            asked.append((a, b))
            if b - a + 1 > 100 or a <= 450 <= b:  # big ranges and the piece with 450 time out
                raise TimeoutError("The read operation timed out")
            return [ln for ln in lines if a <= int(ln.split("\t")[0]) <= b]

    monkeypatch.setattr(spotnet, "DAYS", 0)
    monkeypatch.setattr(spotnet.scanner, "BATCH", 400)
    with SessionLocal() as db:
        if (old := db.get(SpotnetState, "spots")) is not None:  # left over from an earlier test
            db.delete(old)
            db.commit()
        assert spotnet.pull_group(FakePool(Conn({})), db, "spots", spotnet.store_spots) == 5
        st = db.get(SpotnetState, "spots")
        assert (st.last_article, st.last_error) == (499, None)
    assert asked[0] == (100, 499) and (400, 499) in asked  # halves, then the failing piece is given up
