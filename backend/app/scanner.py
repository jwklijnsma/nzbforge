"""Usenet header scanner: NNTP -> collections -> releases.

Runs inside the web process by default (started from app.main, see SCANNER),
or standalone with: python -m app.scanner
"""
import fnmatch
import functools
import hashlib
import logging
import os
import queue
import re
import select as selectmod
import socket
import ssl
import threading
import time
import zlib
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime

from sqlalchemy import delete, insert, select, text
from sqlalchemy.orm import defer
from sqlalchemy.orm.attributes import flag_modified

from . import cleanup
from .db import SessionLocal, init_db
from .models import Collection, CollectionChunk, Group, Release
from .enrich import enrich_pending
from .parse import categorize, extract_title, file_exts, parse_subject, release_info, searchname

log = logging.getLogger("scanner")
HOST = os.getenv("NNTP_HOST", "")
PORT = int(os.getenv("NNTP_PORT", "563"))
USER = os.getenv("NNTP_USER", "")
PASS = os.getenv("NNTP_PASS", "")
USE_SSL = os.getenv("NNTP_SSL", "1") == "1"
BATCH = int(os.getenv("SCAN_BATCH", "10000"))
INITIAL = int(os.getenv("INITIAL_ARTICLES", "200000"))
# Like Spotweb's "retrieve newer than": a group never pulled starts at its first article of this many days
# ago (found by a binary search on article numbers). With INITIAL_ARTICLES as well, the nearer start wins.
INITIAL_DAYS = float(os.getenv("INITIAL_DAYS", "0"))
# A group already pulled but far behind (its next header older than this many days) jumps ahead to that
# date, as Spotweb only keeps up with its retention. Headers in between are not read. 0 = off.
CATCH_UP_DAYS = float(os.getenv("CATCH_UP_DAYS", "0"))
CATCH_UP_MIN = 100_000  # only groups at least this many headers behind are looked at
INTERVAL = int(os.getenv("SCAN_INTERVAL", "300"))
MIN_COMPLETION = float(os.getenv("MIN_COMPLETION", "0.90"))
EXPIRE_DAYS = int(os.getenv("EXPIRE_DAYS", "3"))
# Group filters, like the default group lists of newznab-style indexers: don't spend hours backfilling
# groups that are dead or carry no binaries.
SKIP_STALE_DAYS = int(os.getenv("SKIP_STALE_DAYS", "30"))      # 0 = off
SKIP_JUNK_AFTER = int(os.getenv("SKIP_JUNK_AFTER", "50000"))   # 0 = off
SKIP_JUNK_RATIO = float(os.getenv("SKIP_JUNK_RATIO", "0.01"))
SKIPPED = "Skipped: "  # last_error prefix of groups switched off by these filters

# The busy binary groups most indexers start with. Only the ones your provider carries are added.
POPULAR = (
    "alt.binaries.anime", "alt.binaries.ath", "alt.binaries.audiobooks", "alt.binaries.b4e", "alt.binaries.bloaf",
    "alt.binaries.blu-ray", "alt.binaries.bluray", "alt.binaries.boneless", "alt.binaries.cd.image",
    "alt.binaries.cores", "alt.binaries.dc", "alt.binaries.documentaries", "alt.binaries.dvd", "alt.binaries.dvdr",
    "alt.binaries.e-book", "alt.binaries.e-book.flood", "alt.binaries.e-book.technical", "alt.binaries.ebook",
    "alt.binaries.etc", "alt.binaries.frogs", "alt.binaries.games", "alt.binaries.ghosts", "alt.binaries.hdtv",
    "alt.binaries.hdtv.x264", "alt.binaries.highspeed", "alt.binaries.inner-sanctum", "alt.binaries.misc",
    "alt.binaries.mom", "alt.binaries.moovee", "alt.binaries.movies.divx", "alt.binaries.movies.x264",
    "alt.binaries.movies.xvid", "alt.binaries.mp3", "alt.binaries.mp3.audiobooks", "alt.binaries.multimedia",
    "alt.binaries.multimedia.anime", "alt.binaries.multimedia.anime.highspeed", "alt.binaries.multimedia.documentaries",
    "alt.binaries.music.flac", "alt.binaries.nl", "alt.binaries.sounds.flac", "alt.binaries.sounds.lossless",
    "alt.binaries.sounds.mp3", "alt.binaries.sounds.mp3.complete_cd", "alt.binaries.teevee", "alt.binaries.town",
    "alt.binaries.tun", "alt.binaries.tv", "alt.binaries.u-4all", "alt.binaries.usenet-space-cowboys",
    "alt.binaries.warez", "alt.binaries.welovehelix", "alt.binaries.x264",
)
NFO_PER_PASS = int(os.getenv("NFO_PER_PASS", "100"))
CONNECTIONS = max(1, int(os.getenv("NNTP_CONNECTIONS", "8")))       # parallel connections for XOVER/BODY
COMPRESS = os.getenv("NNTP_COMPRESS", "1") == "1"                    # XFEATURE COMPRESS GZIP when offered
POSTPROCESS_EVERY = int(os.getenv("POSTPROCESS_EVERY", "300"))       # build releases/metadata during long pulls
CONNECT_TIMEOUT = int(os.getenv("NNTP_CONNECT_TIMEOUT", "30"))       # seconds for connect + greeting
READ_TIMEOUT = int(os.getenv("NNTP_TIMEOUT", "60"))                  # seconds without data before a read fails
IDLE_CHECK = int(os.getenv("NNTP_IDLE_CHECK", "20"))                 # ping a connection idle this long before reuse
RETRIES = max(1, int(os.getenv("NNTP_RETRIES", "4")))                # tries per request, each on a working connection
ENRICH_EVERY = int(os.getenv("ENRICH_EVERY", "60"))                  # seconds between metadata rounds during a pull


# ---------- live job status (read by GET /web/jobs) ----------
_lock = threading.Lock()
STATUS = {
    "scanner": {"state": "idle", "group": None, "group_index": 0, "group_count": 0,
                "article": 0, "article_from": 0, "article_to": 0, "headers": 0,
                "started": None, "next_run": None, "last_pass": None, "queued": []},
    "import": {"state": "idle", "pattern": None, "matched": 0, "added": 0, "error": None,
               "started": None, "finished": None},
}
_wake = threading.Event()        # set to start the next pass now
_requested: set[str] = set()     # groups asked for via "pull now" (empty = all active groups)
_pass_lock = threading.Lock()    # one scan pass at a time
_loop_running = False


def _iso(dt):
    return dt.isoformat() + "Z" if dt else None


def _set(job, **kw):
    with _lock:
        STATUS[job].update(kw)


def status() -> dict:
    with _lock:
        snap = {k: dict(v) for k, v in STATUS.items()}
    snap["scanner"]["queued"] = sorted(_requested)
    snap["scanner"]["enabled"] = _loop_running
    return snap


# Group names and LIST patterns go into NNTP commands: letters, digits and the few punctuation marks real
# group names use. (Patterns may also have the wildcards * and ?.)
GROUP_NAME = re.compile(r"^[a-z0-9][a-z0-9.+_-]{0,254}$")
GROUP_PATTERN = re.compile(r"^[A-Za-z0-9.+_*?,!-]{1,255}$")

