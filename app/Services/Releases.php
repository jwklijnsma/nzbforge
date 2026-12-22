<?php

namespace App\Services;

use App\Support\Text;
use App\Support\Time;
use App\Usenet\Parser;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/** Turning collections into releases, and re-running the parser over releases that exist. */
final class Releases
{
    public const JSON = ['files_data', 'spot_nzb'];

    /** A releases row as an array with its JSON columns decoded. */
    public static function row(?object $r): ?array
    {
        if (! $r) {
            return null;
        }
        $r = (array) $r;
        foreach (self::JSON as $c) {
            if (array_key_exists($c, $r)) {
                $r[$c] = $r[$c] === null ? null : json_decode($r[$c], true);
            }
        }

        return $r;
    }

    public static function find(string $guid): ?array
    {
        return self::row(DB::table('releases')->where('guid', $guid)->first());
    }

    public static function update(int $id, array $values): void
    {
        foreach (self::JSON as $c) {
            if (isset($values[$c])) {
                $values[$c] = Text::json($values[$c]);
            }
        }
        if ($values) {
            DB::table('releases')->where('id', $id)->update($values);
        }
    }

    /** Make the release of a finished collection; false when it exists already or isn't wanted. */
    public static function make(object $col, string $group, array $data): bool
    {
        $guid = sha1("$group|{$col->poster}|{$col->base}");
        if (DB::table('releases')->where('guid', $guid)->exists()) {
            return false;
        }
        ksort($data, SORT_STRING);
        $files = [];
        $size = $main = 0;
        foreach ($data as $name => $f) {
            $parts = [];
            foreach ($f['parts'] as $n => $v) {
                $parts[] = [(int) $n, $v[0], $v[1]];
                $size += $v[1];
            }
            sort($parts);
            $files[] = ['name' => (string) $name, 'total' => $f['total'], 'parts' => $parts];
            $main += str_ends_with(strtolower((string) $name), '.par2') ? 0 : 1;
        }
        [$cat, $season, $episode] = Parser::categorize($col->base, Parser::fileExts($files));
        if ((! config('nzbforge.scanner.import_adult') && $cat >= 6000 && $cat < 7000)
            || (config('nzbforge.cleanup.skip_obfuscated') && $cat >= 7000 && $cat < 8000 && Cleanup::isObfuscated($col->base))) {
            return false; // not wanted (IMPORT_ADULT=0) or only a random name (SKIP_OBFUSCATED=1)
        }
        [$title, $year] = Parser::extractTitle($col->base);
        DB::table('releases')->insert([
            'guid' => $guid, 'name' => $col->base, 'searchname' => Parser::searchName($col->base), 'group_name' => $group,
            'poster' => $col->poster, 'posted' => $col->posted, 'size' => $size, 'category' => $cat, 'season' => $season,
            'episode' => $episode, 'files' => $main ?: 1, 'grabs' => 0, 'files_data' => Text::json($files),
            'title' => $title, 'year' => $year, 'info_at' => Time::db(),
        ] + Parser::releaseInfo($col->base));

        return true;
    }

    /** Fill the Spotweb-style details for releases indexed before they existed; re-check 'Other'. */
    public static function tagPending(int $limit = 5000): int
    {
        $rows = DB::table('releases')->whereNull('info_at')->limit($limit)->get(['id', 'name', 'category', 'files_data']);
        DB::transaction(function () use ($rows) {
            foreach ($rows as $r) {
                $values = Parser::releaseInfo($r->name) + ['info_at' => Time::db()];
                if ((int) $r->category === 7000) {
                    $values['category'] = Parser::categorize($r->name, Parser::fileExts(json_decode($r->files_data, true)))[0];
                }
                DB::table('releases')->where('id', $r->id)->update($values);
            }
        });
        if (count($rows)) {
            Log::info('details: tagged '.count($rows).' releases');
        }

        return count($rows);
    }

    /**
     * Run the current parser over existing releases (like Spottarr's reindex). Releases whose title changes get
     * a fresh metadata lookup. Spots keep the category Spotnet gave them. Returns [looked at, changed].
     */
    public static function reindex(?int $since = null, ?int $category = null, int $chunk = 5000): array
    {
        $start = $seen = $changed = 0;
        while (true) {
            $q = DB::table('releases')->where('id', '>', $start)->orderBy('id')->limit($chunk);
            if ($since) {
                $q->where('posted', '>=', Time::db($since));
            }
            if ($category) {
                $category % 1000 === 0 ? $q->whereBetween('category', [$category, $category + 999]) : $q->where('category', $category);
            }
            $rows = $q->get(['id', 'name', 'category', 'season', 'episode', 'title', 'year', 'spot_msgid', 'files_data']);
            if ($rows->isEmpty()) {
                break;
            }
            $start = $rows->last()->id;
            DB::transaction(function () use ($rows, &$changed) {
                foreach ($rows as $r) {
                    $before = [(int) $r->category, $r->season === null ? null : (int) $r->season,
                        $r->episode === null ? null : (int) $r->episode, $r->title, $r->year === null ? null : (int) $r->year];
                    [$cat, $season, $episode] = $before;
                    if (! $r->spot_msgid) {
                        [$cat, $season, $episode] = Parser::categorize($r->name, Parser::fileExts(json_decode($r->files_data, true)));
                    }
                    [$title, $year] = Parser::extractTitle($r->spot_msgid ? preg_replace('/[()\[\]{}]/', ' ', $r->name) : $r->name);
                    $values = Parser::releaseInfo($r->name) + ['category' => $cat, 'season' => $season, 'episode' => $episode, 'title' => $title, 'year' => $year];
                    if ([$cat, $season, $episode, $title, $year] !== $before) {
                        $changed++;
                        if ($title !== $before[3] || $year !== $before[4]) {
                            $values['enriched_at'] = null; // look the new title up again
                        }
                    }
                    DB::table('releases')->where('id', $r->id)->update($values);
                }
            });
            $seen += count($rows);
        }
        Log::info("reindex: $seen releases, $changed changed");

        return [$seen, $changed];
    }
}
