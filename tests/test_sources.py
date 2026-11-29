"""Telegram channels, archive.org, the SABnzbd look-alike and the shared index between installs."""
import os

import pytest
from app import archive, direct, newznab, peers, telegram
from app.db import SessionLocal
from app.models import DirectJob, Peer, Release, TelegramChannel
from conftest import ADMIN_KEY


@pytest.fixture(autouse=True)
def _not_for_the_metadata_tests():
    """Releases made here count as looked up already, so the metadata tests only see their own."""
    yield
    with SessionLocal() as db:
        db.query(Release).filter(Release.enriched_at.is_(None)).update(
            {Release.enriched_at: newznab.datetime.utcnow(), Release.genres: ""})
        db.commit()


def post(pid, inner, text="", when="2026-11-10T08:15:00+00:00", chan="films_nl"):
    return (f'<div class="tgme_widget_message_wrap js-widget_message_wrap">'
            f'<div class="tgme_widget_message text_not_supported_wrap js-widget_message" data-post="{chan}/{pid}">'
            f'<div class="tgme_widget_message_bubble">{inner}'
            + (f'<div class="tgme_widget_message_text js-message_text" dir="auto">{text}</div>' if text else "")
            + f'<div class="tgme_widget_message_footer compact js-message_footer"><span class="tgme_widget_message_meta">'
              f'<a class="tgme_widget_message_date" href="https://t.me/{chan}/{pid}">'
              f'<time datetime="{when}" class="time">08:15</time></a></span></div></div></div></div>')


def doc(pid, name, size, chan="films_nl"):
    return (f'<a class="tgme_widget_message_document_wrap" href="https://t.me/{chan}/{pid}?single">'
            '<div class="tgme_widget_message_document_icon accent_bg"></div><div class="tgme_widget_message_document">'
            f'<div class="tgme_widget_message_document_title accent_color" dir="auto">{name}</div>'
            f'<div class="tgme_widget_message_document_extra" dir="auto">{size}</div></div></a>')


def video(pid, chan="films_nl"):
    return (f'<a class="tgme_widget_message_video_player js-message_video_player" href="https://t.me/{chan}/{pid}">'
            '<time class="message_video_duration js-message_video_duration">1:52:03</time></a>')


def page(*posts, title="Films NL"):
    return f'<html><head><meta property="og:title" content="{title}"></head><body>{"".join(posts)}</body></html>'


PAGE_NEW = page(post(41, doc(41, "Night.Of.The.Living.Dead.1968.1080p.BluRay.x264-GRP.mkv", "1.4 GB")),
                post(42, doc(42, "Some.Show.S01E02.720p.WEB-DL.mkv", "512.5 MB")),
                post(43, doc(43, "holiday-photos.zip", "3 MB")),
                post(44, video(44), text="Nosferatu 1922 restored 1080p<br/>silent film"),
                post(45, "", text="just chatting"))
PAGE_OLD = page(post(39, doc(39, "Metropolis.1927.720p.WEBRip.mp4", "900 MB")))


def test_parse_page():
    title, posts = telegram.parse_page(PAGE_NEW)
    assert title == "Films NL" and [p["id"] for p in posts] == [41, 42, 43, 44, 45]
    assert posts[0]["files"] == [{"msg": 41, "name": "Night.Of.The.Living.Dead.1968.1080p.BluRay.x264-GRP.mkv",
                                  "size": int(1.4 * (1 << 30))}]
    assert posts[3]["videos"] == [44] and posts[3]["text"].startswith("Nosferatu 1922")
    assert posts[0]["date"].isoformat() == "2026-11-10T08:15:00"