# What one NNTP reply may cost in memory. The provider is a third party: a compromised or hostile server must
# not be able to make nzbforge buffer, or inflate, without limit.
MAX_RESPONSE = int(float(os.getenv("NNTP_MAX_RESPONSE_MB", "512")) * (1 << 20))  # a whole multi-line reply, unpacked
MAX_LINE = 1 << 16                                                              # a status line


class ResponseTooLarge(ValueError):
    """A reply went over MAX_RESPONSE (ValueError: the pool treats it like any other undecodable reply)."""


class Reader:
    """Buffered socket reader that never blocks unless asked to (a stuck read can't freeze a pass)."""

    def __init__(self, sock):
        self.sock, self.buf, self.pos = sock, bytearray(), 0

    def _fill(self):
        data = self.sock.recv(262144)
        if not data:
            return False
        if self.pos > 1 << 20:  # compact now and then instead of on every read
            del self.buf[:self.pos]
            self.pos = 0
        self.buf += data
        return True

    def buffered(self):
        return len(self.buf) - self.pos

    def readline(self):
        while True:
            i = self.buf.find(b"\n", self.pos)
            if i >= 0:
                line = bytes(self.buf[self.pos:i + 1])
                self.pos = i + 1
                return line
            if self.buffered() > MAX_LINE:
                raise EOFError("unexpected reply: line too long")
            if not self._fill():
                raise EOFError("connection closed")

    def peek(self, n=1):
        while self.buffered() < n:
            if not self._fill():
                break
        return bytes(self.buf[self.pos:self.pos + n])

    def read1(self, n=262144):
        if not self.buffered() and not self._fill():
            return b""
        out = bytes(self.buf[self.pos:self.pos + n])
        self.pos += len(out)
        return out

    def until(self, marker, start_marker=None):
        """Bytes up to and including `marker` (the dot-terminated end of a multi-line reply)."""
        if start_marker is not None and self.peek(len(start_marker)) == start_marker:  # empty reply
            self.pos += len(start_marker)
            return b""
        search = self.pos
        while True:
            i = self.buf.find(marker, search)
            if i >= 0:
                out = bytes(self.buf[self.pos:i + 2])  # keep the last line's CRLF
                self.pos = i + len(marker)
                return out
            search = max(self.pos, len(self.buf) - len(marker))
            if self.buffered() > MAX_RESPONSE:
                raise ResponseTooLarge(f"reply is larger than {MAX_RESPONSE >> 20} MB")
            if not self._fill():
                raise EOFError("connection closed inside a multi-line reply")

    def ready(self, timeout):
        """True when more bytes can be read without waiting longer than `timeout`."""
        if self.buffered() or (hasattr(self.sock, "pending") and self.sock.pending()):
            return True
        return bool(selectmod.select([self.sock], [], [], timeout)[0])

    def drain(self, timeout=0.3):
        """Throw away anything the server still sends for the previous reply (bounded wait)."""
        dropped = b""
        while self.ready(timeout) and len(dropped) < 65536:
            chunk = self.read1(65536)
            if not chunk:
                break
            dropped += chunk
        return dropped


def _lines(blob: bytes):
    out = []
    for line in blob.split(b"\r\n"):
        if line.startswith(b".."):
            line = line[1:]
        out.append(line)
    if out and out[-1] == b"":
        out.pop()
    return out


class NNTP:
    """Minimal NNTP client (nntplib was removed in Python 3.13)."""

    compressed = False

    def __init__(self, host, port, user, password, use_ssl=True, compress=None):
        raw = socket.create_connection((host, port), timeout=CONNECT_TIMEOUT)
        if use_ssl:
            ctx = ssl.create_default_context()
            ctx.minimum_version = ssl.TLSVersion.TLSv1_2
            self.sock = ctx.wrap_socket(raw, server_hostname=host)
        else:
            self.sock = raw
        self.r = Reader(self.sock)
        code, msg = self._status()  # greeting
        if code not in (200, 201):
            self.sock.close()
            # e.g. 400/502 "too many connections": the provider's connection limit is reached
            raise ConnectionRefusedError(f"server refused connection: {code} {msg}")
        self.sock.settimeout(READ_TIMEOUT)
        if user:
            code, _ = self.cmd(f"AUTHINFO USER {user}")
            if code == 381:
                code, _ = self.cmd(f"AUTHINFO PASS {password}")
            if code != 281:
                raise RuntimeError("NNTP authentication failed")
        if COMPRESS if compress is None else compress:
            # Highwinds/Giganews style header compression; servers without it just answer 500
            code, _ = self.cmd("XFEATURE COMPRESS GZIP")
            self.compressed = code == 290

    def close(self):
        try:
            self.sock.settimeout(5)
            self.cmd("QUIT")
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass

    def _status(self):
        line = self.r.readline().decode("utf-8", "replace").strip()
        if len(line) < 3 or not line[:3].isdigit():
            raise EOFError(f"unexpected reply: {line[:80]!r}")
        return int(line[:3]), line[4:]

    def cmd(self, c):
        # One command per line: a CR, LF or NUL in a group name, pattern or message id would start a second command
        if "\r" in c or "\n" in c or "\0" in c:
            raise RuntimeError("control character in NNTP command")  # nothing was sent: the connection is fine
        self.sock.sendall((c + "\r\n").encode())
        return self._status()

    def _multiline_bytes(self):
        return _lines(self.r.until(b"\r\n.\r\n", start_marker=b".\r\n"))

    def _multiline(self, encoding="utf-8"):
        return [line.decode(encoding, "replace") for line in self._multiline_bytes()]

    def group(self, name):
        code, msg = self.cmd(f"GROUP {name}")
        if code != 211:
            raise RuntimeError(f"GROUP {name}: {code} {msg}")
        _, first, last, _ = msg.split()[:4]
        return int(first), int(last)

    def xover(self, a, b, encoding="utf-8"):
        """Overview lines. encoding="latin-1" keeps every byte (Spotnet signatures are over the raw bytes)."""
        code, msg = self.cmd(f"XOVER {a}-{b}")
        if code != 224:
            raise RuntimeError(f"XOVER: {code} {msg}")
        # Overview lines start with an article number; a zlib (0x78) or gzip (0x1f) byte means compressed.
        if self.r.peek(1) in (b"\x78", b"\x1f"):
            return self._compressed_multiline(encoding)
        return self._multiline(encoding)

    def _compressed_multiline(self, encoding="utf-8"):
        """zlib/gzip stream (usually followed by '.\\r\\n'); inside it the usual dot-terminated lines.

        Providers differ in how they end it: a closed stream plus '.\\r\\n', a closed stream only, or a
        flushed-but-open stream whose text already ends in '\\r\\n.\\r\\n'. All three are handled without
        waiting for bytes that may never come.
        """
        d = zlib.decompressobj(47)  # auto-detect zlib or gzip header
        out = bytearray()
        while not d.eof:
            if (out.endswith(b"\r\n.\r\n") or out == b".\r\n") and not self.r.ready(0.3):
                break  # whole listing received and nothing more coming: the stream was only flushed
            chunk = self.r.read1(262144)
            if not chunk:
                raise EOFError("connection closed inside compressed XOVER")
            # bounded inflate: a few KB of compressed zeros can be gigabytes
            out += d.decompress(chunk, MAX_RESPONSE - len(out) + 1)
            if len(out) > MAX_RESPONSE:
                raise ResponseTooLarge(f"compressed reply unpacks to more than {MAX_RESPONSE >> 20} MB")
        if d.eof and d.unused_data:  # bytes read past the end of the stream: put them back
            self.r.buf[self.r.pos:self.r.pos] = d.unused_data
        # The usual '.\\r\\n' after the stream: take it if it is there or arrives within 0.3 s, never block.
        term = b".\r\n"
        while self.r.buffered() < 3 and term.startswith(bytes(self.r.buf[self.r.pos:])) and self.r.ready(0.3):
            if not self.r._fill():
                break
        have = bytes(self.r.buf[self.r.pos:self.r.pos + 3])
        if have and term.startswith(have):
            self.r.pos += len(have)
        text = bytes(out)
        if text.endswith(b"\r\n.\r\n"):
            text = text[:-3]
        elif text == b".\r\n":
            text = b""
        return [line.decode(encoding, "replace") for line in _lines(text)]

    def list_active(self, pattern="*"):
        """[(name, first, last, flag)] from LIST ACTIVE (falls back to plain LIST)."""
        code, msg = self.cmd(f"LIST ACTIVE {pattern}")
        if code != 215:
            code, msg = self.cmd("LIST")
        if code != 215:
            raise RuntimeError(f"LIST: {code} {msg}")
        out = []
        for line in self._multiline():
            parts = line.split()
            if len(parts) >= 4 and fnmatch.fnmatchcase(parts[0], pattern):
                try:
                    out.append((parts[0].lower(), int(parts[2]), int(parts[1]), parts[3]))
                except ValueError:
                    continue
        return out

    def body(self, msgid):
        code, _ = self.cmd(f"BODY <{msgid.strip('<>')}>")
        return self._multiline_bytes() if code == 222 else None

    def head(self, msgid):
        """Header lines (bytes) of an article, or None when the server doesn't have it."""
        code, _ = self.cmd(f"HEAD <{msgid.strip('<>')}>")
        return self._multiline_bytes() if code == 221 else None

    def article(self, msgid):
        """(header lines, body lines) as bytes, or None when the server doesn't have it."""
        code, _ = self.cmd(f"ARTICLE <{msgid.strip('<>')}>")
        if code != 220:
            return None
        lines = self._multiline_bytes()
        cut = lines.index(b"") if b"" in lines else len(lines)
        return lines[:cut], lines[cut + 1:]

    def ping(self, timeout=10):
        """Cheap round trip (DATE) to check an idle connection wasn't dropped by the provider."""
        self.sock.settimeout(timeout)
        try:
            if self.r.buffered():
                raise EOFError("stray data on idle connection")
            self.cmd("DATE")  # any status line (111, or 500 on servers without DATE) proves it is alive
        finally:
            self.sock.settimeout(READ_TIMEOUT)


