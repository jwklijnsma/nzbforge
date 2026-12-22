<?php

namespace App\Services;

use App\Support\Time;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/** Retention, junk releases and the daily maintenance job. */
final class Cleanup
{
    private const CHUNK = 10000;

    /** A whole name that is just a random string: 16+ hex characters, or 20+ mixed letters and digits. */
    public static function isObfuscated(?string $name): bool
    {
        $n = trim((string) $name);

        return preg_match('/^[0-9a-fA-F]{16,}$/D', $n) === 1
            || preg_match('/^(?=[A-Za-z0-9]*\d)(?=[A-Za-z0-9]*[A-Za-z])[A-Za-z0-9]{20,}$/D', $n) === 1;
    }

    public static function applyRetention(int $budget = 600): int
    {
        $days = config('nzbforge.cleanup.retention_days');
        if ($days <= 0) {
            return 0;
        }
        $cut = Time::db(time() - (int) ($days * 86400));
        $t0 = time();
        $gone = 0;
        while (time() - $t0 < $budget && ($ids = DB::table('releases')->where('posted', '<', $cut)->limit(self::CHUNK)->pluck('id'))->isNotEmpty()) {
            $gone += DB::table('releases')->whereIn('id', $ids)->delete(); // the word index follows by trigger
        }
        DB::table('spot_comments')->where('posted', '<', $cut)->delete();
        DB::table('spot_reports')->whereNotIn('spot_msgid', DB::table('releases')->whereNotNull('spot_msgid')->select('spot_msgid'))->delete();
        if ($gone) {
            Log::info("retention: deleted $gone releases posted before ".substr($cut, 0, 10));
        }

        return $gone;
    }

    /** Remove releases with only a random name (category Other, not from Spotnet). */
    public static function dropObfuscated(int $budget = 600): int
    {
        if (! config('nzbforge.cleanup.skip_obfuscated')) {
            return 0;
        }
        $t0 = time();
        $gone = $start = 0;
        while (time() - $t0 < $budget) {
            $rows = DB::table('releases')->where('id', '>', $start)->whereBetween('category', [7000, 7999])->whereNull('spot_msgid')
                ->orderBy('id')->limit(self::CHUNK)->get(['id', 'name']);
            if ($rows->isEmpty()) {
                break;
            }
            $start = $rows->last()->id;
            $ids = $rows->filter(fn ($r) => self::isObfuscated($r->name))->pluck('id');
            if ($ids->isNotEmpty()) {
                $gone += DB::table('releases')->whereIn('id', $ids)->delete();
            }
        }
        if ($gone) {
            Log::info("cleanup: deleted $gone releases with only a random name");
        }

        return $gone;
    }

    /** With IMPORT_ADULT=0, also remove the adult releases and spots that are already there. */
    public static function dropAdult(int $budget = 3600): int
    {
        if (config('nzbforge.scanner.import_adult')) {
            return 0;
        }
        $t0 = time();
        $gone = 0;
        while (time() - $t0 < $budget) {
            $rows = DB::table('releases')->whereBetween('category', [6000, 6999])->limit(self::CHUNK)->get(['id', 'spot_msgid']);
            if ($rows->isEmpty()) {
                break;
            }
            $spots = $rows->pluck('spot_msgid')->filter()->values();
            DB::transaction(function () use ($rows, $spots) {
                if ($spots->isNotEmpty()) {
                    DB::table('spot_comments')->whereIn('spot_msgid', $spots)->delete();
                    DB::table('spot_reports')->whereIn('spot_msgid', $spots)->delete();
                }
                DB::table('releases')->whereIn('id', $rows->pluck('id'))->delete();
            });
            $gone += count($rows);
        }
        if ($gone) {
            Log::info("cleanup: deleted $gone adult releases and spots (IMPORT_ADULT=0)");
        }

        return $gone;
    }

    /** ANALYZE/optimize, WAL checkpoint, free pages back to the disk (SQLite). */
    public static function optimize(): void
    {
        if (DB::getDriverName() !== 'sqlite') {
            return;
        }
        $pdo = DB::connection()->getPdo();
        $one = fn (string $sql) => (int) $pdo->query($sql)->fetchColumn();
        $pdo->exec('PRAGMA analysis_limit=1000');
        $pdo->exec('PRAGMA optimize');
        $pdo->query('PRAGMA wal_checkpoint(TRUNCATE)')->fetchAll();
        $auto = $one('PRAGMA auto_vacuum');
        $free = $one('PRAGMA freelist_count');
        $pages = $one('PRAGMA page_count') ?: 1;
        $size = $one('PRAGMA page_size') ?: 4096;
        if ($auto === 2 && $free) { // INCREMENTAL: give freed pages back a bit at a time
            $pdo->query('PRAGMA incremental_vacuum(262144)')->fetchAll(); // 1 GB with 4 KB pages
        } elseif (config('nzbforge.cleanup.vacuum') && $free > 0.1 * $pages) {
            $room = (float) disk_free_space(dirname(DB::connection()->getDatabaseName()));
            if ($room > 1.1 * $pages * $size) {
                Log::info("maintenance: VACUUM ($free of $pages pages free)");
                $pdo->exec('PRAGMA auto_vacuum=INCREMENTAL'); // from now on space can be given back
                $pdo->exec('VACUUM');
            } else {
                Log::info(sprintf('maintenance: %.1f GB could be freed with VACUUM, but the disk has %.1f GB free', $free * $size / 1e9, $room / 1e9));
            }
        }
    }

    public static function run(): array
    {
        $out = ['retention' => self::applyRetention(), 'obfuscated' => self::dropObfuscated(), 'adult' => self::dropAdult()];
        self::optimize();
        Log::info('maintenance: done '.json_encode($out));

        return $out;
    }

    /** For the maintenance endpoint: what retention and junk removal would touch. */
    public static function stats(): array
    {
        $cfg = config('nzbforge.cleanup');
        $out = ['retention_days' => $cfg['retention_days'], 'skip_obfuscated' => $cfg['skip_obfuscated'], 'maintenance_at' => $cfg['maintenance_at']];
        if ($cfg['retention_days'] > 0) {
            $cut = Time::db(time() - (int) ($cfg['retention_days'] * 86400));
            $out['older_than_retention'] = DB::query()->fromSub(DB::table('releases')->select('id')->where('posted', '<', $cut)->limit(1000001), 't')->count();
        }

        return $out;
    }
}
