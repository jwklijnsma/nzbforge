"""Container health check: `python -m app.health` (no quoting needed in a Quadlet HealthCmd).

Exit 0 when the API answers within HEALTH_TIMEOUT seconds (default 15), else 1.
"""
import os
import sys
import urllib.request


def main():
    url = f"http://127.0.0.1:{os.getenv('PORT', '8000')}/api?t=caps"
    try:
        with urllib.request.urlopen(url, timeout=float(os.getenv("HEALTH_TIMEOUT", "15"))) as r:
            return 0 if r.status == 200 else 1
    except Exception as e:
        print(f"unhealthy: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