class Pool:
    """Up to NNTP_CONNECTIONS connections shared by worker threads for one pass.

    Fetches run on the workers while the caller saves the previous batch. If the provider refuses
    connections (its limit, or the downloader uses them), the pool carries on with the ones it has.
    If compressed headers fail, compression is switched off and the request is retried.
    """

    def __init__(self, size=None):
        self.size = size or CONNECTIONS
        self.limit = self.size
        self.compress = COMPRESS
        self.compressed = False
        self._idle = queue.LifoQueue()
        self._open = 0
        self._all = []
        self._lock = threading.Lock()
        self.executor = ThreadPoolExecutor(self.size, thread_name_prefix="nntp")

    def _acquire(self, fresh=False):
        while True:
            try:
                c = self._idle.get_nowait()
            except queue.Empty:
                c = None
            if c is not None and not self._usable(c, fresh):
                continue
            if c is not None:
                return c
            with self._lock:
                opening = self._open < self.limit
                if opening:
                    self._open += 1
            if opening:
                try:
                    c = NNTP(HOST, PORT, USER, PASS, USE_SSL, compress=self.compress)
                except Exception as e:
                    with self._lock:
                        self._open -= 1
                        others = self._open
                        if others:
                            self.limit = others
                    if not others:
                        raise
                    log.warning("could not open another connection (%s); continuing with %d", e, others)
                    continue
                c.current_group = None
                c.last_used = time.monotonic()
                with self._lock:
                    self._all.append(c)
                    self.compressed = self.compressed or getattr(c, "compressed", False)
                return c
            try:
                c = self._idle.get(timeout=1)
            except queue.Empty:
                continue
            if self._usable(c, fresh):
                return c

    def _usable(self, c, fresh=False):
        """False (and the connection is closed) when it was dropped while idle, or a fresh one is wanted.

        Providers close connections that sit idle (e.g. while releases are being built); reusing such a
        connection is what produced the 'EOFError: connection closed' runs of failed groups.
        """
        if fresh:
            self._discard(c)
            return False
        if time.monotonic() - getattr(c, "last_used", 0) < IDLE_CHECK or not hasattr(c, "ping"):
            return True
        try:
            c.ping()
            return True
        except Exception as e:
            log.info("idle connection was closed by the server (%s); reconnecting", e)
            self._discard(c)
            return False

    def _release(self, c):
        c.last_used = time.monotonic()
        self._idle.put(c)

    def _discard(self, c):
        with self._lock:
            self._open -= 1
            if c in self._all:
                self._all.remove(c)
        c.close()

    def _call(self, fn, group=None):
        for attempt in range(1, RETRIES + 1):
            c = self._acquire(fresh=attempt > 2)  # after two failures don't trust any pooled connection
            try:
                if group and c.current_group != group:
                    c.current_group = None
                    c.group(group)
                    c.current_group = group
                out = fn(c)
            except ResponseTooLarge:
                self._discard(c)  # the connection is in the middle of a reply: no reuse, and no retry of a hostile reply
                raise
            except RuntimeError:
                self._release(c)  # NNTP error reply (e.g. 411 no such group): connection is fine
                raise
            except (OSError, EOFError, ValueError, zlib.error) as e:
                self._discard(c)
                # Only a reply that can't be decoded says compression is the problem; a dropped connection
                # or timeout is not a reason to fetch every following header uncompressed.
                bad_stream = isinstance(e, (ValueError, zlib.error)) or str(e).startswith("unexpected reply")
                if bad_stream and getattr(c, "compressed", False) and self.compress:
                    self.compress = False
                    log.warning("compressed headers failed (%s); switching compression off", e)
                if attempt == RETRIES or (isinstance(e, TimeoutError) and attempt >= 2):
                    raise  # a range that times out twice is fetched in smaller pieces instead (see _fetch)
                log.info("retrying after %s: %s (attempt %d/%d)", type(e).__name__, e, attempt + 1, RETRIES)
                time.sleep(min(0.5 * attempt, 3))
                continue
            self._release(c)
            return out

    def submit(self, fn, group=None):
        return self.executor.submit(self._call, fn, group)

    def connect(self):
        """Open the first connection now, so bad credentials fail the pass instead of every group."""
        self.submit(lambda c: None).result()

    def group(self, name):
        return self.group_info(name).result()

    def group_info(self, name, newest=False, position=0):
        """Future for (first, last) of a group, or (first, last, newest post date, start article) with
        newest=True (a group never pulled) or a `position` far behind (CATCH_UP_DAYS); the connection stays
        in that group for the XOVERs."""
        def run(c):
            c.current_group = None
            first, last = c.group(name)
            c.current_group = name
            if position and CATCH_UP_DAYS and last - position > CATCH_UP_MIN:
                since = datetime.utcnow() - timedelta(days=CATCH_UP_DAYS)
                d = _date_near(c, max(first, position + 1), last)
                if d and d < since:
                    return first, last, None, article_at(c, max(first, position + 1), last, since)
                return first, last
            if not newest:
                return first, last
            date = _newest_date(c, first, last)
            start = None
            if INITIAL_DAYS and date and date >= datetime.utcnow() - timedelta(days=SKIP_STALE_DAYS or 36500):
                start = article_at(c, first, last, datetime.utcnow() - timedelta(days=INITIAL_DAYS))
            return first, last, date, start
        return self.submit(run)

    def xover(self, group, a, b):
        return self.submit(lambda c: c.xover(a, b), group)

    def body(self, msgid):
        return self.submit(lambda c: c.body(msgid))

    def connections(self):
        with self._lock:
            return self._open

    def close(self):
        self.executor.shutdown(wait=True, cancel_futures=True)
        with self._lock:
            conns, self._all = self._all, []
        for c in conns:
            c.close()

