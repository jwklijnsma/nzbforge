"""Regression tests for the security review (docs/security-review.md): one test per fixed finding."""
import base64
import os
import time
import urllib.error
import xml.etree.ElementTree as ET
import zlib
from datetime import datetime

import pytest
from conftest import ADMIN_KEY, fake_conn

from app import downloader, enrich, newznab as nz, nzb, oidc, scanner, spotnet
from app.db import SessionLocal
from app.main import SECURITY_HEADERS, admin_key_problem, app
from app.models import Release, User

H = {"X-Api-Key": ADMIN_KEY}


def release(name="Some.Release.2024", guid="sec-1", **kw):
    return Release(guid=guid, name=name, searchname=name.lower(), group_name="alt.binaries.test", poster="p@x",
                   posted=datetime(2026, 1, 2, 3, 4, 5), size=1, category=7000, files=1,
                   files_data=kw.pop("files_data", [{"name": "a.bin", "total": 1, "parts": [[1, "m1@x", 10]]}]), **kw)


def nzb_root(text):
    """Parse an NZB the way a client does (after the DOCTYPE line)."""
    return ET.fromstring(text.split("\n", 2)[2])


# ---------- XML output: valid and not injectable ----------
EVIL = 'a\x00b\x01c\x08d\x0be\x0cf\x1fg\ud800h\ufffe"><injected/><![CDATA[ & \r\n'


def test_rss_with_control_characters_is_valid_xml():
    r = release(name="evil\x01name" + EVIL, overview="x\x02y")
    r.poster, r.group_name = EVIL, EVIL
    root = ET.fromstring(nz.rss_xml([r], 1, 0, "http://h", "k").encode())
    assert root.find("channel/item/title") is not None
    assert root.find(".//injected") is None


def test_error_and_caps_are_valid_xml():
    assert ET.fromstring(nz.error_xml(300, EVIL)).get("code") == "300"
    assert ET.fromstring(nz.caps_xml("http://h/" + EVIL)).tag == "caps"


def test_nzb_with_hostile_values_is_valid_and_has_no_extra_elements():
    r = release(name=EVIL, files_data=[
        {"name": EVIL, "total": 3, "subject": EVIL, "poster": EVIL, "groups": [EVIL], "date": "oops",
         "parts": [[1, "ok@x", 10], [2, "</segment><evil/>@x", 10], [3, "bad id@x", "NaN"], ["x", "<a@b>", -5]]}])
    root = nzb_root(nzb.build_nzb(r))
    ns = {"n": nzb.NS}
    assert root.findall(".//n:evil", ns) == [] and root.findall(".//n:injected", ns) == []
    segs = root.findall(".//n:segment", ns)
    assert [s.text for s in segs] == ["ok@x", "a@b"]  # the ones that are not message ids are left out
    assert all(s.get("bytes").isdigit() and s.get("number").isdigit() for s in segs)
    assert len(root.findall(".//n:file", ns)) == 1


def test_nzb_segment_limit(monkeypatch):
    monkeypatch.setattr(nzb, "MAX_SEGMENTS", 3)
    r = release(files_data=[{"name": "a", "total": 5, "parts": [[i, f"m{i}@x", 1] for i in range(1, 6)]}])
    with pytest.raises(ValueError, match="segments"):
        nzb.build_nzb(r)


def test_nzb_keeps_ordinary_content():
    root = nzb_root(nzb.build_nzb(release(name="Café Ünïcode")))
    f = root.find("{%s}file" % nzb.NS)
    assert f.get("poster") == "p@x" and f.get("date") and "Café Ünïcode" in f.get("subject")


# ---------- download header ----------
@pytest.mark.parametrize("name", ["Caf\u00e9 \u2013 name 2024", 'a"; filename="evil.exe', "x\r\nSet-Cookie: a=b", "../../etc/passwd"])
def test_nzb_download_header_is_safe(client, name):
    guid = "hdr-" + str(abs(hash(name)))
    with SessionLocal() as db:
        db.add(release(name=name, guid=guid))
        db.commit()
    r = client.get("/api", params={"t": "get", "id": guid, "apikey": ADMIN_KEY})
    assert r.status_code == 200
    cd = r.headers["content-disposition"]
    assert cd.startswith("attachment; filename=\"") and "\r" not in cd and "\n" not in cd
    assert cd.count("filename=") == 1 and cd.count("filename*=") == 1
    fallback = cd.split('"')[1]
    assert fallback.isascii() and "/" not in fallback and '"' not in fallback and fallback.endswith(".nzb")


