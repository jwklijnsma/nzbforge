"""nzbforge.

PROFILE=spotnet: a light, Spotweb-like setup (like Spottarr): Spotnet on, no alt.binaries pulling, a year
of spots. It only fills in settings you did not set yourself.
"""
import os

PROFILES = {
    "spotnet": {"SPOTNET": "1", "BINARIES": "0", "SPOTNET_DAYS": "365", "RETENTION_DAYS": "365"},
    "full": {},
}
PROFILE = os.getenv("PROFILE", "full").strip().lower()
for _k, _v in PROFILES.get(PROFILE, {}).items():
    os.environ.setdefault(_k, _v)