_MONTHS = {m: i for i, m in enumerate(("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
                                        "Nov", "Dec"), 1)}


@functools.lru_cache(maxsize=1 << 16)  # parts of one post share their date to the second: mostly cache hits
def parse_date(s):
    """Overview date -> naive UTC. Fast path for the usual 'Mon, 23 Nov 2026 20:00:00 +0000'."""
    try:
        p = s.split()
        if p and p[0].endswith(","):
            p = p[1:]
        day, mon, year, hms = p[:4]
        tz = p[4] if len(p) > 4 else "+0000"
        hh, mm, *ss = hms.split(":")
        d = datetime(int(year), _MONTHS[mon[:3].title()], int(day), int(hh), int(mm), int(ss[0]) if ss else 0)
        if tz[0] in "+-" and len(tz) == 5 and tz[1:].isdigit():
            off = timedelta(hours=int(tz[1:3]), minutes=int(tz[3:]))
            return d - off if tz[0] == "+" else d + off
        if tz.upper() in ("GMT", "UTC", "UT", "Z"):
            return d
    except (ValueError, KeyError, IndexError):
        pass
    try:  # anything unusual: the full RFC 2822 parser
        d = parsedate_to_datetime(s)
        return d.astimezone(timezone.utc).replace(tzinfo=None) if d.tzinfo else d
    except Exception:
        return datetime.utcnow()


def parse_overview(lines):
    """XOVER lines -> [(info, poster, msgid, when, bytes, base)]. Runs on the NNTP worker threads,
    so parsing the next batch overlaps with saving the previous one."""
    parsed = []
    for line in lines:
        f = line.split("\t")
        if len(f) < 7:
            continue
        info = parse_subject(f[1])
        if not info:
            continue
        try:
            nbytes = int(f[6])
        except ValueError:
            nbytes = 0
        parsed.append((info, f[2][:255], f[4], parse_date(f[3]), nbytes, info["base"][:512]))
    return parsed


def _counters(data):
    """files/have for a collection that only has `data` (new ones, and rows from before the counters)."""
    return {n: f["total"] for n, f in data.items()}, sum(len(f["parts"]) for f in data.values())


def ingest(db, group, parsed, commit=True):
    """Store parsed headers (see parse_overview; raw XOVER lines are parsed here too).

    New collections go in with one bulk INSERT. For existing ones only the new parts are written (one
    small CollectionChunk row per collection per batch) plus their counters; their part lists are never
    read back here. Before, every batch loaded and rewrote each touched collection's whole part list,
    so a big upload spread over many batches got slower with every batch.
    """
    if parsed and isinstance(parsed[0], str):
        parsed = parse_overview(parsed)
    # one query for every collection this batch touches (instead of one per post), without part lists
    cache = {}
    bases = list({p[5] for p in parsed})
    for i in range(0, len(bases), 500):
        for col in db.scalars(select(Collection).options(defer(Collection.data))
                              .where(Collection.group_id == group.id, Collection.base.in_(bases[i:i + 500]))):
            cache[(col.poster, col.base)] = col
    added, new = {}, {}  # added: collection id -> {file: {part: [msgid, bytes]}}
    acc = {}  # collection id -> [col, new files, set_total, newest, oldest]: written once per batch
    for info, poster, msgid, when, nbytes, base in parsed:
        key = (poster, base)
        col = cache.get(key)
        if col is not None:
            a = acc.get(col.id)
            if a is None:
                if col.have is None:  # from before the counters: count its stored parts once
                    col.files, col.have = _counters(col.data)
                a = acc[col.id] = [col, {}, col.set_total, col.updated, col.posted, 0]
            parts = added.setdefault(col.id, {}).setdefault(info["file"], {})
            if str(info["part"]) not in parts:
                parts[str(info["part"])] = [msgid, nbytes]
                a[5] += 1
            if info["file"] not in col.files:
                a[1][info["file"]] = info["parts_total"]
            a[2] = a[2] or info["set_total"]
            if when > a[3]:
                a[3] = when
            if when < a[4]:
                a[4] = when
            continue
        row = new.get(key)
        if row is None:
            row = new[key] = {"group_id": group.id, "poster": poster, "base": base, "set_total": info["set_total"],
                              "posted": when, "updated": when, "data": {}}
        entry = row["data"].setdefault(info["file"], {"total": info["parts_total"], "parts": {}})
        entry["parts"][str(info["part"])] = [msgid, nbytes]
        row["set_total"] = row["set_total"] or info["set_total"]
        row["updated"] = max(row["updated"], when)
        row["posted"] = min(row["posted"], when)
    for col, files, set_total, newest, oldest, have in acc.values():
        if files:
            col.files = {**col.files, **files}
        col.have += have
        col.set_total, col.updated, col.posted = set_total, newest, oldest
    db.flush()
    if added:
        chunks = [{"collection_id": cid, "parts": parts} for cid, parts in added.items()]
        for i in range(0, len(chunks), 2000):
            db.execute(insert(CollectionChunk), chunks[i:i + 2000])
    if new:
        rows = list(new.values())
        for r in rows:
            r["files"], r["have"] = _counters(r["data"])
        for i in range(0, len(rows), 2000):
            db.execute(insert(Collection), rows[i:i + 2000])
    if commit:
        db.commit()


def collection_data(db, col):
    """All parts of a collection: its own `data` plus every chunk, in the {file: {total, parts}} shape."""
    data = {n: {"total": f["total"], "parts": dict(f["parts"])} for n, f in (col.data or {}).items()}
    totals = col.files or {}
    for parts in db.scalars(select(CollectionChunk.parts).where(CollectionChunk.collection_id == col.id)
                            .order_by(CollectionChunk.id)):
        for name, ps in parts.items():
            data.setdefault(name, {"total": totals.get(name, 0), "parts": {}})["parts"].update(ps)
    for name, f in data.items():
        f["total"] = f["total"] or totals.get(name) or len(f["parts"])
    return data