# ---------- authentication and authorisation: every route has a policy ----------
PUBLIC = {("GET", "/healthz"), ("GET", "/api"), ("GET", "/web/sso"), ("GET", "/web/sso-key"), ("GET", "/auth/login"),
          ("GET", "/auth/callback"), ("GET", "/auth/logout")}
USER = {("GET", "/web/me"), ("GET", "/web/search"), ("GET", "/web/categories"), ("GET", "/web/release/{guid}"),
        ("POST", "/web/release/{guid}/send"), ("GET", "/web/stats"), ("GET", "/web/jobs")}
ADMIN = {("POST", "/web/maintenance/reindex"), ("POST", "/web/maintenance/cleanup"), ("GET", "/web/maintenance"),
         ("GET", "/web/groups"), ("POST", "/web/groups"), ("PATCH", "/web/groups/{name}"),
         ("DELETE", "/web/groups/{name}"), ("POST", "/web/groups/import"), ("POST", "/web/pull"),
         ("GET", "/web/spotnet")}


def app_routes():
    return {(m, r.path) for r in app.routes if hasattr(r, "methods") for m in r.methods - {"HEAD", "OPTIONS"}
            if r.path.startswith(("/web", "/auth", "/api", "/healthz"))}


def test_every_route_has_an_access_policy():
    """A new route fails here until it is listed as public, user or admin (and so gets the tests below)."""
    assert app_routes() == PUBLIC | USER | ADMIN


def _call(client, method, path, headers=None):
    path = path.replace("{guid}", "nope").replace("{name}", "alt.binaries.nope")
    body = {"name": "alt.binaries.zz", "active": True, "pattern": "alt.binaries.*", "groups": []}
    return client.request(method, path, headers=headers or {}, json=body if method in ("POST", "PATCH") else None)


@pytest.fixture(scope="module")
def plain_key(client):
    with SessionLocal() as db:
        db.add(User(username="plain-user", api_key="plain-user-key-0123456789", is_admin=False))
        db.commit()
    return "plain-user-key-0123456789"


@pytest.mark.parametrize("method,path", sorted(USER | ADMIN))
def test_routes_reject_missing_and_wrong_keys(client, method, path):
    assert _call(client, method, path).status_code == 401
    assert _call(client, method, path, {"X-Api-Key": "wrong"}).status_code == 401
    assert _call(client, method, path, {"X-Api-Key": ""}).status_code == 401


@pytest.mark.parametrize("method,path", sorted(ADMIN))
def test_admin_routes_reject_non_admin(client, plain_key, method, path):
    assert _call(client, method, path, {"X-Api-Key": plain_key}).status_code == 403


@pytest.mark.parametrize("method,path", sorted(USER))
def test_user_routes_accept_non_admin(client, plain_key, method, path):
    assert _call(client, method, path, {"X-Api-Key": plain_key}).status_code not in (401, 403)


def test_newznab_rejects_bad_keys_without_detail(client, plain_key):
    for key in ("", "x", "' OR '1'='1", ADMIN_KEY.upper(), ADMIN_KEY + " "):
        r = client.get("/api", params={"t": "search", "q": "a", "apikey": key})
        assert 'code="100"' in r.text and "<item>" not in r.text
    # a plain user's key works for search and cannot reach the admin API
    assert "<rss" in client.get("/api", params={"t": "search", "apikey": plain_key}).text


def test_api_docs_are_off_by_default(client):
    for path in ("/docs", "/redoc", "/openapi.json"):
        assert client.get(path).status_code == 404


def test_security_headers(client):
    for path, hdrs in (("/api?t=caps", {}), ("/web/me", H), ("/healthz", {})):
        r = client.get(path, headers=hdrs)
        for k, v in SECURITY_HEADERS:
            assert r.headers[k.decode()] == v.decode(), path
    assert client.get("/web/me", headers=H).headers["cache-control"] == "no-store"
    assert "content-security-policy" not in client.get("/web/me", headers=H).headers  # JSON, not a page
    assert "frame-ancestors 'none'" in client.get("/healthz").headers["content-security-policy"]


def test_admin_key_must_not_be_a_placeholder():
    assert admin_key_problem("change-me-to-a-long-random-string")
    assert admin_key_problem("short")
    assert admin_key_problem("0123456789abcdef0123456789abcdef") is None