def test_crawl_channel_and_newznab_split(client, monkeypatch):
    pages = {None: PAGE_NEW, 41: PAGE_OLD, 39: page()}
    asked = []

    def fetch(name, before=None):
        asked.append((name, before))
        return pages[before]

    with SessionLocal() as db:
        ch = TelegramChannel(name="films_nl")
        db.add(ch)
        db.commit()
        assert telegram.crawl(db, ch, fetch) == 4  # film, episode, captioned video, older film; not the zip/chat
        assert ch.last_post == 45 and ch.title == "Films NL" and asked == [("films_nl", None), ("films_nl", 41),
                                                                            ("films_nl", 39)]
        rels = {r.name: r for r in db.query(Release).filter(Release.origin == "telegram")}
        film = rels["Night.Of.The.Living.Dead.1968.1080p.BluRay.x264-GRP"]
        assert film.category == 2040 and film.year == 1968 and film.origin_ref["msg"] == 41
        assert rels["Some.Show.S01E02.720p.WEB-DL"].season == 1
        assert "Nosferatu 1922 restored 1080p" in rels and "Metropolis.1927.720p.WEBRip" in rels
        asked.clear()
        assert telegram.crawl(db, ch, fetch) == 0 and asked == [("films_nl", None)]  # nothing new: one page

    # Telegram releases are not on /api (a real downloader cannot use them), only on /direct/api
    r = client.get("/api", params={"t": "search", "q": "living dead", "apikey": ADMIN_KEY})
    assert "Living.Dead" not in r.text
    r = client.get("/direct/api", params={"t": "search", "q": "living dead", "apikey": ADMIN_KEY})
    assert "Night.Of.The.Living.Dead.1968" in r.text and "/direct/api?t=get" in r.text
    nzb = client.get("/direct/api", params={"t": "get", "id": film.guid, "apikey": ADMIN_KEY}).text
    assert f"nzbforge-direct-{film.guid}" in nzb and "<file " in nzb and "<segment " in nzb


def test_sabnzbd_lookalike(client, monkeypatch, tmp_path):
    monkeypatch.setattr(direct, "DIR", str(tmp_path))
    sab = lambda **p: client.get("/sabnzbd/api", params={"apikey": ADMIN_KEY, "output": "json", **p}).json()
    assert client.get("/sabnzbd/api", params={"mode": "version", "apikey": "wrong"}).json()["status"] is False
    assert sab(mode="version")["version"].startswith("4.")
    assert {"*", "tv", "movies"} <= {c["name"] for c in sab(mode="get_config")["config"]["categories"]}

    with SessionLocal() as db:
        film = db.query(Release).filter(Release.name == "Metropolis.1927.720p.WEBRip").one()
        guid = film.guid
    nzb = client.get("/direct/api", params={"t": "get", "id": guid, "apikey": ADMIN_KEY}).text
    # Radarr uploads the NZB it got as multipart form data (addfile), parameters in the query string
    r = client.post("/sabnzbd/api", params={"mode": "addfile", "cat": "movies", "apikey": ADMIN_KEY, "output": "json"},
                    files={"name": ("Metropolis.nzb", nzb, "application/x-nzb")})
    nzo = r.json()["nzo_ids"][0]
    assert [s["nzo_id"] for s in sab(mode="queue")["queue"]["slots"]] == [nzo]
    bad = client.post("/sabnzbd/api", params={"mode": "addfile", "apikey": ADMIN_KEY},
                      files={"name": ("x.nzb", "<nzb><file/></nzb>", "application/x-nzb")}).json()
    assert bad["status"] is False

    def fake_fetch(ref, dest, progress):
        assert ref["msg"] == 39
        os.makedirs(dest, exist_ok=True)
        path = os.path.join(dest, "Metropolis.1927.720p.WEBRip.mp4")
        with open(path, "wb") as f:
            f.write(b"x" * 1000)
        progress(1000, 1000)
        return path

    monkeypatch.setitem(direct.FETCHERS, "telegram", fake_fetch)
    with SessionLocal() as db:
        assert direct.run_one(db) is True and direct.run_one(db) is False
    assert sab(mode="queue")["queue"]["slots"] == []
    slot = sab(mode="history", category="movies")["history"]["slots"][0]
    assert slot["nzo_id"] == nzo and slot["status"] == "Completed" and slot["bytes"] == 1000
    assert slot["storage"] == os.path.join(str(tmp_path), "movies", "Metropolis.1927.720p.WEBRip")
    assert sab(mode="history", name="delete", value=nzo, del_files="1")["status"] is True
    assert not os.path.exists(slot["storage"]) and sab(mode="history")["history"]["slots"] == []

    # without a Telegram account the job fails with a clear reason
    monkeypatch.setitem(direct.FETCHERS, "telegram", telegram.download)
    monkeypatch.setattr(telegram, "SESSION", "")
    with SessionLocal() as db:
        direct.add(db, db.query(Release).filter(Release.guid == guid).one(), "movies")
        direct.run_one(db)
        job = db.query(DirectJob).order_by(DirectJob.id.desc()).first()
        assert job.status == "Failed" and "TELEGRAM_SESSION" in job.error
        db.delete(job)
        db.commit()


