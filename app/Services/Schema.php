<?php

namespace App\Services;

use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Schema as Tables;

/**
 * Creates the tables, and upgrades a database of the Python version in place: same table and column names,
 * missing nullable columns and indexes are added.
 */
final class Schema
{
    /** table => column => [type, args, nullable] */
    private const TABLES = [
        'users' => [
            'id' => ['id'], 'username' => ['string', 64], 'api_key' => ['string', 64], 'is_admin' => ['boolean'],
        ],
        'groups' => [
            'id' => ['id'], 'name' => ['string', 255], 'last_article' => ['bigInteger'], 'active' => ['boolean'],
            'server_first' => ['bigInteger', null, true], 'server_last' => ['bigInteger', null, true],
            'scanned_at' => ['dateTime', 6, true], 'last_error' => ['string', 255, true],
            'newest_post' => ['dateTime', 6, true], 'headers_seen' => ['bigInteger', null, true],
            'binaries_seen' => ['bigInteger', null, true], 'pulled_to' => ['dateTime', 6, true],
        ],
        'collections' => [
            'id' => ['id'], 'group_id' => ['integer'], 'poster' => ['string', 255], 'base' => ['string', 512],
            'set_total' => ['integer', null, true], 'posted' => ['dateTime', 6], 'updated' => ['dateTime', 6],
            'data' => ['json'], 'files' => ['json', null, true], 'have' => ['integer', null, true],
        ],
        'collection_chunks' => [
            'id' => ['id'], 'collection_id' => ['integer'], 'parts' => ['json'],
        ],
        'releases' => [
            'id' => ['id'], 'guid' => ['string', 40], 'name' => ['string', 512], 'searchname' => ['string', 512],
            'group_name' => ['string', 255], 'poster' => ['string', 255], 'posted' => ['dateTime', 6],
            'size' => ['bigInteger'], 'category' => ['integer'], 'season' => ['integer', null, true],
            'episode' => ['integer', null, true], 'files' => ['integer'], 'grabs' => ['integer'],
            'files_data' => ['json'],
            'title' => ['string', 512, true], 'meta_title' => ['string', 512, true], 'year' => ['integer', null, true],
            'imdbid' => ['string', 16, true], 'tvdbid' => ['integer', null, true], 'tmdbid' => ['integer', null, true],
            'overview' => ['text', null, true], 'poster_url' => ['string', 512, true], 'rating' => ['float', null, true],
            'nfo' => ['text', null, true], 'enriched_at' => ['dateTime', 6, true], 'nfo_at' => ['dateTime', 6, true],
            'genres' => ['string', 255, true], 'website' => ['string', 512, true],
            'resolution' => ['string', 16, true], 'source' => ['string', 16, true], 'video_codec' => ['string', 16, true],
            'hdr' => ['string', 64, true], 'audio' => ['string', 32, true], 'languages' => ['string', 128, true],
            'subtitles' => ['string', 64, true], 'edition' => ['string', 128, true],
            'release_group' => ['string', 32, true], 'info_at' => ['dateTime', 6, true],
            'spot_msgid' => ['string', 255, true], 'spot_nzb' => ['json', null, true], 'spot_tag' => ['string', 128, true],
            'spot_description' => ['text', null, true], 'spotter_id' => ['string', 32, true],
            'spot_full_at' => ['dateTime', 6, true], 'spot_comments' => ['integer', null, true],
            'spot_rating' => ['float', null, true], 'spot_reports' => ['integer', null, true],
        ],
        'spotnet_state' => [
            'name' => ['string', 16], 'group' => ['string', 255], 'last_article' => ['bigInteger'],
            'server_first' => ['bigInteger', null, true], 'server_last' => ['bigInteger', null, true],
            'scanned_at' => ['dateTime', 6, true], 'last_error' => ['string', 255, true], 'found' => ['bigInteger'],
        ],
        'spot_comments' => [
            'id' => ['id'], 'msgid' => ['string', 255], 'spot_msgid' => ['string', 255], 'posted' => ['dateTime', 6],
            'rating' => ['integer'], 'poster' => ['string', 255, true], 'spotter_id' => ['string', 32, true],
            'body' => ['text', null, true], 'verified' => ['boolean', null, true],
        ],
        'spot_reports' => [
            'id' => ['id'], 'msgid' => ['string', 255], 'spot_msgid' => ['string', 255], 'reporter' => ['string', 255],
            'keyword' => ['string', 32],
        ],
        'spot_blocks' => [
            'msgid' => ['string', 255], 'reason' => ['string', 64], 'at' => ['dateTime', 6],
        ],
    ];

