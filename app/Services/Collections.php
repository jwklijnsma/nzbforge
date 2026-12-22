<?php

namespace App\Services;

use App\Support\Text;
use App\Support\Time;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/** Headers that have been seen but not yet turned into a release. */
final class Collections
{
    /** Where the previous finalize round stopped (all idle collections get their turn). */
    private static int $finalizeFrom = 0;

    private static function key(string $poster, string $base): string
    {
        return "$poster\0$base";
    }

    /** files/have for a collection that only has `data` (new ones, and rows from before the counters). */
    private static function counters(array $data): array
    {
        $files = [];
        $have = 0;
        foreach ($data as $name => $f) {
            $files[$name] = $f['total'];
            $have += count($f['parts']);
        }

        return [$files, $have];
    }

    private static function encodeData(array $data): string
    {
        foreach ($data as &$f) {
            $f['parts'] = (object) $f['parts'];
        }

        return Text::json((object) $data);
    }

    /**
     * Store parsed headers (see Overview::parse). New collections go in with bulk INSERTs; for existing ones
     * only the new parts are written (one small chunk row per collection per batch) plus their counters.
     */
    public static function ingest(int $groupId, array $parsed): void
    {
        $cache = [];
        $bases = array_values(array_unique(array_map('strval', array_column($parsed, 'base'))));
        foreach (array_chunk($bases, 500) as $chunk) {
            $rows = DB::table('collections')->where('group_id', $groupId)->whereIn('base', $chunk)
                ->get(['id', 'poster', 'base', 'set_total', 'posted', 'updated', 'files', 'have']);
            foreach ($rows as $col) {
                $col->files = $col->files === null ? null : json_decode($col->files, true);
                $cache[self::key($col->poster, $col->base)] = $col;
            }
        }
        $added = $new = $acc = [];
        foreach ($parsed as $p) {
            $key = self::key($p['poster'], $p['base']);
            [$file, $part, $when] = [$p['file'], $p['part'], Time::db($p['when'])];
            if ($col = $cache[$key] ?? null) {
                if (! isset($acc[$col->id])) {
                    if ($col->have === null) { // from before the counters: count its stored parts once
                        $data = json_decode(DB::table('collections')->where('id', $col->id)->value('data') ?: '[]', true);
                        [$col->files, $col->have] = self::counters($data);
                    }
                    $acc[$col->id] = ['col' => $col, 'files' => [], 'set_total' => $col->set_total,
                        'updated' => $col->updated, 'posted' => $col->posted, 'have' => 0];
                }
                $a = &$acc[$col->id];
                if (! isset($added[$col->id][$file][$part])) {
                    $added[$col->id][$file][$part] = [$p['msgid'], $p['bytes']];
                    $a['have']++;
                }
                if (! isset($col->files[$file])) {
                    $a['files'][$file] = $p['parts_total'];
                }
                $a['set_total'] = $a['set_total'] ?: $p['set_total'];
                $a['updated'] = max($a['updated'], $when);
                $a['posted'] = min($a['posted'], $when);
                unset($a);

                continue;
            }
            $new[$key] ??= ['group_id' => $groupId, 'poster' => $p['poster'], 'base' => $p['base'],
                'set_total' => $p['set_total'], 'posted' => $when, 'updated' => $when, 'data' => []];
            $row = &$new[$key];
            $row['data'][$file] ??= ['total' => $p['parts_total'], 'parts' => []];
            $row['data'][$file]['parts'][$part] = [$p['msgid'], $p['bytes']];
            $row['set_total'] = $row['set_total'] ?: $p['set_total'];
            $row['updated'] = max($row['updated'], $when);
            $row['posted'] = min($row['posted'], $when);
            unset($row);
        }
        foreach ($acc as $id => $a) {
            $col = $a['col'];
            DB::table('collections')->where('id', $id)->update([
                'files' => Text::json((object) ($col->files + $a['files'])), 'have' => $col->have + $a['have'],
                'set_total' => $a['set_total'], 'updated' => $a['updated'], 'posted' => $a['posted'],
            ]);
        }
        $chunks = [];
        foreach ($added as $id => $files) {
            $chunks[] = ['collection_id' => $id, 'parts' => Text::json((object) array_map(fn ($p) => (object) $p, $files))];
        }
        foreach (array_chunk($chunks, 500) as $rows) {
            DB::table('collection_chunks')->insert($rows);
        }
        $rows = [];
        foreach ($new as $row) {
            [$files, $have] = self::counters($row['data']);
            $rows[] = array_merge($row, ['data' => self::encodeData($row['data']), 'files' => Text::json((object) $files), 'have' => $have]);
        }
        foreach (array_chunk($rows, 500) as $batch) {
            DB::table('collections')->insert($batch);
        }
    }

    /** All parts of a collection: its own `data` plus every chunk, as {file: {total, parts}}. */
    public static function data(object $col): array
    {
        $data = json_decode($col->data ?: '[]', true) ?: [];
        $totals = json_decode($col->files ?: '[]', true) ?: [];
        foreach (DB::table('collection_chunks')->where('collection_id', $col->id)->orderBy('id')->pluck('parts') as $json) {
            foreach (json_decode($json, true) as $name => $parts) {
                $data[$name] ??= ['total' => $totals[$name] ?? 0, 'parts' => []];
                $data[$name]['parts'] = array_replace($data[$name]['parts'], $parts);
            }
        }
        foreach ($data as $name => &$f) {
            $f['total'] = $f['total'] ?: ($totals[$name] ?? 0) ?: count($f['parts']);
        }

        return $data;
    }