def _drop_collections(db, ids):
    for i in range(0, len(ids), 500):
        part = ids[i:i + 500]
        db.execute(delete(CollectionChunk).where(CollectionChunk.collection_id.in_(part)))
        db.execute(delete(Collection).where(Collection.id.in_(part)))


def make_release(db, col, group_name, data=None):
    guid = hashlib.sha1(f"{group_name}|{col.poster}|{col.base}".encode()).hexdigest()
    if db.scalar(select(Release.id).where(Release.guid == guid)):
        return False
    data = data if data is not None else collection_data(db, col)
    files_data = [
        {"name": n, "total": f["total"],
         "parts": sorted([int(k), v[0], v[1]] for k, v in f["parts"].items())}
        for n, f in sorted(data.items())
    ]
    cat, season, episode = categorize(col.base, file_exts(files_data))
    if (not IMPORT_ADULT and 6000 <= cat < 7000) or (cleanup.SKIP_OBFUSCATED and 7000 <= cat < 8000
                                                     and cleanup.is_obfuscated(col.base)):
        return False  # not wanted (IMPORT_ADULT=0) or only a random name (SKIP_OBFUSCATED=1)
    title, year = extract_title(col.base)
    size = sum(p[2] for fd in files_data for p in fd["parts"])
    files = sum(1 for n in data if not n.lower().endswith(".par2")) or 1
    db.add(Release(guid=guid, name=col.base, searchname=searchname(col.base), group_name=group_name,
                   poster=col.poster, posted=col.posted, size=size, category=cat, season=season,
                   episode=episode, files=files, files_data=files_data, title=title, year=year,
                   info_at=datetime.utcnow(), **release_info(col.base)))
    return True


def tag_pending(db, limit=5000):
    """Fill the Spotweb-style details for releases indexed before they existed; re-check 'Other'."""
    rows = db.scalars(select(Release).where(Release.info_at.is_(None)).limit(limit)).all()
    for r in rows:
        for k, v in release_info(r.name).items():
            setattr(r, k, v)
        if r.category == 7000:
            r.category = categorize(r.name, file_exts(r.files_data))[0]
        r.info_at = datetime.utcnow()
    db.commit()
    if rows:
        log.info("details: tagged %d releases", len(rows))
    return len(rows)


def reindex(db, since=None, category=None, chunk=5000):
    """Run the current parser over existing releases (like Spottarr's reindex): category, season/episode,
    title/year and the Spotweb details. Releases whose title changes get a fresh metadata lookup. Spots keep
    the category Spotnet gave them. Returns (looked at, changed)."""
    start = seen = changed = 0
    while True:
        q = select(Release).where(Release.id > start).order_by(Release.id).limit(chunk)
        if since:
            q = q.where(Release.posted >= since)
        if category:
            q = q.where(Release.category.between(category, category + 999) if category % 1000 == 0
                        else Release.category == category)
        rows = db.scalars(q).all()
        if not rows:
            break
        start = rows[-1].id
        for r in rows:
            before = (r.category, r.season, r.episode, r.title, r.year)
            if not r.spot_msgid:
                r.category, r.season, r.episode = categorize(r.name, file_exts(r.files_data))
            r.title, r.year = extract_title(re.sub(r"[()\[\]{}]", " ", r.name) if r.spot_msgid else r.name)
            for k, v in release_info(r.name).items():
                setattr(r, k, v)
            if (r.category, r.season, r.episode, r.title, r.year) != before:
                changed += 1
                if r.title != before[3] or r.year != before[4]:
                    r.enriched_at = None  # look the new title up again
        seen += len(rows)
        db.commit()
        db.expunge_all()
    log.info("reindex: %d releases, %d changed", seen, changed)
    return seen, changed


FINALIZE_SECONDS = int(os.getenv("FINALIZE_SECONDS", "60"))  # time budget per round; continues next round
EXPIRE_BEHIND_HOURS = float(os.getenv("EXPIRE_BEHIND_HOURS", "6"))  # pull this far past it: no more parts come
# Hard cap: a collection older than this (by its newest part) is dropped, complete or not, so the table
# can't grow without end. 0 = off.
COLLECTION_MAX_DAYS = float(os.getenv("COLLECTION_MAX_DAYS", "0"))
IMPORT_ADULT = os.getenv("IMPORT_ADULT", "1").strip().lower() in ("1", "true", "yes", "on")
BINARIES = os.getenv("BINARIES", "1").strip().lower() in ("1", "true", "yes", "on")  # pull alt.binaries groups
_SQLITE = (os.getenv("DATABASE_URL", "sqlite:///./nzbforge.db")).startswith("sqlite")

# Per collection, computed by SQLite from the stored JSON (C speed, no Python objects): parts wanted, files,
# non-par2 files. Collections from before the counters only have `data`, so those are counted from that.
_STATS_SQL = text("""
SELECT c.id, c.group_id, c.set_total, c.updated,
  CASE WHEN c.files IS NOT NULL THEN c.have
       ELSE (SELECT count(*) FROM json_each(c.data) d, json_each(d.value, '$.parts')) END AS have,
  CASE WHEN c.files IS NOT NULL THEN (SELECT total(value) FROM json_each(c.files))
       ELSE (SELECT total(json_extract(value, '$.total')) FROM json_each(c.data)) END AS want,
  (SELECT count(*) FROM json_each(coalesce(c.files, c.data))) AS nfiles,
  (SELECT count(*) FROM json_each(coalesce(c.files, c.data)) WHERE lower(key) NOT LIKE '%.par2') AS nmain
FROM collections c WHERE c.id > :start ORDER BY c.id LIMIT :n""")
_finalize_from = 0  # collection id where the previous round stopped (all idle collections get their turn)


def _verdict(now, updated, pulled_to, have, want, nfiles, nmain, set_total):
    """'ready', 'stale' or None (wait). `behind`: how far the group's pull has gone past this collection
    in posting time; while catching up on old headers, wall-clock idleness alone would say "done"
    for a post whose later parts are in the very next batch."""
    idle = now - updated
    behind = (pulled_to - updated) if pulled_to else idle
    if idle < timedelta(minutes=10) or behind < timedelta(minutes=10):
        return None
    comp = min(1.0, have / want) if want else 0
    if (comp >= 0.99 and (set_total is None or nfiles >= set_total)) or \
            (comp >= MIN_COMPLETION and nmain and idle > timedelta(hours=2) and behind > timedelta(hours=2)):
        return "ready"
    if idle > timedelta(days=EXPIRE_DAYS) and behind > timedelta(hours=EXPIRE_BEHIND_HOURS):
        return "stale"
    if COLLECTION_MAX_DAYS and idle > timedelta(days=COLLECTION_MAX_DAYS):
        return "stale"
    return None


