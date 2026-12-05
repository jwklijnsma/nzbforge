# Command line

Run inside the container with `podman exec nzbforge python -m app.cli ...`, or from `backend/` on a manual install.

| Command | What it does |
|---|---|
| `add-group alt.binaries.example` | Add one group. |
| `import-groups [PATTERN] [--min-articles N] [--only]` | Add every group on your provider matching the pattern (default `alt.binaries.*`, at least 1 article). Pattern `popular`: the busy binary groups most indexers start with. `--only`: switch off every other group (nothing is deleted). |
| `create-user NAME [--admin]` | Create a user with its own API key (e.g. one per Sonarr/Radarr). |
| `list` | Show groups and users with their API keys. |
| `cleanup` | Retention, junk releases and database tidying now (see [Maintenance](maintenance.md)). |
| `reindex [--since DATE] [--category N]` | Run the current parser over existing releases. |
| `python -m app.scanner` | Run the scanner on its own (use `SCANNER=0` for uvicorn then). |
