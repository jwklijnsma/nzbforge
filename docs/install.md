# Run it
The app is a [Laravel](https://laravel.com) application and ships as one container image (FrankenPHP). The easiest way
is the Podman unit below or plain Docker:
```bash
docker run -d --name nzbforge -p 8000:8000 -v nzbforge-data:/data \
  -e NNTP_HOST=news.example.com -e NNTP_USER=me -e NNTP_PASS=secret ghcr.io/jwklijnsma/nzbforge:latest
docker logs nzbforge                  # the first start prints the admin API key (unless you set ADMIN_KEY)
docker exec nzbforge php artisan nzbforge:add-group alt.binaries.example   # groups your provider carries
```
From source (PHP 8.3+ with `gmp`, `mbstring`, `pdo_sqlite` and `zlib`, and Composer):
```bash
composer install --no-dev
export DATABASE_URL=sqlite:///$PWD/nzbforge.db APP_KEY=base64:$(openssl rand -base64 32) NNTP_HOST=news.example.com
php artisan nzbforge:init             # creates the tables and the admin user
php artisan nzbforge:scan &           # header scanner
php artisan nzbforge:enrich --loop &  # metadata lookups
php artisan schedule:work &           # daily maintenance
php artisan serve --host 0.0.0.0 --port 8000   # for trying it out; use FrankenPHP or php-fpm for real use
```

## Upgrading from the Python version
The Laravel version uses the same `/data` volume, database, environment variables, port, Newznab API and JSON API.

- Tables are upgraded in place on the first start. Make a copy of the database before upgrading.
- `python -m app.health` and `python -m app.cli ...` still work inside the image (they call `artisan`), so existing
  Podman units and scripts keep running. New units use `php /app/docker/health.php` and `php artisan nzbforge:<command>`.
- Manual (non-container) installs need PHP instead of Python, see above.
- Removed: `ENRICH_WORKERS` (lookups now run one after another in their own process), `API_DOCS` (no generated
  OpenAPI pages) and `/web/sso-key` (only the old web page used it).
- Everyone signs in to the web page again. Dates on the web page are shown in the server's `TZ`, not the browser's.

# or `npm run dev` for hot reload on :5173 (proxies to :8000)
```