def finalize(db):
    """Turn complete collections into releases and drop stale ones.

    Walks all collections in id order, continuing where the previous round stopped, for at most
    FINALIZE_SECONDS. On SQLite the counts come from one SQL query per 20,000 collections; before, each
    one became a Python object first (about 1,200 a second, while a pull adds thousands a second, so the
    table only grew: 168 million on node04, 133 GB).
    """
    global _finalize_from
    now = datetime.utcnow()
    t0 = time.monotonic()
    names, pulled = {}, dict(db.execute(select(Group.id, Group.pulled_to)).all())
    made = dropped = 0
    start = _finalize_from
    while True:
        if _SQLITE:
            rows = db.execute(_STATS_SQL, {"start": start, "n": 20000}).all()
            stats = [(r.id, r.group_id, r.set_total, r.updated if isinstance(r.updated, datetime)
                      else datetime.fromisoformat(str(r.updated)), r.have or 0, r.want or 0, r.nfiles, r.nmain)
                     for r in rows]
        else:
            cols = db.scalars(select(Collection).options(defer(Collection.data))
                              .where(Collection.id > start).order_by(Collection.id).limit(5000)).all()
            stats = []
            for col in cols:
                if col.have is None:  # from before the counters
                    col.files, col.have = _counters(col.data)
                stats.append((col.id, col.group_id, col.set_total, col.updated, col.have, sum(col.files.values()),
                              len(col.files), sum(not n.lower().endswith(".par2") for n in col.files)))
        if not stats:
            _finalize_from = 0  # walked them all: next round starts from the beginning
            break
        start = stats[-1][0]
        ready_ids, stale_ids = [], []
        for cid, gid, set_total, updated, have, want, nfiles, nmain in stats:
            v = _verdict(now, updated, pulled.get(gid), have, want, nfiles, nmain, set_total)
            if v == "ready":
                col = db.get(Collection, cid)
                gname = names.get(gid) or names.setdefault(gid, db.get(Group, gid).name)
                made += make_release(db, col, gname)
                ready_ids.append(cid)
            elif v == "stale":
                stale_ids.append(cid)
        dropped += len(stale_ids)
        db.flush()
        _drop_collections(db, ready_ids + stale_ids)
        db.commit()
        db.expunge_all()
        if time.monotonic() - t0 > FINALIZE_SECONDS:
            _finalize_from = start  # out of time: continue here next round
            break
    if _SQLITE:
        try:  # big deletes grow the write-ahead log; fold it back into the database now
            db.execute(text("PRAGMA wal_checkpoint(PASSIVE)"))
        except Exception:
            pass
    log.info("finalize: %d releases created, %d expired in %.0f s", made, dropped, time.monotonic() - t0)
    return made


_YENC = bytes((b - 42) & 255 for b in range(256))
_YENC_ESC = bytes((b - 106) & 255 for b in range(256))  # byte after "=": minus 64, then minus 42


def yenc_decode(lines):
    """yEnc body lines -> bytes, using bytes.translate (C speed) instead of a per-byte Python loop."""
    out, in_data = [], False
    for line in lines:
        if line.startswith(b"=ybegin"):
            in_data = True
            continue
        if line.startswith(b"=ypart"):
            continue
        if line.startswith(b"=yend"):
            break
        if not in_data:
            continue
        if b"=" not in line:
            out.append(line.translate(_YENC))
            continue
        chunks = line.split(b"=")
        out.append(chunks[0].translate(_YENC))
        for c in chunks[1:]:
            if c:
                out.append(c[:1].translate(_YENC_ESC) + c[1:].translate(_YENC))
    return b"".join(out)


def fetch_nfos(pool, db, limit=NFO_PER_PASS):
    """Download the first segment of each release's .nfo (in parallel) and store it as text."""
    now, todo = datetime.utcnow(), []
    for r in db.scalars(select(Release).where(Release.nfo_at.is_(None))
                        .order_by(Release.posted.desc()).limit(limit * 5)).all():
        if len(todo) >= limit:
            break
        r.nfo_at = now
        nfo = next((fd for fd in r.files_data if fd["name"].lower().endswith(".nfo") and fd["parts"]), None)
        if nfo:
            todo.append((r, pool.body(nfo["parts"][0][1])))
    done = 0
    for r, fut in todo:
        try:
            lines = fut.result()
        except Exception as e:
            log.warning("NFO fetch failed: %s", e)
            r.nfo_at = None  # try again next time
            continue
        data = yenc_decode(lines) if lines else b""
        if data:
            data = data[:20000].replace(b"\x00", b"")
            try:
                r.nfo = data.decode("utf-8")
            except UnicodeDecodeError:
                r.nfo = data.decode("cp437", "replace")
            done += 1
    db.commit()
    log.info("nfo: fetched %d", done)
    return done


def import_groups(db, nntp, pattern="alt.binaries.*", min_articles=1, only=False):
    """Add every group on the provider matching pattern (with >= min_articles). Returns (added, matched).

    pattern "popular": the POPULAR list. only=True: switch off every other group (nothing is deleted)."""
    popular = pattern == "popular"
    have = set(db.scalars(select(Group.name)))
    matched = added = 0
    keep = set()
    for name, first, last, flag in nntp.list_active("alt.binaries.*" if popular else pattern):
        if popular and name not in POPULAR:
            continue
        if flag.startswith(("=", "x")) or last - first + 1 < min_articles:
            continue  # aliases, removed groups, (almost) empty groups
        matched += 1
        keep.add(name)
        with _lock:
            STATUS["import"]["matched"] = matched
            STATUS["import"]["added"] = added
        if name not in have:
            db.add(Group(name=name, server_first=first, server_last=last))
            have.add(name)
            added += 1
    if only and keep:
        for g in db.scalars(select(Group)).all():
            if g.name in keep:
                if not g.active and (g.last_error or "").startswith(SKIPPED):
                    continue  # switched off as dead/junk: leave it off
                g.active = True
            else:
                g.active = False
    db.commit()
    return added, matched


def _newest_date(conn, first, last):
    """Date of the newest post still on the server (looks at the last few articles), or None."""
    if last < first or last <= 0:
        return None
    try:
        for line in reversed(conn.xover(max(first, last - 20), last)):
            f = line.split("\t")
            if len(f) > 3 and f[3].strip():
                return parse_date(f[3])
    except RuntimeError:  # e.g. 423 no articles in that range
        pass
    return None


def _date_near(conn, n, last, span=50):
    """Posting date of the first article at or after n that still exists (gaps are common), or None."""
    while n <= last:
        try:
            for line in conn.xover(n, min(last, n + span - 1)):
                f = line.split("\t")
                if len(f) > 3 and f[3].strip():
                    return parse_date(f[3])
        except RuntimeError:  # 423: none in this range
            pass
        n += span
        span *= 4
        if span > 50_000:
            return None
    return None


def article_at(conn, first, last, since, precision=1000):
    """First article number posted at or after `since`, by binary search (as Spotweb's retriever does).
    About 20 tiny XOVERs instead of reading millions of headers to get there."""
    lo, hi = first, last
    if (_date_near(conn, lo, hi) or since) >= since:
        return first  # the whole group is newer than that
    while hi - lo > precision:
        mid = (lo + hi) // 2
        d = _date_near(conn, mid, hi)
        if d is None or d >= since:
            hi = mid
        else:
            lo = mid
    return lo


def _skip(g, reason):
    g.active = False
    g.last_error = (SKIPPED + reason)[:255]
    log.info("%s: switched off (%s)", g.name, reason)


def _xover_parsed(conn, a, b):
    lines = conn.xover(a, b)
    return len(lines), parse_overview(lines)