SEARCH = {"response": {"numFound": 3, "docs": [
    {"identifier": "night_of_the_living_dead", "title": "Night of the Living Dead", "year": "1968", "creator": "Image Ten"},
    {"identifier": "notld_1990", "title": "Night of the Living Dead", "year": "1990"},
    {"identifier": "bad id!", "title": "Night of the Living Dead", "year": "1968"}]}}
META = {"metadata": {"addeddate": "2004-05-13 12:00:00"}, "files": [
    {"name": "night_of_the_living_dead_512kb.mp4", "source": "derivative", "size": "200000000", "height": "360"},
    {"name": "night_of_the_living_dead.mp4", "source": "derivative", "size": "900000000", "height": "480"},
    {"name": "Night.of.the.Living.Dead.1968.avi", "source": "original", "size": "1400000000", "height": "480"},
    {"name": "__ia_thumb.jpg", "source": "original", "size": "100"}]}


def test_archive_parsing():
    items = archive.parse_search(SEARCH)
    assert [i["id"] for i in items] == ["night_of_the_living_dead", "notld_1990"]
    assert archive.is_the_film("Night of the Living Dead", 1968, "night of the living dead", 1969)
    assert not archive.is_the_film("Night of the Living Dead", 1990, "Night of the Living Dead", 1968)
    assert archive.is_the_film("The Kid", 1921, "Kid", None)
    assert archive.pick_file(META) == {"name": "night_of_the_living_dead.mp4", "size": 900000000, "height": 480}
    assert archive.release_name("Night of the Living Dead", 1968, 480) == "Night.Of.The.Living.Dead.1968.480p.WEBRip.x264-ARCHIVE"


def test_archive_search_on_direct_api(client, monkeypatch):
    calls = []

    def fake_get(url, timeout=20):
        calls.append(url)
        return SEARCH if "advancedsearch" in url else META

    monkeypatch.setattr(archive, "ENABLED", True)
    monkeypatch.setattr(archive, "_get_json", fake_get)
    archive._cache.clear()
    r = client.get("/direct/api", params={"t": "movie", "q": "Night of the Living Dead 1968", "cat": "2000",
                                          "apikey": ADMIN_KEY})
    assert "Night.Of.The.Living.Dead.1968.480p.WEBRip.x264-ARCHIVE" in r.text and "1990" not in r.text
    assert len(calls) == 2  # one search, one item (the 1990 film is another film)
    # by IMDb id (Radarr's usual search): the title comes from Cinemeta, the release gets the id
    monkeypatch.setattr("app.main._film_wanted", lambda p: ("Night of the Living Dead", 1968))
    r = client.get("/direct/api", params={"t": "movie", "imdbid": "0063350", "apikey": ADMIN_KEY})
    assert "ARCHIVE" in r.text and 'name="imdb" value="0063350"' in r.text
    assert "ARCHIVE" not in client.get("/api", params={"t": "movie", "imdbid": "0063350", "apikey": ADMIN_KEY}).text


