# Run with Podman + systemd (Quadlet)

Units for Podman 4.4+ are in [`deploy/podman`](https://github.com/jwklijnsma/nzbforge/blob/main/deploy/podman): one `nzbforge` container (API + UI on :8000 and the
header scanner in the same process) with the `nzbforge-data` volume (SQLite in `/data`).

```bash
git clone https://github.com/jwklijnsma/nzbforge && cd nzbforge/deploy/podman
./install.sh                     # rootless: ~/.config/containers/systemd; use `sudo ./install.sh` for rootful
$EDITOR ~/.config/nzbforge/nzbforge.env      # NNTP_* and more, see Configuration (ADMIN_KEY is generated)
systemctl --user start nzbforge
loginctl enable-linger $USER     # start at boot / keep running after logout
podman exec nzbforge python -m app.cli add-group alt.binaries.example
journalctl --user -u nzbforge -f
```
The units carry `AutoUpdate=registry`, so `systemctl --user enable --now podman-auto-update.timer` keeps them on the latest release.
If the GHCR package is private, run `podman login ghcr.io` first.

The unit restarts the container when its health check (`/healthz`: web server and scanner thread) fails 10 times in a row (about 10 minutes, after a 2-minute start
period). While troubleshooting you can turn that off with `HealthOnFailure=none` in `nzbforge.container`, then
`systemctl daemon-reload`. If the web server ever stops answering for 30 seconds, nzbforge writes the stack of every
thread to the log (`podman logs nzbforge`), which shows where it is stuck.

## Single sign-on (OIDC)

With an OpenID Connect provider such as authentik, the web UI gets a "Sign in with single sign-on"
button next to the API key. Create an OAuth2/OIDC application (confidential client, redirect URI
`<public URL>/auth/callback`, scopes `openid profile email`) and set:

| Variable | Value |
|---|---|
| `NZBFORGE_OIDC_ISSUER` | issuer URL, e.g. `https://auth.example.com/application/o/nzbforge/` |
| `NZBFORGE_OIDC_CLIENT_ID` | client ID |
| `NZBFORGE_OIDC_CLIENT_SECRET` | client secret, or `NZBFORGE_OIDC_CLIENT_SECRET_FILE` with a path |
| `NZBFORGE_PUBLIC_URL` | the URL users open, e.g. `https://nzbforge.example.com` |
| `NZBFORGE_OIDC_ALLOWED_GROUPS` | optional: comma-separated groups (`groups` claim) that may log in |
| `NZBFORGE_OIDC_SESSION_HOURS` | optional, default 12 |
| `NZBFORGE_OIDC_ADMIN_GROUPS` | optional: comma-separated groups whose members are admin (set on every login) |

After the login the UI fetches the user's own API key (`/web/sso-key`), so search, the admin
pages and the NZB links work as before. A user is created on the first login under their
`preferred_username`. Signing out also ends the provider session. API keys keep working for
Prowlarr, Sonarr and scripts. The login is the authorization code flow with PKCE, `state` and
`nonce`; issuer, audience, expiry and nonce of the ID token are checked.
