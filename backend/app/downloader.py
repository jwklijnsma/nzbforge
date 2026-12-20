"""Send an NZB to NZBGet or SABnzbd (Spotweb's 'send to downloader').

DOWNLOADER=nzbget|sabnzbd, DOWNLOADER_URL=http://host:port, DOWNLOADER_USER / DOWNLOADER_PASS (NZBGet),
DOWNLOADER_APIKEY (SABnzbd), DOWNLOADER_CATEGORIES="2000=Movies,5000=Series,3000=Music" (Newznab parent -> category),
DOWNLOADER_PRIORITY=normal|high|force (force starts it right away, even when the queue is paused).
"""
import base64
import json
import os
import urllib.error
import urllib.parse
import urllib.request
import uuid

from .nzb import safe_filename

KIND = os.getenv("DOWNLOADER", "").strip().lower()
URL = os.getenv("DOWNLOADER_URL", "").rstrip("/")
USER = os.getenv("DOWNLOADER_USER", "")
PASS = os.getenv("DOWNLOADER_PASS", "")
APIKEY = os.getenv("DOWNLOADER_APIKEY", "")
PRIORITY = os.getenv("DOWNLOADER_PRIORITY", "normal").strip().lower()
PRIORITIES = {  # NZBGet append() priority / SABnzbd priority
    "nzbget": {"low": -50, "normal": 0, "high": 50, "veryhigh": 100, "force": 900},
    "sabnzbd": {"low": -1, "normal": 0, "high": 1, "veryhigh": 1, "force": 2},
}
DEFAULT_CATS = {
    "nzbget": {1000: "Software", 2000: "Movies", 3000: "Music", 4000: "Software", 5000: "Series"},
    "sabnzbd": {1000: "software", 2000: "movies", 3000: "audio", 4000: "software", 5000: "tv"},
}


MAX_REPLY = 1 << 20  # a downloader answers with a few hundred bytes of JSON


def _check_url(url: str) -> str:
    """DOWNLOADER_URL is set by the operator, but a typo like file:///... or user:pass@host must not turn into a
    request: http(s) only, no credentials in the URL (they go in DOWNLOADER_USER / DOWNLOADER_PASS)."""
    parts = urllib.parse.urlsplit(url)
    if parts.scheme not in ("http", "https") or not parts.hostname or parts.username or parts.password:
        raise RuntimeError("DOWNLOADER_URL must be http:// or https://host:port without a user name or password")
    return url


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """The downloader's own address is the only place the credentials may go: a redirect would send the NZBGet
    Authorization header, or the SABnzbd API key in the query, to whatever host it names."""

    def redirect_request(self, *a, **k):
        return None


_opener = urllib.request.build_opener(_NoRedirect)


def name():
    return {"nzbget": "NZBGet", "sabnzbd": "SABnzbd"}.get(KIND) if URL else None


def category_for(cat: int) -> str:
    raw = os.getenv("DOWNLOADER_CATEGORIES", "")
    mapping = {int(k): v for k, v in (p.split("=", 1) for p in raw.split(",") if "=" in p)} if raw \
        else DEFAULT_CATS.get(KIND, {})
    return mapping.get(cat, mapping.get(cat - cat % 1000, ""))


def _open(req):
    try:
        with _opener.open(req, timeout=30) as r:
            return json.loads(r.read(MAX_REPLY))
    except urllib.error.HTTPError as e:  # its text names the URL; SABnzbd's has the API key in it
        raise RuntimeError(f"the downloader answered HTTP {e.code}") from None


def send(nzb: str, title: str, cat: int):
    if not name():
        raise RuntimeError("No downloader configured (DOWNLOADER and DOWNLOADER_URL)")
    _check_url(URL)
    category = category_for(cat)
    fname = safe_filename(title)  # the release name comes from Usenet: no quotes or line breaks in a header
    if KIND == "nzbget":
        body = json.dumps({"method": "append", "params": [
            fname, base64.b64encode(nzb.encode()).decode(), category,
            PRIORITIES["nzbget"].get(PRIORITY, 0), False, False, "", 0, "SCORE", []]}).encode()
        req = urllib.request.Request(f"{URL}/jsonrpc", body, {"Content-Type": "application/json"})
        if USER:
            req.add_header("Authorization", "Basic " + base64.b64encode(f"{USER}:{PASS}".encode()).decode())
        res = _open(req)
        if not res.get("result") or res.get("result", 0) <= 0:
            raise RuntimeError(f"NZBGet refused the NZB: {res.get('error') or res}")
        return
    # SABnzbd: multipart upload (mode=addfile)
    boundary = uuid.uuid4().hex
    body = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"name\"; filename=\"{fname}\"\r\n"
            f"Content-Type: application/x-nzb\r\n\r\n{nzb}\r\n--{boundary}--\r\n").encode()
    q = urllib.parse.urlencode({"mode": "addfile", "apikey": APIKEY, "output": "json", "nzbname": title, "cat": category,
                               "priority": PRIORITIES["sabnzbd"].get(PRIORITY, 0)})
    req = urllib.request.Request(f"{URL}/api?{q}", body, {"Content-Type": f"multipart/form-data; boundary={boundary}"})
    res = _open(req)
    if not res.get("status"):
        raise RuntimeError(f"SABnzbd refused the NZB: {res.get('error') or res}")
