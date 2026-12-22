# Command line

Run inside the container with `podman exec nzbforge php artisan nzbforge:<command>`, or `php artisan ...` in a source checkout.

| Command | What it does |
|---|---|
| `add-group alt.binaries.example` | Add one group. |
| `import-groups [PATTERN] [--min-articles N] [--only]` | Add every group on your provider matching the pattern (default `alt.binaries.*`, at least 1 article). Pattern `popular`: the busy binary groups most indexers start with. `--only`: switch off every other group (nothing is deleted). |
| `create-user NAME [--admin]` | Create a user with its own API key (e.g. one per Sonarr/Radarr). |
| `rotate-key NAME` | Give a user a new API key (printed once); the old key stops working at once. Use it when a key leaked, or to see a key again: keys are not shown by `list`. |
| `list` | Show groups and users (API keys are not shown). |
| `cleanup` | Retention, junk releases and database tidying now (see [Maintenance](maintenance.md)). |
| `reindex [--since DATE] [--category N]` | Run the current parser over existing releases. |
| `scan [--once]` | Run the scanner on its own (use `SCANNER=0` in the container that serves the web page). |
