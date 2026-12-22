# nzbforge: Laravel on FrankenPHP, with the header scanner and scheduler in the same container
FROM composer:2 AS composer

FROM dunglas/frankenphp:1-php8.4 AS base
RUN install-php-extensions gmp opcache pcntl pdo_mysql pdo_pgsql pdo_sqlite zip \
    && apt-get update && apt-get install -y --no-install-recommends tini \
    && rm -rf /var/lib/apt/lists/*
COPY --from=composer /usr/bin/composer /usr/bin/composer
COPY docker/php.ini /usr/local/etc/php/conf.d/zz-nzbforge.ini
WORKDIR /app

# ---- dependencies and code ----
FROM base AS build
COPY composer.json composer.loc[k] ./
RUN composer install --no-dev --no-scripts --no-autoloader --no-interaction
COPY . .
RUN composer dump-autoload --no-dev --optimize

# ---- tests: docker build --target test . ----
FROM build AS test
RUN composer install --no-interaction && vendor/bin/phpunit

# ---- runtime ----
FROM base AS runtime
ENV DATABASE_URL=sqlite:////data/nzbforge.db \
    XDG_CONFIG_HOME=/tmp/caddy/config XDG_DATA_HOME=/tmp/caddy/data
COPY --from=build /app /app
RUN rm -rf /app/tests /usr/bin/composer \
    && install -m 755 docker/python-shim.sh /usr/local/bin/python \
    && useradd -r -u 1000 nzbforge && mkdir -p /data && chown nzbforge /data \
    && chown -R nzbforge storage bootstrap/cache \
    # no file capability: with every capability dropped and no-new-privileges, exec would be refused
    && (setcap -r /usr/local/bin/frankenphp || true)
USER nzbforge
VOLUME /data
EXPOSE 8000
HEALTHCHECK --interval=60s --timeout=30s --start-period=120s --retries=5 CMD ["php", "/app/docker/health.php"]
ENTRYPOINT ["tini", "--", "/app/docker/entrypoint.sh"]
CMD ["serve"]