# ---------- input validation ----------
@pytest.mark.parametrize("name", ["", "a b", "alt.binaries.x\r\nPOST", "alt/binaries", "x" * 300, "-bad", "a;b"])
def test_group_names_are_validated(client, name):
    r = client.post("/web/groups", json={"name": name}, headers=H)
    assert r.status_code in (400, 422)


def test_group_import_pattern_is_validated(client, monkeypatch):
    monkeypatch.setattr(scanner, "HOST", "news.example")
    r = client.post("/web/groups/import", json={"pattern": "alt.binaries.*\r\nPOST"}, headers=H)
    assert r.status_code == 400


def test_reindex_bad_date_is_a_400(client):
    assert client.post("/web/maintenance/reindex", params={"since": "not-a-date"}, headers=H).status_code == 400


@pytest.mark.parametrize("payload", ["' OR 1=1 --", "'; DROP TABLE releases; --", "%", "_", '"', "a" * 5000, "\x00"])
def test_search_inputs_are_parameters(client, payload):
    with SessionLocal() as db:
        assert db.query(Release).count() >= 0
    for params in ({"q": payload}, {"cat": payload}, {"maxage": payload}, {"sort": payload}, {"order": payload},
                   {"resolution": payload}, {"lang": payload}):
        r = client.get("/web/search", params=params, headers=H)
        assert r.status_code == 200, params
    for params in ({"q": payload}, {"cat": payload}, {"season": payload}, {"tvdbid": payload}, {"imdbid": payload}):
        assert client.get("/api", params={"t": "search", "apikey": ADMIN_KEY, **params}).status_code == 200
    assert client.get("/web/search", params={"limit": 10**9, "offset": -5}, headers=H).status_code in (200, 422)
    with SessionLocal() as db:
        assert db.query(Release).count() >= 0  # the table is still there


def test_search_text_is_bounded():
    with SessionLocal() as db:
        conds = nz._conditions(db, "w " * 500, None, None, None, None)
    assert len(conds) <= nz.MAX_TERMS


# ---------- NNTP ----------
def test_nntp_command_with_line_break_is_refused():
    c = fake_conn(b"211 1 1 1 g\r\n")
    for bad in ("alt.x\r\nPOST", "alt.x\nPOST", "alt.x\0"):
        with pytest.raises(RuntimeError, match="control character"):
            c.group(bad)
    with pytest.raises(RuntimeError):
        c.body("id@x>\r\nQUIT")
    assert c.sock.sent == []  # nothing reached the socket


def test_nntp_reply_without_end_is_bounded(monkeypatch):
    monkeypatch.setattr(scanner, "MAX_RESPONSE", 1 << 20)
    c = fake_conn(b"224 ok\r\n" + b"a" * (3 << 20), chunk=1 << 18)
    with pytest.raises(scanner.ResponseTooLarge):
        c.xover(1, 10)


def test_nntp_compression_bomb_is_bounded(monkeypatch):
    monkeypatch.setattr(scanner, "MAX_RESPONSE", 1 << 20)
    bomb = zlib.compress(b"0" * (64 << 20), 9)  # about 64 KB that unpack to 64 MB
    assert len(bomb) < 100_000
    c = fake_conn(b"224 ok\r\n" + bomb, chunk=1 << 16)
    t0 = time.monotonic()
    with pytest.raises(scanner.ResponseTooLarge):
        c.xover(1, 10)
    assert time.monotonic() - t0 < 5


def test_nntp_status_line_without_newline_is_bounded():
    c = fake_conn(b"2" * 200_000, chunk=1 << 16)
    with pytest.raises(EOFError, match="too long"):
        c._status()


def test_nntp_oversized_reply_is_not_retried_or_reused():
    """The pool drops the connection and gives up at once (a hostile reply is not asked for four times)."""
    calls = []

    class C:
        current_group = None
        compressed = False

        def close(self):
            calls.append("closed")

    pool = scanner.Pool.__new__(scanner.Pool)
    pool._lock, pool._open, pool._all, pool.compress = __import__("threading").Lock(), 1, [], True
    c = C()
    pool._acquire = lambda fresh=False: c

    def boom(conn):
        calls.append("fn")
        raise scanner.ResponseTooLarge("too big")
    with pytest.raises(scanner.ResponseTooLarge):
        pool._call(boom)
    assert calls == ["fn", "closed"] and pool.compress is True


