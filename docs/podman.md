# Run with Podman + systemd (Quadlet)

Units for Podman 4.4+ are in [`deploy/podman`](https://github.com/jwklijnsma/nzbforge/blob/main/deploy/podman): one `nzbforge` container (API + web page on :8000 and the
header scanner in the same process) with the `nzbforge-data` volume (SQLite in `/data`).

```bash
git clone https://github.com/jwklijnsma/nzbforge && cd nzbforge/deploy/podman
./install.sh                     # rootless: ~/.config/containers/systemd; use `sudo ./install.sh` for rootful
$EDITOR ~/.config/nzbforge/nzbforge.env      # NNTP_* and more, see Configuration (ADMIN_KEY is generated)
systemctl --user start nzbforge
loginctl enable-linger $USER     # start at boot / keep running after logout
podman exec nzbforge nzbforge add-group alt.binaries.example
journalctl --user -u nzbforge -f
```
The units carry `AutoUpdate=registry`, so `systemctl --user enable --now podman-auto-update.timer` keeps them on the latest release.
If the GHCR package is private, run `podman login ghcr.io` first.

The unit restarts the container when its health check (`/healthz`: the web server) fails 10 times in a row (about
10 minutes, after a 2-minute start period). While troubleshooting you can turn that off with `HealthOnFailure=none`
in `nzbforge.container`, then `systemctl daemon-reload`.

## Coming from the Python version
Keep the `nzbforge-data` volume and your env file. Copy the new `nzbforge.container` (run `./install.sh` again),
because the health command changed. The database is upgraded on start, see [Database](database.md).

## Single sign-on (OIDC)

Optional OIDC login for the web UI. All options and the account-linking caveat are in [Settings](configuration.md#single-sign-on-oidc); in the Podman env file the names carry the `NZBFORGE_` prefix (`~/.config/nzbforge/nzbforge.env`), then `systemctl --user restart nzbforge`.
