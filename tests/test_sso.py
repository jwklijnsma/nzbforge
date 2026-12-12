"""Single sign-on (app/oidc.py, /auth/* and /web/sso-key) against a fake OIDC provider."""
import base64
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlparse

import pytest

from app import main
from app.oidc import OIDC, OIDCError


def _jwt(claims: dict) -> str:
    def enc(d):
        return base64.urlsafe_b64encode(json.dumps(d).encode()).rstrip(b"=").decode()
    return f"{enc({'alg': 'RS256'})}.{enc(claims)}.sig"


class FakeIdP:
    """Discovery + token endpoint. The test sets the claims the next token carries."""

    def __init__(self):
        self.claims: dict = {}
        self.token_status = 200
        self.last: dict = {}
        idp = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _json(self, code, data):
                body = json.dumps(data).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path.endswith("/.well-known/openid-configuration"):
                    return self._json(200, {"issuer": idp.issuer,
                                            "authorization_endpoint": idp.base + "/authorize",
                                            "token_endpoint": idp.base + "/token",
                                            "end_session_endpoint": idp.base + "/end"})
                return self._json(404, {})

            def do_POST(self):
                n = int(self.headers.get("Content-Length", 0))
                idp.last = {k: v[0] for k, v in parse_qs(self.rfile.read(n).decode()).items()}
                if idp.token_status != 200:
                    return self._json(idp.token_status, {"error": "invalid_grant"})
                return self._json(200, {"access_token": "at", "id_token": _jwt(idp.claims)})

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.base = f"http://127.0.0.1:{self.srv.server_address[1]}"
        self.issuer = self.base + "/application/o/nzbforge/"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def close(self):
        self.srv.shutdown()
        self.srv.server_close()


@pytest.fixture
def idp():
    i = FakeIdP()
    yield i
    i.close()


@pytest.fixture
def sso(idp, monkeypatch, client):
    oidc = OIDC(idp.issuer, "nzbforge", "s3cret", "http://testserver", ["homelab-admins"],
                cookie="nzbforge_session")
    monkeypatch.setattr(main, "OIDC_CLIENT", oidc)
    monkeypatch.setattr(main, "SSO_ADMIN_GROUPS", {"homelab-admins"})
    client.cookies.clear()
    yield client
    client.cookies.clear()


def login(c, idp, user="akadmin", groups=("homelab-admins",), nonce=None, iss=None, aud="nzbforge", exp=None):
    r = c.get("/auth/login", follow_redirects=False)
    assert r.status_code == 302
    q = parse_qs(urlparse(r.headers["location"]).query)
    assert q["code_challenge_method"] == ["S256"]
    idp.claims = {"iss": iss or idp.issuer, "aud": aud, "exp": exp or time.time() + 300,
                  "nonce": nonce or q["nonce"][0], "preferred_username": user, "groups": list(groups)}
    return c.get("/auth/callback?" + urlencode({"code": "c0de", "state": q["state"][0]}),
                 follow_redirects=False), q


def test_sso_info(sso, monkeypatch):
    assert sso.get("/web/sso").json() == {"enabled": True}
    monkeypatch.setattr(main, "OIDC_CLIENT", None)
    assert sso.get("/web/sso").json() == {"enabled": False}
    assert sso.get("/auth/login", follow_redirects=False).status_code == 404


def test_login_hands_out_the_users_api_key(sso, idp):
    assert sso.get("/web/sso-key").status_code == 401
    r, _ = login(sso, idp, user="sso-admin")
    assert r.status_code == 302 and "SameSite=Lax" in r.headers["set-cookie"]
    assert idp.last["code_verifier"] and idp.last["code"] == "c0de"
    d = sso.get("/web/sso-key").json()
    assert d["username"] == "sso-admin" and d["is_admin"] and len(d["api_key"]) == 32
    me = sso.get("/web/me", headers={"X-Api-Key": d["api_key"]}).json()
    assert me["username"] == "sso-admin" and me["is_admin"]
    # same user next time: same key
    assert sso.get("/web/sso-key").json()["api_key"] == d["api_key"]
    r = sso.get("/auth/logout", follow_redirects=False)
    assert r.status_code == 302 and r.headers["location"] == idp.base + "/end"
    assert sso.get("/web/sso-key").status_code == 401


def test_non_admin_group_is_not_admin(sso, idp, monkeypatch):
    oidc = main.OIDC_CLIENT
    monkeypatch.setattr(oidc, "allowed_groups", [])
    login(sso, idp, user="sso-viewer", groups=("users",))
    d = sso.get("/web/sso-key").json()
    assert d["username"] == "sso-viewer" and not d["is_admin"]


def test_state_is_single_use(sso, idp):
    r, q = login(sso, idp, user="sso-once")
    assert r.status_code == 302
    again = sso.get("/auth/callback?" + urlencode({"code": "c0de", "state": q["state"][0]}),
                    follow_redirects=False)
    assert again.status_code == 403


@pytest.mark.parametrize("kw", [{"groups": ("users",)}, {"nonce": "evil"}, {"iss": "http://evil/"},
                                {"aud": "other"}, {"exp": 1}])
def test_bad_tokens_are_refused(sso, idp, kw):
    r, _ = login(sso, idp, **kw)
    assert r.status_code == 403 and "set-cookie" not in r.headers


def test_from_env(monkeypatch, tmp_path):
    assert OIDC.from_env("NZBFORGE", "c") is None
    monkeypatch.setenv("NZBFORGE_OIDC_ISSUER", "https://idp/application/o/nzbforge/")
    with pytest.raises(OIDCError):
        OIDC.from_env("NZBFORGE", "c")