def test_nntp_tls_verifies_certificates(monkeypatch):
    """NNTP_SSL=1 uses a verifying context with hostname checking; there is no fall back to plaintext."""
    import ssl
    seen = {}

    class Raw:
        def settimeout(self, t):
            pass

        def close(self):
            pass

    class Ctx:
        verify_mode, check_hostname = ssl.CERT_REQUIRED, True

        def wrap_socket(self, raw, server_hostname=None):
            seen["host"] = server_hostname
            raise ssl.SSLCertVerificationError("certificate verify failed")

    real = ssl.create_default_context()
    assert real.verify_mode == ssl.CERT_REQUIRED and real.check_hostname
    monkeypatch.setattr(scanner.socket, "create_connection", lambda *a, **k: Raw())
    monkeypatch.setattr(scanner.ssl, "create_default_context", lambda: Ctx())
    with pytest.raises(ssl.SSLCertVerificationError):
        scanner.NNTP("news.example", 563, "", "", use_ssl=True)
    assert seen["host"] == "news.example"


# ---------- OIDC ----------
@pytest.mark.parametrize("bad", ["//evil.example", "/\\evil.example", "/a\\b", "https://evil.example", "evil",
                                 "/ok\r\nSet-Cookie: x=y", "/" + "a" * 2000, "", None])
def test_sso_next_must_stay_on_this_site(bad):
    assert oidc.safe_next(bad) == "/"


@pytest.mark.parametrize("good", ["/", "/?q=a", "/release/abc#x"])
def test_sso_next_keeps_local_paths(good):
    assert oidc.safe_next(good) == good


def test_sso_login_stores_a_safe_next():
    o = oidc.OIDC("https://idp.example/", "c", "s", "https://app.example")
    o.metadata = lambda: {"authorization_endpoint": "https://idp.example/auth"}
    o.login_url("/\\evil.example")
    assert [v["next"] for v in o._pending.values()] == ["/"]


# ---------- Spotnet signatures ----------
def test_rsa_verify_refuses_oversized_keys_quickly():
    big = base64.b64encode(os.urandom(4000)).decode()
    t0 = time.monotonic()
    assert spotnet.rsa_verify(b"m", big, big, "AQAB") is False                      # modulus and signature too big
    assert spotnet.rsa_verify(b"m", "AQAB", spotnet.RSA_KEYS[3], big) is False       # exponent too big
    assert spotnet.rsa_verify(b"m", "A" * 100_000, "A" * 100_000, "A" * 100_000) is False
    assert time.monotonic() - t0 < 1


def test_rsa_verify_still_checks_signatures():
    assert spotnet.rsa_verify(b"m", base64.b64encode(os.urandom(48)).decode(), spotnet.RSA_KEYS[3]) is False


# ---------- outbound HTTP ----------
@pytest.mark.parametrize("url", ["file:///etc/passwd", "gopher://h/", "ftp://h/", "http://user:pw@h:6789", "http://", "h:6789", ""])
def test_downloader_url_must_be_plain_http(url):
    with pytest.raises(RuntimeError, match="DOWNLOADER_URL"):
        downloader._check_url(url)


def test_downloader_url_accepts_http_and_https():
    assert downloader._check_url("http://nzbget:6789") and downloader._check_url("https://sab.example/")


def test_downloader_does_not_follow_redirects(monkeypatch):
    """A redirect would carry the NZBGet credentials or the SABnzbd key to another host."""
    handler = downloader._NoRedirect()
    req = downloader.urllib.request.Request("http://nzbget:6789/jsonrpc", headers={"Authorization": "Basic x"})
    assert handler.redirect_request(req, None, 302, "Found", {}, "http://evil.example/") is None


def test_downloader_errors_do_not_leak_the_api_key(monkeypatch):
    def fake_open(req, timeout=None):
        raise urllib.error.HTTPError(req.full_url, 403, "no", {}, None)
    monkeypatch.setattr(downloader, "KIND", "sabnzbd")
    monkeypatch.setattr(downloader, "URL", "http://sab:8080")
    monkeypatch.setattr(downloader, "APIKEY", "CANARY-SAB-KEY")
    monkeypatch.setattr(downloader._opener, "open", fake_open)
    with pytest.raises(RuntimeError) as e:
        downloader.send("<nzb/>", "Title", 5000)
    assert "CANARY" not in str(e.value) and "403" in str(e.value)


