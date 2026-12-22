<?php

namespace App\Services;

use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/**
 * Full-text search on release names (SQLite FTS5), kept up to date by triggers. On an existing database the
 * index is built in chunks, resuming after a restart; until it is done, search falls back to LIKE.
 */
final class SearchIndex
{
    private const CHUNK = 50000;

    public static function enabled(): bool
    {
        return DB::getDriverName() === 'sqlite';
    }

    /** User words -> an FTS5 query: every word must be there, as a word or the start of one. */
    public static function matchQuery(?string $q): string
    {
        preg_match_all('/[^\W_]+/u', mb_strtolower((string) $q), $m);

        return implode(' ', array_map(fn ($t) => "\"$t\"*", array_slice($m[0], 0, 12)));
    }

    /** Create the index and its triggers (no building). */
    public static function install(): void
    {
        if (! self::enabled()) {
            return;
        }
        DB::transaction(function () {
            DB::statement('CREATE TABLE IF NOT EXISTS nzbforge_meta (key VARCHAR(64) PRIMARY KEY, value TEXT)');
            DB::statement("CREATE VIRTUAL TABLE IF NOT EXISTS releases_fts USING fts5(searchname, content='releases', content_rowid='id', tokenize='unicode61 remove_diacritics 2')");
            DB::unprepared('CREATE TRIGGER IF NOT EXISTS releases_fts_ai AFTER INSERT ON releases BEGIN INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END');
            DB::unprepared("CREATE TRIGGER IF NOT EXISTS releases_fts_ad AFTER DELETE ON releases BEGIN INSERT INTO releases_fts(releases_fts, rowid, searchname) VALUES ('delete', old.id, old.searchname); END");
            DB::unprepared("CREATE TRIGGER IF NOT EXISTS releases_fts_au AFTER UPDATE OF searchname ON releases BEGIN INSERT INTO releases_fts(releases_fts, rowid, searchname) VALUES ('delete', old.id, old.searchname); INSERT INTO releases_fts(rowid, searchname) VALUES (new.id, new.searchname); END");
            if (self::meta('fts_built_to') === null) {
                // Releases from here on are indexed by the triggers; the ones before need the build.
                $top = (int) DB::table('releases')->max('id');
                DB::insert("INSERT INTO nzbforge_meta (key, value) VALUES ('fts_built_to', '0'), ('fts_build_top', ?)", [(string) $top]);
            }
        });
    }

    public static function ready(): bool
    {
        if (! self::enabled()) {
            return false;
        }
        try {
            return self::meta('fts_built_to') !== null && (int) self::meta('fts_built_to') >= (int) self::meta('fts_build_top');
        } catch (\Illuminate\Database\QueryException) {
            return false;
        }
    }

    /** Index the releases from before the triggers, a chunk (one short transaction) at a time. */
    public static function build(): void
    {
        self::install();
        if (! self::enabled()) {
            return;
        }
        $pos = (int) self::meta('fts_built_to');
        $target = (int) self::meta('fts_build_top');
        if ($pos >= $target) {
            return;
        }
        Log::info('search index: building for '.($target - $pos).' releases');
        while ($pos < $target) {
            $end = min($pos + self::CHUNK, $target);
            DB::transaction(function () use ($pos, $end) {
                DB::insert('INSERT INTO releases_fts(rowid, searchname) SELECT id, searchname FROM releases WHERE id > ? AND id <= ?', [$pos, $end]);
                DB::update("UPDATE nzbforge_meta SET value = ? WHERE key = 'fts_built_to'", [(string) $end]);
            });
            $pos = $end;
            usleep(50000); // let the scanner commit in between
        }
        Log::info('search index: ready');
    }

    private static function meta(string $key): ?string
    {
        return DB::table('nzbforge_meta')->where('key', $key)->value('value');
    }
}