    public static function drop(array $ids): void
    {
        foreach (array_chunk($ids, 500) as $part) {
            DB::table('collection_chunks')->whereIn('collection_id', $part)->delete();
            DB::table('collections')->whereIn('id', $part)->delete();
        }
    }

    /**
     * 'ready', 'stale' or null (wait). `behind`: how far the group's pull has gone past this collection in
     * posting time; while catching up on old headers, wall-clock idleness alone would say "done" too early.
     */
    public static function verdict(int $now, int $updated, ?int $pulledTo, int $have, float $want, int $nfiles, int $nmain, ?int $setTotal): ?string
    {
        $cfg = config('nzbforge.scanner');
        $idle = $now - $updated;
        $behind = $pulledTo ? $pulledTo - $updated : $idle;
        if ($idle < 600 || $behind < 600) {
            return null;
        }
        $comp = $want ? min(1.0, $have / $want) : 0;
        if (($comp >= 0.99 && ($setTotal === null || $nfiles >= $setTotal))
            || ($comp >= $cfg['min_completion'] && $nmain && $idle > 7200 && $behind > 7200)) {
            return 'ready';
        }
        if ($idle > $cfg['expire_days'] * 86400 && $behind > $cfg['expire_behind_hours'] * 3600) {
            return 'stale';
        }
        if ($cfg['collection_max_days'] && $idle > $cfg['collection_max_days'] * 86400) {
            return 'stale';
        }

        return null;
    }

    private static function stats(int $start): array
    {
        if (DB::getDriverName() === 'sqlite') {
            // Counted by SQLite from the stored JSON: the part lists never become PHP arrays
            return DB::select(<<<'SQL'
                SELECT c.id, c.group_id, c.set_total, c.updated,
                  CASE WHEN c.files IS NOT NULL THEN c.have
                       ELSE (SELECT count(*) FROM json_each(c.data) d, json_each(d.value, '$.parts')) END AS have,
                  CASE WHEN c.files IS NOT NULL THEN (SELECT total(value) FROM json_each(c.files))
                       ELSE (SELECT total(json_extract(value, '$.total')) FROM json_each(c.data)) END AS want,
                  (SELECT count(*) FROM json_each(coalesce(c.files, c.data))) AS nfiles,
                  (SELECT count(*) FROM json_each(coalesce(c.files, c.data)) WHERE lower(key) NOT LIKE '%.par2') AS nmain
                FROM collections c WHERE c.id > ? ORDER BY c.id LIMIT 20000
                SQL, [$start]);
        }

        return DB::table('collections')->where('id', '>', $start)->orderBy('id')->limit(2000)->get()->map(function ($c) {
            [$files, $have] = $c->have === null ? self::counters(json_decode($c->data, true)) : [json_decode($c->files, true), $c->have];

            return (object) ['id' => $c->id, 'group_id' => $c->group_id, 'set_total' => $c->set_total, 'updated' => $c->updated,
                'have' => $have, 'want' => array_sum($files), 'nfiles' => count($files),
                'nmain' => count(array_filter(array_keys($files), fn ($n) => ! str_ends_with(strtolower((string) $n), '.par2')))];
        })->all();
    }

    /** Turn complete collections into releases and drop stale ones, for at most FINALIZE_SECONDS. */
    public static function finalize(): int
    {
        $now = time();
        $t0 = microtime(true);
        $groups = DB::table('groups')->get(['id', 'name', 'pulled_to'])->keyBy('id');
        $made = $dropped = 0;
        $start = self::$finalizeFrom;
        while (true) {
            $stats = self::stats($start);
            if (! $stats) {
                self::$finalizeFrom = 0; // walked them all: next round starts from the beginning
                break;
            }
            $start = end($stats)->id;
            DB::transaction(function () use ($stats, $now, $groups, &$made, &$dropped) {
                $done = [];
                foreach ($stats as $s) {
                    $g = $groups[$s->group_id] ?? null;
                    $v = self::verdict($now, Time::ts($s->updated), Time::ts($g?->pulled_to), (int) $s->have, (float) $s->want,
                        (int) $s->nfiles, (int) $s->nmain, $s->set_total === null ? null : (int) $s->set_total);
                    if ($v === 'ready' && $g) {
                        $col = DB::table('collections')->where('id', $s->id)->first();
                        $made += (int) Releases::make($col, $g->name, self::data($col));
                        $done[] = $s->id;
                    } elseif ($v === 'stale') {
                        $done[] = $s->id;
                        $dropped++;
                    }
                }
                self::drop($done);
            });
            if (microtime(true) - $t0 > config('nzbforge.scanner.finalize_seconds')) {
                self::$finalizeFrom = $start; // out of time: continue here next round
                break;
            }
        }
        if (DB::getDriverName() === 'sqlite') {
            try { // big deletes grow the write-ahead log; fold it back into the database now
                DB::select('PRAGMA wal_checkpoint(PASSIVE)');
            } catch (\Throwable) {
            }
        }
        Log::info(sprintf('finalize: %d releases created, %d expired in %.0f s', $made, $dropped, microtime(true) - $t0));

        return $made;
    }

    public static function resetFinalize(): void
    {
        self::$finalizeFrom = 0;
    }
}