def test_downloader_filename_cannot_break_the_upload(monkeypatch):
    sent = {}

    class R:
        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

        def read(self, n=-1):
            return b'{"status": true}'

    def fake_open(req, timeout=None):
        sent["body"] = req.data.decode()
        return R()
    monkeypatch.setattr(downloader, "KIND", "sabnzbd")
    monkeypatch.setattr(downloader, "URL", "http://sab:8080")
    monkeypatch.setattr(downloader._opener, "open", fake_open)
    downloader.send("<nzb/>", 'x"\r\nContent-Type: text/evil\r\n\r\n', 5000)
    head = sent["body"].split("\r\n\r\n", 1)[0]
    assert head.count("\r\n") == 2 and "text/evil" not in head.split("\r\n")[1]


def test_downloader_reply_is_bounded(monkeypatch):
    read = {}

    class R:
        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

        def read(self, n=-1):
            read["n"] = n
            return b'{"result": 1}'
    monkeypatch.setattr(downloader._opener, "open", lambda req, timeout=None: R())
    downloader._open(downloader.urllib.request.Request("http://h/"))
    assert read["n"] == downloader.MAX_REPLY


def test_metadata_links_must_be_http():
    for bad in ("javascript:alert(1)", "data:text/html,x", "//evil", " file:///x", None, 5, ""):
        assert enrich._http_url(bad) is None
    assert enrich._http_url("https://static.tvmaze.com/a.jpg") and enrich._http_url(" HTTP://x/y ")


def test_send_error_text_does_not_leak_internals(client, monkeypatch):
    with SessionLocal() as db:
        db.add(release(guid="send-leak"))
        db.commit()

    def boom(*a, **k):
        raise OSError("connect to secret-host.internal:6789 failed")
    monkeypatch.setattr(downloader, "send", boom)
    r = client.post("/web/release/send-leak/send", headers=H)
    assert r.status_code == 502 and "secret-host" not in r.text


# ---------- API key IP allowlist (app/netacl.py) ----------
def test_netacl_parsing_and_matching(monkeypatch):
    from app import netacl
    monkeypatch.delenv("NZBFORGE_API_ALLOWED_IPS", raising=False)
    assert netacl.ip_allowed("203.0.113.9")  # off by default
    monkeypatch.setenv("NZBFORGE_API_ALLOWED_IPS", "192.168.1.10, 10.0.0.0/8; fd00::/8, bogus")
    assert netacl.ip_allowed("192.168.1.10") and netacl.ip_allowed("10.2.3.4") and netacl.ip_allowed("fd00::1")
    assert not netacl.ip_allowed("192.168.1.11") and not netacl.ip_allowed("203.0.113.9")
    assert netacl.ip_allowed("::ffff:10.2.3.4")  # an IPv4 client on a dual-stack socket
    assert not netacl.ip_allowed("not-an-ip")
    # a list of only bad entries lets nobody in instead of everybody
    monkeypatch.setenv("NZBFORGE_API_ALLOWED_IPS", "bogus")
    assert not netacl.ip_allowed("10.2.3.4")


def test_api_key_refused_from_ip_outside_allowlist(client, monkeypatch):
    monkeypatch.setenv("NZBFORGE_API_ALLOWED_IPS", "203.0.113.0/24")  # the test client is "testclient", not in it
    assert client.get("/web/me", headers=H).status_code == 403
    r = client.get("/api", params={"t": "search", "apikey": ADMIN_KEY})
    assert "not allowed from this IP" in r.text
    monkeypatch.setenv("NZBFORGE_API_ALLOWED_IPS", "testclient")  # not an IP: ignored, so still closed
    assert client.get("/web/me", headers=H).status_code == 403


def test_api_key_allowed_from_listed_ip_and_via_trusted_proxy(client, monkeypatch):
    monkeypatch.setenv("NZBFORGE_API_ALLOWED_IPS", "198.51.100.7")
    monkeypatch.setenv("NZBFORGE_API_TRUST_PROXY", "1")
    ok = {**H, "X-Forwarded-For": "1.2.3.4, 198.51.100.7"}  # last entry = the one the proxy added
    assert client.get("/web/me", headers=ok).status_code == 200
    forged = {**H, "X-Forwarded-For": "198.51.100.7, 1.2.3.4"}
    assert client.get("/web/me", headers=forged).status_code == 403
    monkeypatch.delenv("NZBFORGE_API_TRUST_PROXY")
    assert client.get("/web/me", headers=ok).status_code == 403  # header ignored without the option