def _fetch(pool, name, x, y, min_size=None):
    """XOVER x-y; when it keeps failing (e.g. the provider times out on a big range of old articles)
    fetch it again as two halves, down to min_size, before giving up."""
    min_size = min_size or max(100, BATCH // 16)
    try:
        return pool.submit(lambda c: _xover_parsed(c, x, y), name).result()
    except (OSError, EOFError) as e:
        if y - x + 1 <= min_size:
            raise
        mid = (x + y) // 2
        log.info("%s: %d-%d failed (%s); fetching it in two halves", name, x, y, e)
        halves = [pool.submit(lambda c, a=a, b=b: _xover_parsed(c, a, b), name) for a, b in ((x, mid), (mid + 1, y))]
        count, parsed = 0, []
        for (a, b), fut in zip(((x, mid), (mid + 1, y)), halves):
            try:
                n, p = fut.result()
            except (OSError, EOFError):
                n, p = _fetch(pool, name, a, b, min_size)
            count += n
            parsed += p
        return count, parsed


class _Job:
    """One group in the pipeline."""

    def __init__(self, g, info):
        self.g, self.info = g, info          # info: future of the GROUP reply
        self.ranges = None                   # deque of (x, y) still to submit; None until GROUP answered
        self.a = self.last = 0
        self.headers = 0
        self.error = None


def scan_groups(pool, db, groups, done=None, tick=None):
    """Pull new headers for `groups`, keeping every connection busy across group boundaries.

    GROUP commands for the next groups and XOVER batches of the next group are already running while
    the current group's batches are saved, so the thousands of small groups don't each wait for a round
    trip. Batches are saved in order, so a group's last_article only moves forward over saved headers.
    done(index, group, headers, error) is called once per group, in order; tick() after each save.
    """
    groups = list(groups)
    jobs: list[_Job] = []
    inflight = deque()          # (job index, last article of batch, future), in submission order
    cap = max(2, pool.size * 2)
    lookahead = max(4, pool.size)
    sub = con = 0               # next job to cut into batches / next job to report as done
    t0 = time.monotonic()
    total = 0

    def open_jobs():
        while len(jobs) < len(groups) and len(jobs) < sub + lookahead:
            g = groups[len(jobs)]
            jobs.append(_Job(g, pool.group_info(g.name, newest=bool(SKIP_STALE_DAYS or INITIAL_DAYS)
                                                and not g.last_article, position=g.last_article)))

    def plan(job):
        g = job.g
        try:
            first, last, *newest = job.info.result()
            start = newest[1] if len(newest) > 1 else None
        except (RuntimeError, OSError, EOFError) as e:
            job.error, job.ranges = e, deque()
            return
        g.server_first, g.server_last, g.last_error = first, last, None
        if newest and newest[0]:
            g.newest_post = newest[0]
            if SKIP_STALE_DAYS and newest[0] < datetime.utcnow() - timedelta(days=SKIP_STALE_DAYS):
                _skip(g, f"no new posts since {newest[0]:%Y-%m-%d} (SKIP_STALE_DAYS={SKIP_STALE_DAYS})")
                job.ranges = deque()  # never pulled, and nothing recent to pull
                return
        if last < first or last == 0:
            job.ranges = deque()  # empty group
            return
        if g.last_article > last:  # provider reset numbering
            g.last_article = 0
        if g.last_article and start and start > g.last_article + 1:
            log.info("%s: %d headers behind; catching up to %.0f days ago (CATCH_UP_DAYS), at article %d",
                     g.name, last - g.last_article, CATCH_UP_DAYS, start)
            g.last_article = start - 1
        job.a = g.last_article + 1 if g.last_article else max(first, last - INITIAL, start or first)
        job.last = last
        job.ranges = deque((x, min(x + BATCH - 1, last)) for x in range(job.a, last + 1, BATCH))

    def show(i):
        job = jobs[i]
        _set("scanner", state="scanning", group=job.g.name, group_index=i + 1, group_count=len(groups),
             article_from=job.a, article_to=job.last, article=max(job.a - 1, job.g.last_article or 0))

    def finish(i):
        job = jobs[i]
        if job.error is None:
            job.g.scanned_at = datetime.utcnow()
        db.commit()
        if done:
            done(i, job.g, job.headers, job.error)

    try:
        while True:
            open_jobs()
            # fill the pipeline
            while len(inflight) < cap and sub < len(groups):
                job = jobs[sub]
                if job.ranges is None:
                    plan(job)
                if job.ranges and job.error is None:
                    x, y = job.ranges.popleft()
                    name = job.g.name
                    inflight.append((sub, x, y, pool.submit(lambda c, x=x, y=y: _xover_parsed(c, x, y), name)))
                else:
                    sub += 1
                    open_jobs()
            if not inflight:
                while con < sub:
                    show(con)
                    finish(con)
                    con += 1
                if sub >= len(groups):
                    break
                continue
            i, x, y, fut = inflight.popleft()
            while con < i:  # every batch of the groups before this one is saved
                finish(con)
                con += 1
            job = jobs[i]
            if job.error is not None:
                fut.cancel()
                continue
            show(i)
            try:
                try:
                    count, parsed = fut.result()
                except (OSError, EOFError):
                    count, parsed = _fetch(pool, job.g.name, x, y)  # retry, splitting the range if needed
            except (RuntimeError, OSError, EOFError) as e:
                job.error = e
                job.ranges.clear()
                continue  # its later batches are dropped; the next pass starts again at last_article + 1
            ingest(db, job.g, parsed, commit=False)
            job.headers += count
            total += count
            job.g.last_article = y
            g = job.g
            if parsed:
                newest = max(p[3] for p in parsed)
                if g.pulled_to is None or newest > g.pulled_to:
                    g.pulled_to = newest
            g.headers_seen = (g.headers_seen or 0) + count
            g.binaries_seen = (g.binaries_seen or 0) + len(parsed)
            if SKIP_JUNK_AFTER and g.headers_seen >= SKIP_JUNK_AFTER \
                    and g.binaries_seen < SKIP_JUNK_RATIO * g.headers_seen:
                _skip(g, f"{g.binaries_seen:,} binary posts in {g.headers_seen:,} headers (SKIP_JUNK_RATIO={SKIP_JUNK_RATIO})")
                job.ranges.clear()  # its batches still in flight are saved; nothing new is asked
            db.commit()  # headers and the new position in one transaction
            rate = total / max(0.001, time.monotonic() - t0)
            with _lock:
                STATUS["scanner"]["article"] = y
                STATUS["scanner"]["headers"] += count
                STATUS["scanner"]["rate"] = round(rate)
            log.info("%s: %d/%d (%.0f headers/s)", job.g.name, y, job.last, rate)
            if tick:
                tick()
    finally:
        for *_, fut in inflight:
            fut.cancel()
        for job in jobs[sub:]:
            job.info.cancel()
    return total


def scan_group(pool, db, g):
    """Pull one group; raises its error (see scan_groups for many groups at once)."""
    out = {}
    scan_groups(pool, db, [g], done=lambda i, g, n, err: out.update(n=n, err=err))
    if out.get("err") is not None:
        raise out["err"]
    return out.get("n", 0)


def _postprocess(pool, db, summary):
    """Turn finished collections into releases and fetch NFOs (metadata runs on its own thread)."""
    _set("scanner", state="building releases", group=None)
    summary["releases"] += finalize(db) or 0
    tag_pending(db)
    _set("scanner", state="fetching NFOs")
    fetch_nfos(pool, db)
    _enrich_now.set()


_enrich_now = threading.Event()


class _Enricher(threading.Thread):
    """TVmaze/TMDB/Cinemeta lookups are rate limited (TVmaze: 2/s, so 1000 titles take minutes).
    They run here, next to the pull, instead of stopping the header download while they wait."""

    def __init__(self):
        super().__init__(name="enricher", daemon=True)
        self.stop = threading.Event()

    def run(self):
        while not self.stop.is_set():
            _enrich_now.wait(ENRICH_EVERY)
            _enrich_now.clear()
            if self.stop.is_set():
                break
            try:
                with SessionLocal() as db:
                    enrich_pending(db)
            except Exception:
                log.exception("metadata lookup failed")


def scan_pass(only=None):
    """One pass over all active groups (or just the names in `only`), then build/enrich releases.

    During long passes releases are also built every POSTPROCESS_EVERY seconds, so new spots show up
    without waiting for the last group; metadata is looked up meanwhile on a separate thread.
    """
    if not _pass_lock.acquire(blocking=False):
        return False  # a pass is already running; its caller will see the queued request
    t0 = datetime.utcnow()
    summary = {"groups": 0, "headers": 0, "releases": 0, "errors": [], "only": sorted(only) if only else None}
    _set("scanner", state="connecting", started=_iso(t0), headers=0, group=None, group_index=0, group_count=0,
         article=0, article_from=0, article_to=0, next_run=None, rate=0, connections=CONNECTIONS)
    pool = Pool()
    enricher = _Enricher()
    try:
        pool.connect()
        _set("scanner", compressed=pool.compressed)
        enricher.start()
        with SessionLocal() as db:
            q = select(Group).order_by(Group.name)
            q = q.where(Group.name.in_(only)) if only else q.where(Group.active)
            groups = db.scalars(q).all() if (only or BINARIES) else []  # BINARIES=0: Spotnet only
            state = {"last_post": time.monotonic(), "net_fails": 0, "busy": False}

            def done(i, g, headers, err):
                if err is None:
                    summary["headers"] += headers
                    summary["groups"] += 1
                    state["net_fails"] = 0
                else:  # this group only; keep going
                    msg = f"{type(err).__name__}: {err}" if isinstance(err, (OSError, EOFError)) else str(err)
                    g.last_error = msg[:255]
                    db.commit()
                    summary["errors"].append(f"{g.name}: {msg}")
                    log.warning("%s: skipped (%s)", g.name, msg)
                    if not isinstance(err, RuntimeError):
                        state["net_fails"] += 1
                        if state["net_fails"] >= 3:  # every retry on fresh connections failed: server is down
                            raise err
                _set("scanner", connections=pool.connections(), compressed=pool.compressed and pool.compress)
                with _lock:
                    _requested.discard(g.name)

            def tick():
                if time.monotonic() - state["last_post"] > POSTPROCESS_EVERY and not state["busy"]:
                    state["busy"] = True
                    try:
                        _postprocess(pool, db, summary)
                    finally:
                        state["busy"] = False
                        state["last_post"] = time.monotonic()

            scan_groups(pool, db, groups, done=done, tick=tick)
            if not only:
                from . import spotnet  # imports this module
                if spotnet.enabled():
                    spotnet.pull(pool, db, summary)
            _postprocess(pool, db, summary)
            pool.close()
            enricher.stop.set()
            _enrich_now.set()
            enricher.join()
            _set("scanner", state="looking up metadata", group=None)
            enrich_pending(db)
    except Exception as e:
        summary["errors"].append(f"{type(e).__name__}: {e}")
        raise
    finally:
        enricher.stop.set()
        _enrich_now.set()
        pool.close()
        summary["finished"] = _iso(datetime.utcnow())
        summary["seconds"] = round((datetime.utcnow() - t0).total_seconds())
        _set("scanner", state="idle", group=None, last_pass=summary)
        _pass_lock.release()
    return True


def run(stop: threading.Event | None = None):
    global _loop_running
    stop = stop or threading.Event()
    _loop_running = True
    try:
        while not stop.is_set():
            with _lock:
                only = set(_requested)
            try:
                scan_pass(only) if only else scan_pass()
            except Exception:
                log.exception("scan pass failed")
            if stop.is_set():
                break
            with _lock:
                pending = bool(_requested)
            if not pending:
                _set("scanner", state="waiting", next_run=_iso(datetime.utcnow() + timedelta(seconds=INTERVAL)))
                _wake.wait(INTERVAL)
            _wake.clear()
    finally:
        _loop_running = False


def loop_alive() -> bool:
    """True while the background scan loop thread is running (False once it has died)."""
    return _loop_running


def request_pull(groups=None):
    """'Pull now' from the UI: wake the loop (or run a one-off pass when the loop is off)."""
    if groups:
        with _lock:
            _requested.update(groups)
    if _loop_running:
        _wake.set()
        return
    if _pass_lock.locked():
        return  # one-off pass already running; requested groups are picked up next time

    def once():
        with _lock:
            only = set(_requested)
        try:
            scan_pass(only) if only else scan_pass()
        except Exception:
            log.exception("scan pass failed")

    threading.Thread(target=once, name="scanner-once", daemon=True).start()


def start_import(pattern="alt.binaries.*", min_articles=1, only=False):
    """Run import_groups() in the background; progress in STATUS['import']."""
    with _lock:
        if STATUS["import"]["state"] == "running":
            return False
        STATUS["import"].update(state="running", pattern=pattern, matched=0, added=0, error=None,
                                started=_iso(datetime.utcnow()), finished=None)

    def job():
        try:
            nntp = NNTP(HOST, PORT, USER, PASS, USE_SSL)
            try:
                with SessionLocal() as db:
                    added, matched = import_groups(db, nntp, pattern, min_articles, only)
            finally:
                nntp.close()
            _set("import", state="done", added=added, matched=matched)
        except Exception as e:
            log.warning("group import failed: %s", e)
            _set("import", state="failed", error=str(e))
        finally:
            _set("import", finished=_iso(datetime.utcnow()))

    threading.Thread(target=job, name="group-import", daemon=True).start()
    return True


def wake():
    _wake.set()


def enabled() -> bool:
    """SCANNER=1/0 forces it on/off; default (auto): on when NNTP_HOST is set."""
    mode = os.getenv("SCANNER", "auto").strip().lower()
    if mode in ("1", "true", "yes", "on"):
        return True
    if mode in ("0", "false", "no", "off"):
        return False
    return bool(HOST)


def start_background() -> threading.Event:
    """Start the scan loop in a daemon thread next to the web app. Returns the stop event."""
    if not logging.getLogger().handlers:
        logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(message)s")
    log.setLevel(logging.INFO)
    stop = threading.Event()
    threading.Thread(target=run, args=(stop,), name="scanner", daemon=True).start()
    log.info("scanner started in background (every %ss)", INTERVAL)
    return stop


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(message)s")
    init_db()
    run()