    private const PRIMARY = ['spotnet_state' => 'name', 'spot_blocks' => 'msgid'];

    private const UNIQUE = [
        'users' => ['username', 'api_key'], 'groups' => ['name'], 'releases' => ['guid'],
        'spot_comments' => ['msgid'], 'spot_reports' => ['msgid'],
    ];

    private const INDEXES = [
        'collection_chunks' => ['collection_id'],
        'releases' => ['searchname', 'posted', 'category', 'imdbid', 'tvdbid', 'tmdbid', 'resolution', 'source',
            'size', 'grabs', 'rating', 'title', 'spot_msgid'],
        'spot_comments' => ['spot_msgid'],
        'spot_reports' => ['spot_msgid'],
    ];

    public static function migrate(): void
    {
        foreach (self::TABLES as $table => $columns) {
            if (! Tables::hasTable($table)) {
                Tables::create($table, function (Blueprint $t) use ($table, $columns) {
                    foreach ($columns as $name => $spec) {
                        self::column($t, $name, $spec);
                    }
                    if (isset(self::PRIMARY[$table])) {
                        $t->primary(self::PRIMARY[$table]);
                    }
                    foreach (self::UNIQUE[$table] ?? [] as $c) {
                        $t->unique($c);
                    }
                    if ($table === 'collections') {
                        $t->unique(['group_id', 'poster', 'base']);
                        $t->foreign('group_id')->references('id')->on('groups');
                    }
                    if ($table === 'collection_chunks') {
                        $t->foreign('collection_id')->references('id')->on('collections')->cascadeOnDelete();
                    }
                });

                continue;
            }
            $missing = array_diff_key($columns, array_flip(Tables::getColumnListing($table)));
            if ($missing) {
                Tables::table($table, function (Blueprint $t) use ($missing) {
                    foreach ($missing as $name => $spec) {
                        self::column($t, $name, [$spec[0], $spec[1] ?? null, true]);
                    }
                });
            }
        }
        self::indexes();
    }

    private static function column(Blueprint $t, string $name, array $spec): void
    {
        [$type, $arg, $nullable] = $spec + [1 => null, 2 => false];
        if ($type === 'id') {
            $t->increments($name);

            return;
        }
        $col = match (true) {
            $type === 'string' => $t->string($name, $arg),
            $type === 'dateTime' => $t->dateTime($name, $arg),
            // MariaDB TEXT is 64 KB: part lists need more
            $type === 'json' => DB::getDriverName() === 'mariadb' ? $t->longText($name) : $t->json($name),
            default => $t->{$type}($name),
        };
        if ($nullable) {
            $col->nullable();
        }
    }

    private static function indexes(): void
    {
        foreach (self::INDEXES as $table => $columns) {
            $have = array_map(fn ($i) => $i['columns'], Tables::getIndexes($table));
            foreach ($columns as $c) {
                if (! in_array([$c], $have, true)) {
                    Tables::table($table, fn (Blueprint $t) => $t->index($c, "ix_{$table}_$c"));
                }
            }
        }
        // batch lookup of collections by name (scanner ingest)
        if (! in_array(['group_id', 'base'], array_map(fn ($i) => $i['columns'], Tables::getIndexes('collections')), true)) {
            Tables::table('collections', fn (Blueprint $t) => $t->index(['group_id', 'base'], 'ix_collections_group_base'));
        }
        // no longer used: every header batch and every delete paid for them on a table of millions of rows
        foreach (Tables::getIndexes('collections') as $i) {
            if (in_array($i['name'], ['ix_collections_updated', 'ix_collections_group_id'], true)) {
                Tables::table('collections', fn (Blueprint $t) => $t->dropIndex($i['name']));
            }
        }
    }
}
