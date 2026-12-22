# Add to Prowlarr

Indexers > Add > **Generic Newznab**. URL `http://<host>:8000`, API path `/api`, API key of the user you made for it (`php artisan nzbforge:create-user prowlarr`).
Categories: 1000 Console, 2000 Movies (2030 SD, 2040 HD, 2045 UHD), 3000 Audio (3010 MP3, 3030 Audiobook, 3040 Lossless),
4000 PC (4030 Mac, 4050 Games), 5000 TV (5030 SD, 5040 HD, 5045 UHD), 6000 XXX, 7000 Other (7020 Ebook).
Use `php artisan nzbforge:create-user NAME` for more keys.
Behind a reverse proxy set `FORWARDED_ALLOW_IPS` to the proxy's address so NZB links get the right host.
