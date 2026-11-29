# Command line

Run inside the container with `podman exec nzbforge python -m app.cli ...`, or from `backend/` on a manual install.

| Command | What it does |
|---|---|
| `add-group alt.binaries.example` | Add one group. |
| `import-groups [PATTERN] [--min-articles N]` | Add every group on your provider matching the pattern (default `alt.binaries.*`, at least 1 article). |
| `create-user NAME [--admin]` | Create a user with its own API key (e.g. one per Sonarr/Radarr). |
| `list` | Show groups and users with their API keys. |
| `telegram-login` | Sign in to Telegram once and print `TELEGRAM_SESSION` (needs `-it` with `podman exec`). Only needed to fetch files. |
| `telegram-add @channel` | Read a public Telegram channel (same as adding it in the Admin tab). |
| `telegram-crawl` | Read all Telegram channels now and print how many new releases were found. |
| `python -m app.scanner` | Run the scanner on its own (use `SCANNER=0` for uvicorn then). |