def test_shared_index(client, monkeypatch):
    with SessionLocal() as db:
        db.add(Release(guid="a" * 40, name="Shared.Film.2024.1080p.WEB-DL.x264-GRP", searchname="shared film 2024",
                       group_name="alt.binaries.test", poster="p@x", posted=newznab.datetime(2026, 11, 1), size=10,
                       category=2040, files=1, files_data=[{"name": "a.mkv", "total": 1, "parts": [[1, "<m1@x>", 10]]}]))
        db.add(Release(guid="b" * 40, name="Private.Stuff.XXX", searchname="private stuff", group_name="g", poster="p",
                       posted=newznab.datetime(2026, 11, 1), size=1, category=6000, files=1,
                       files_data=[{"name": "b", "total": 1, "parts": [[1, "<m2@x>", 1]]}]))
        db.commit()

    assert client.get("/share/v1/releases", headers={"X-Api-Key": ADMIN_KEY}).status_code == 404  # off by default
    monkeypatch.setattr(peers, "SHARE", True)
    assert client.get("/share/v1/releases", headers={"X-Api-Key": "nope"}).status_code == 401
    body = client.get("/share/v1/releases", params={"after_id": 0, "limit": 1000},
                      headers={"X-Api-Key": ADMIN_KEY}).json()
    names = [d["name"] for d in body["releases"]]
    assert "Shared.Film.2024.1080p.WEB-DL.x264-GRP" in names and "Private.Stuff.XXX" not in names  # XXX not shared
    assert not any("ARCHIVE" in n for n in names)  # the Archive is asked live, not shared

    # another install takes them: what it already has is skipped, bad entries are refused
    shared = [d for d in body["releases"] if d["name"].startswith("Shared.Film")]
    evil = dict(shared[0], guid="c" * 40, name="Evil.Film.2024", files_data=[{"name": "x", "total": 1,
                                                                               "parts": [[1, "<a b>]]></x>", 1]]}])
    tg = dict(shared[0], guid="d" * 40, name="From.Telegram.2020.1080p", origin="telegram",
              origin_ref={"channel": "other_chan", "msg": 7, "file": "f.mkv"})
    with SessionLocal() as db:
        db.query(Release).filter(Release.guid == "a" * 40).delete()
        db.commit()
        pages = [{"releases": shared + [evil, tg], "next": 50}, {"releases": [], "next": 50}]
        got = peers.pull(db, "https://friend.example:8000", "key", fetch=lambda u, k, a: pages.pop(0))
        assert got == 2
        peer = db.query(Peer).one()
        assert peer.after_id == 50 and peer.received == 2 and peer.last_error is None
        a = db.query(Release).filter(Release.guid == "a" * 40).one()
        assert a.shared_from == "friend.example" and a.files_data[0]["parts"][0][1] == "<m1@x>"
        assert not db.query(Release).filter(Release.guid == "c" * 40).count()
        assert db.query(Release).filter(Release.guid == "d" * 40).one().origin_ref["channel"] == "other_chan"
    # what came from a peer is not handed on again
    again = client.get("/share/v1/releases", params={"limit": 1000}, headers={"X-Api-Key": ADMIN_KEY}).json()
    assert not any(d["guid"] in ("a" * 40, "d" * 40) for d in again["releases"])


def test_sources_admin_endpoints(client):
    h = {"X-Api-Key": ADMIN_KEY}
    assert client.post("/web/telegram", json={"name": "not a channel!"}, headers=h).status_code == 400
    assert client.post("/web/telegram", json={"name": "https://t.me/new_channel"}, headers=h).json()["name"] == "new_channel"
    assert client.post("/web/telegram", json={"name": "@NEW_channel"}, headers=h).status_code == 409
    s = client.get("/web/sources", headers=h).json()
    assert "new_channel" in [c["name"] for c in s["telegram"]["channels"]] and s["telegram"]["releases"] >= 4
    assert client.delete("/web/telegram/new_channel", headers=h).json()["ok"]
