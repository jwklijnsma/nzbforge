"""Container health check: `python -m app.health` (no quoting needed in a Quadlet HealthCmd).

Exit 0 when /healthz (web server and, if enabled, the scanner thread) answers 200 within HEALTH_TIMEOUT seconds (default 25, below the 30 s of the container check), else 1.
"""
import os
import sys
import urllib.request


def main():
    url = f"http://127.0.0.1:{os.getenv('PORT', '8000')}/healthz"
    try:
        with urllib.request.urlopen(url, timeout=float(os.getenv("HEALTH_TIMEOUT", "25"))) as r:
            return 0 if r.status == 200 else 1
    except Exception as e:
        print(f"unhealthy: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
