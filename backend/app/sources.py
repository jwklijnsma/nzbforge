"""Background work for the extra sources: reading Telegram channels, pulling peers, fetching files."""
import logging
import threading
import time

from . import archive, direct, peers, telegram
from .db import SessionLocal
from .models import TelegramChannel

log = logging.getLogger("nzbforge.sources")
_wake = threading.Event()


def wake():
    """Read the Telegram channels now (a channel was just added)."""
    _wake.set()


def telegram_on(db=None):
    if telegram.CHANNELS:
        return True
    with SessionLocal() as s:
        return bool(s.query(TelegramChannel.id).filter(TelegramChannel.active.is_(True)).first())


def _loop(stop):
    due = {"telegram": 0.0, "peers": 0.0}
    while not stop.is_set():
        now = time.monotonic()
        try:
            if now >= due["telegram"] and telegram_on():
                with SessionLocal() as db:
                    telegram.crawl_all(db)
                due["telegram"] = time.monotonic() + telegram.EVERY
            if now >= due["peers"] and peers.peers():
                with SessionLocal() as db:
                    peers.pull_all(db)
                due["peers"] = time.monotonic() + peers.EVERY
        except Exception:
            log.exception("sources")
        if _wake.wait(30):
            _wake.clear()
            due["telegram"] = 0.0


def start_background():
    """Start the source loop and the fetch worker; returns the stop event."""
    stop = threading.Event()
    threading.Thread(target=_loop, args=(stop,), name="sources", daemon=True).start()
    threading.Thread(target=direct.worker, args=(stop,), name="direct-fetch", daemon=True).start()
    log.info("sources: archive.org %s, telegram channels %s, peers %d, sharing %s",
             "on" if archive.ENABLED else "off", len(telegram.CHANNELS) or "from the UI",
             len(peers.peers()), "on" if peers.SHARE else "off")
    return stop
