"""IP allowlist for API keys (NZBFORGE_API_ALLOWED_IPS).

A comma-separated list of addresses and networks, e.g. `192.168.1.10, 10.0.0.0/8, fd00::/8`. While it is empty
(the default) an API key works from anywhere. When it is set, a request that carries an API key (Newznab `/api`
or the `X-Api-Key` header of the web UI) is refused unless it comes from one of the listed networks.

A browser with a live single sign-on session is not checked: it signed in at the provider, which is the control
for people; the allowlist is for the keys that Prowlarr, Sonarr, Radarr and scripts hold.

Behind a reverse proxy set NZBFORGE_API_TRUST_PROXY=1: the client address is then the last entry of
X-Forwarded-For, the one the proxy itself added (earlier entries come from the client and can be forged).
Only set it when every request really passes through such a proxy.
"""
import ipaddress
import logging
import os

log = logging.getLogger("nzbforge")


def parse_networks(raw: str):
    """The networks in `raw`; an entry that is not an address or network is logged and skipped (never silently
    widened), so a typo cannot open the API up."""
    nets = []
    for part in (raw or "").replace(";", ",").split(","):
        part = part.strip()
        if not part:
            continue
        try:
            nets.append(ipaddress.ip_network(part, strict=False))
        except ValueError:
            log.warning("NZBFORGE_API_ALLOWED_IPS: ignoring %r (not an IP address or network)", part)
    return nets


def allowed_networks():
    return parse_networks(os.getenv("NZBFORGE_API_ALLOWED_IPS", ""))


def enabled() -> bool:
    """True when the allowlist has an entry (or only unusable entries: then nobody is let in)."""
    return bool(os.getenv("NZBFORGE_API_ALLOWED_IPS", "").strip())


def client_ip(request) -> str:
    if os.getenv("NZBFORGE_API_TRUST_PROXY", "").strip().lower() in ("1", "true", "yes", "on"):
        fwd = request.headers.get("x-forwarded-for", "")
        last = fwd.split(",")[-1].strip() if fwd else ""
        if last:
            return last
    return request.client.host if request.client else ""


def ip_allowed(ip: str) -> bool:
    """True when no allowlist is set, or `ip` lies in one of its networks."""
    if not enabled():
        return True
    try:
        addr = ipaddress.ip_address(ip)
    except ValueError:
        return False
    if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped:
        addr = addr.ipv4_mapped
    return any(addr.version == n.version and addr in n for n in allowed_networks())
