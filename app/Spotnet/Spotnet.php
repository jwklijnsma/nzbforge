<?php

namespace App\Spotnet;

use App\Nntp\Connection;
use App\Nntp\ConnectionException;
use App\Nntp\NntpException;
use App\Nntp\Pool;
use App\Nntp\Task;
use App\Services\Releases;
use App\Services\Scanner;
use App\Services\Status;
use App\Support\Text;
use App\Support\Time;
use App\Usenet\Overview;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/**
 * Spots, their NZBs, comments and spam reports, read the way Spotweb reads them: spots in free.pt, NZBs in
 * alt.binaries.ftd (fetched on first download), comments in free.usenet, reports in free.willey. Spots,
 * comments and delete messages are only accepted with a valid signature.
 */
class Spotnet
{
    public function cfg(string $key): mixed
    {
        return config("nzbforge.spotnet.$key");
    }

    public function enabled(): bool
    {
        return $this->cfg('enabled');
    }

    public function groups(): array
    {
        return ['spots' => $this->cfg('spot_group'), 'comments' => $this->cfg('comment_group'), 'reports' => $this->cfg('report_group')];
    }

    // ---------- full spot (HEAD) and NZB ----------
    private function fullValues(array $rel, array $full): array
    {
        $values = ['spot_full_at' => Time::db()];
        if (! empty($full['description'])) {
            $values['spot_description'] = Text::cut($full['description'], 20000);
        }
        if (! empty($full['nzb'])) {
            $values['spot_nzb'] = $full['nzb'];
        }
        if (preg_match('#^https?://#', $full['website'] ?? '') && ! $rel['website']) {
            $values['website'] = Text::cut($full['website'], 512);
        }
        if (preg_match('#^https?://#', $full['image'] ?? '') && ! $rel['poster_url']) {
            $values['poster_url'] = Text::cut($full['image'], 512);
        }

        return $values;
    }

    /** Download a spot's NZB into files_data (once). Returns the (updated) release. */
    public function ensureNzb(array $rel, ?Connection $conn = null): array
    {
        if ($rel['files_data'] || ! $rel['spot_msgid']) {
            return $rel;
        }
        $own = $conn === null;
        if ($own) {
            if (config('nzbforge.nntp.host') === '') {
                throw new \RuntimeException('NNTP_HOST is not set');
            }
            $conn = app()->make(Connection::class, ['compress' => false]);
        }
        $values = [];
        try {
            if (! $rel['spot_nzb']) {
                $head = $conn->head($rel['spot_msgid']) ?? throw new \RuntimeException('spot is no longer on the server');
                $values = $this->fullValues($rel, SpotParser::full($head));
                $rel = array_merge($rel, $values);
            }
            if (! $rel['spot_nzb']) {
                throw new \RuntimeException('spot has no NZB');
            }
            $bodies = [];
            foreach ($rel['spot_nzb'] as $msgid) {
                $bodies[] = $conn->body($msgid) ?? throw new \RuntimeException("NZB article <$msgid> is not on the server");
            }
            $files = SpotParser::nzb(SpotParser::decodeNzb($bodies), $this->cfg('nzb_group'));
            if (! $files) {
                throw new \RuntimeException('NZB has no files');
            }
        } finally {
            if ($own) {
                $conn->close();
            }
        }
        $main = count(array_filter($files, fn ($f) => ! str_ends_with(strtolower($f['name']), '.par2')));
        $size = array_sum(array_map(fn ($f) => array_sum(array_column($f['parts'], 2)), $files));
        $values = array_merge($values, ['files_data' => $files, 'files' => $main ?: 1, 'size' => $size ?: $rel['size']]);
        Releases::update($rel['id'], $values);

        return array_merge($rel, $values);
    }

    // ---------- storing ----------
    private function state(string $name): object
    {
        $group = $this->groups()[$name];
        $st = DB::table('spotnet_state')->where('name', $name)->first();
        if (! $st) {
            DB::table('spotnet_state')->insert(['name' => $name, 'group' => $group, 'last_article' => 0, 'found' => 0]);
        } elseif ($st->group !== $group) { // group changed in the settings: start over there
            DB::table('spotnet_state')->where('name', $name)->update(['group' => $group, 'last_article' => 0]);
        }

        return DB::table('spotnet_state')->where('name', $name)->first();
    }

    private function saveState(string $name, array $values): void
    {
        DB::table('spotnet_state')->where('name', $name)->update($values);
    }

    /** XOVER lines -> [[subject, from, date, msgid]] (raw bytes). */
    private static function overview(array $lines): array
    {
        $out = [];
        foreach ($lines as $line) {
            $f = explode("\t", $line);
            if (count($f) >= 5) {
                $out[] = [$f[1], $f[2], $f[3], trim(trim($f[4]), '<>')];
            }
        }

        return $out;
    }

    /** Which of $values exist in $table.$column, as a set. */
    private static function known(string $table, string $column, array $values): array
    {
        $out = [];
        foreach (array_chunk(array_values($values), 500) as $chunk) {
            foreach (DB::table($table)->whereIn($column, $chunk)->pluck($column) as $v) {
                $out[$v] = true;
            }
        }

        return $out;
    }

    /** Remove spots (and their comments) and remember not to index them again. */
    private function removeSpots(array $msgids, string $reason): int
    {
        $msgids = array_values(array_diff(array_unique($msgids), array_keys(self::known('spot_blocks', 'msgid', $msgids))));
        if (! $msgids) {
            return 0;
        }
        $now = Time::db();
        DB::table('spot_blocks')->insert(array_map(fn ($m) => ['msgid' => $m, 'reason' => Text::cut($reason, 64), 'at' => $now], $msgids));
        $n = 0;
        foreach (array_chunk($msgids, 500) as $chunk) {
            $n += DB::table('releases')->whereIn('spot_msgid', $chunk)->delete();
            DB::table('spot_comments')->whereIn('spot_msgid', $chunk)->delete();
            DB::table('spot_comments')->whereIn('msgid', $chunk)->delete(); // a moderated comment
        }

        return $n;
    }

    public function storeSpots(array $lines, ?int $since = null): int
    {
        $since ??= time() - (int) (($this->cfg('days') ?: 36500) * 86400);
        $spots = $commands = [];
        foreach (self::overview($lines) as [$subject, $from, $date, $msgid]) {
            $msgid = Text::utf8($msgid);
            if (! $sp = SpotParser::header($subject, $from, $msgid)) {
                continue;
            }
            $sp['posted'] = min(Overview::date($date), time());
            if (isset($sp['command'])) {
                $commands[] = $sp;
            } elseif ($sp['keyid'] !== 2 && $sp['posted'] >= $since) {
                $spots[] = $sp;
            }
        }
        $ids = array_column($spots, 'msgid');
        $skip = self::known('releases', 'spot_msgid', $ids) + self::known('spot_blocks', 'msgid', $ids);
        $added = 0;
        foreach ($spots as $sp) {
            if (isset($skip[$sp['msgid']])) {
                continue;
            }
            $skip[$sp['msgid']] = true;
            $rel = SpotParser::release($sp, $sp['posted'], $this->cfg('spot_group'));
            if (! config('nzbforge.scanner.import_adult') && $rel['category'] >= 6000 && $rel['category'] < 7000) {
                continue;
            }
            $added += DB::table('releases')->insertOrIgnore($rel);
        }
        foreach ($commands as $cmd) {
            $target = $cmd['command'][1];
            if ($cmd['personal']) {
                // only the spotter themselves, and within 5 days of the spot
                $rel = DB::table('releases')->where('spot_msgid', $target)->first(['spotter_id', 'posted']);
                if (! $rel || ! $cmd['spotterid'] || $rel->spotter_id !== $cmd['spotterid']
                    || abs($cmd['posted'] - Time::ts($rel->posted)) > 5 * 86400) {
                    continue;
                }
                $this->removeSpots([$target], 'removed by the spotter');
            } else {
                $this->removeSpots([$target], 'removed by a moderator');
            }
        }

        return $added;
    }

    /** 'abc.7.1.2@spot.net' -> ['abc@spot.net', 7]: the spot it is about and its rating (0 = none). */
    public static function commentRef(string $msgid): array
    {
        $at = strpos($msgid, '@');
        if ($at === false) {
            return [null, 0];
        }
        $parts = explode('.', $msgid);
        $rating = count($parts) === 5 && ctype_digit($parts[1]) ? (int) $parts[1] : 0;

        return [explode('@', $parts[0])[0].substr($msgid, $at), $rating >= 1 && $rating <= 10 ? $rating : 0];
    }

    private static function fromName(string $from): string
    {
        $lt = strpos($from, '<');

        return $lt === false ? $from : trim(substr($from, 0, $lt), " \t\n\r\0\x0b");
    }

    public function storeComments(array $lines): int
    {
        $found = [];
        foreach (self::overview($lines) as [, $from, $date, $msgid]) {
            $msgid = Text::utf8($msgid);
            [$ref, $rating] = self::commentRef($msgid);
            if ($ref) {
                $found[] = [$msgid, $ref, $rating, $date, $from];
            }
        }
        $spots = self::known('releases', 'spot_msgid', array_unique(array_column($found, 1)));
        $have = self::known('spot_comments', 'msgid', array_column(array_filter($found, fn ($f) => isset($spots[$f[1]])), 0));
        $added = 0;
        foreach ($found as [$msgid, $ref, $rating, $date, $from]) {
            if (isset($spots[$ref]) && ! isset($have[$msgid])) {
                $have[$msgid] = true;
                $added += DB::table('spot_comments')->insertOrIgnore(['msgid' => $msgid, 'spot_msgid' => $ref, 'rating' => $rating,
                    'posted' => Time::db(Overview::date($date)), 'poster' => Text::cut(Text::fromHeader(self::fromName($from)), 255)]);
            }
        }

        return $added;
    }

    public function storeReports(array $lines): int
    {
        $found = [];
        foreach (self::overview($lines) as [$subject, $from, , $msgid]) {
            $words = explode(' ', $subject);
            if (count($words) > 2) {
                $found[Text::utf8($msgid)] = [Text::utf8(substr($words[1], 1, -1)), substr($words[0], 0, 32), substr($from, 0, 255)];
            }
        }
        $have = self::known('spot_reports', 'msgid', array_map('strval', array_keys($found)));
        $touched = [];
        $added = 0;
        foreach ($found as $msgid => [$ref, $keyword, $reporter]) {
            if (! isset($have[$msgid]) && $ref !== '') {
                $added += DB::table('spot_reports')->insertOrIgnore(['msgid' => (string) $msgid, 'spot_msgid' => $ref,
                    'keyword' => Text::cut(Text::fromHeader($keyword), 32), 'reporter' => Text::cut(Text::fromHeader($reporter), 255)]);
                $touched[$ref] = true;
            }
        }
        $this->applyReports(array_map('strval', array_keys($touched)));

        return $added;
    }

    private function applyReports(array $refs): void
    {
        $limit = $this->cfg('report_limit');
        $over = [];
        foreach ($refs as $ref) {
            $n = DB::table('spot_reports')->where('spot_msgid', $ref)->distinct()->count('reporter');
            if ($limit && $n >= $limit) {
                $over[] = $ref;
            } else {
                DB::table('releases')->where('spot_msgid', $ref)->update(['spot_reports' => $n]);
            }
        }
        if ($over) {
            $this->removeSpots($over, "reported as spam ($limit+ reporters)");
        }
    }

    // ---------- pulling ----------
    private static function xoverOne(Pool $pool, string $group, int $x, int $y): Task
    {
        return $pool->submit(fn (Connection $c) => $c->xover($x, $y), $group);
    }

    /** A range that keeps timing out is halved; a piece that still fails is skipped, so it can't stop the group. */
    private function xover(Pool $pool, string $group, int $x, int $y, ?int $min = null): array
    {
        $min ??= max(100, intdiv(config('nzbforge.scanner.batch'), 16));
        try {
            return self::xoverOne($pool, $group, $x, $y)->result();
        } catch (NntpException $e) { // 423: no articles in that range
            if (! str_starts_with($e->getMessage(), 'XOVER: 423')) {
                throw $e;
            }

            return [];
        } catch (ConnectionException $e) {
            if ($y - $x + 1 <= $min) {
                Log::warning("spotnet $group: skipping $x-$y after {$e->getMessage()}");

                return [];
            }
            $mid = intdiv($x + $y, 2);
            Log::info("spotnet $group: $x-$y failed ({$e->getMessage()}); fetching it in two halves");

            return array_merge($this->xover($pool, $group, $x, $mid, $min), $this->xover($pool, $group, $mid + 1, $y, $min));
        }
    }

    /** Read new articles of one Spotnet group with XOVER and hand each batch (in order) to $store. */
    public function pullGroup(Pool $pool, string $name, callable $store): int
    {
        $st = $this->state($name);
        $days = $this->cfg('days');
        try {
            [$first, $last, $start] = $pool->submit(function (Connection $c) use ($st, $days) {
                $c->currentGroup = null;
                [$first, $last] = $c->group($st->group);
                $c->currentGroup = $st->group;
                // a first pull starts at the first article of the last SPOTNET_DAYS
                $start = ! $st->last_article && $days && $last >= $first
                    ? Scanner::articleAt($c, $first, $last, time() - (int) ($days * 86400)) : null;

                return [$first, $last, $start];
            })->result();
        } catch (NntpException $e) { // e.g. 411 no such group
            $this->saveState($name, ['last_error' => Text::cut($e->getMessage(), 255)]);
            Log::warning("{$st->group}: {$e->getMessage()}");

            return 0;
        }
        $this->saveState($name, ['server_first' => $first, 'server_last' => $last, 'last_error' => null]);
        if ($last < $first || $last === 0) {
            $this->saveState($name, ['scanned_at' => Time::db()]);

            return 0;
        }
        $position = $st->last_article > $last ? 0 : (int) $st->last_article;
        $batch = config('nzbforge.scanner.batch');
        $a = $position ? $position + 1 : ($start ?: max($first, $last - config('nzbforge.scanner.initial_articles')));
        $ranges = [];
        for ($x = $a; $x <= $last; $x += $batch) {
            $ranges[] = [$x, min($x + $batch - 1, $last)];
        }
        $inflight = [];
        $total = $next = 0;
        $found = (int) $st->found;
        Status::scanner(['state' => "spotnet: $name", 'group' => $st->group, 'article_from' => $a, 'article_to' => $last, 'article' => $a - 1]);
        try {
            while ($next < count($ranges) || $inflight) {
                while ($next < count($ranges) && count($inflight) < max(2, $pool->size)) {
                    [$x, $y] = $ranges[$next++];
                    $inflight[] = [$x, $y, self::xoverOne($pool, $st->group, $x, $y)];
                }
                [$x, $y, $task] = array_shift($inflight);
                try {
                    $lines = $task->result();
                } catch (NntpException $e) {
                    if (! str_starts_with($e->getMessage(), 'XOVER: 423')) {
                        throw $e;
                    }
                    $lines = [];
                } catch (ConnectionException $e) { // split the range instead of failing the group
                    Log::info("spotnet {$st->group}: $x-$y failed ({$e->getMessage()}); fetching it in two halves");
                    $mid = intdiv($x + $y, 2);
                    $lines = array_merge($this->xover($pool, $st->group, $x, $mid), $this->xover($pool, $st->group, $mid + 1, $y));
                }
                $n = DB::transaction(function () use ($store, $lines, $name, &$found, $y) {
                    $n = $store($lines);
                    $found += $n;
                    $this->saveState($name, ['found' => $found, 'last_article' => $y]);

                    return $n;
                });
                $total += $n;
                Status::scanner(['article' => $y]);
                Log::info("spotnet {$st->group}: $y/$last, $n new");
            }
        } catch (\Throwable $e) {
            $this->saveState($name, ['last_error' => Text::cut($e->getMessage(), 255)]);
            throw $e;
        } finally {
            foreach ($inflight as $f) {
                $f[2]->cancel();
            }
        }
        $this->saveState($name, ['scanned_at' => Time::db()]);

        return $total;
    }

    /** Read the full spot (HEAD) of the newest spots that don't have it yet. */
    public function fetchFull(Pool $pool, ?int $limit = null): int
    {
        $limit ??= $this->cfg('full_per_pass');
        if ($limit <= 0) {
            return 0;
        }
        $rels = DB::table('releases')->whereNotNull('spot_msgid')->whereNull('spot_full_at')->orderByDesc('posted')
            ->limit($limit)->get(['id', 'spot_msgid', 'website', 'poster_url']);
        $tasks = [];
        foreach ($rels as $r) {
            $tasks[] = [(array) $r, $pool->submit(fn (Connection $c) => $c->head($r->spot_msgid))];
        }
        $values = [];
        foreach ($tasks as [$r, $task]) {
            try {
                $head = $task->result();
            } catch (\Throwable $e) {
                Log::warning("full spot {$r['spot_msgid']}: {$e->getMessage()}");

                continue;
            }
            $values[$r['id']] = $this->fullValues($r, $head ? SpotParser::full($head) : []);
        }
        DB::transaction(function () use ($values) {
            foreach ($values as $id => $v) {
                Releases::update($id, $v);
            }
        });

        return count($values);
    }

    private static function userKey(string $value): ?array
    {
        if (! preg_match('/<Modulus>([^<]+)<\/Modulus>/', $value, $m)) {
            return null;
        }

        return [trim($m[1]), preg_match('/<Exponent>([^<]+)<\/Exponent>/', $value, $e) ? trim($e[1]) : 'AQAB'];
    }

    /** [verified, spotter id, poster] for a comment article. */
    public static function verifyComment(string $msgid, array $headers, array $body): array
    {
        [$sig, $key, $from] = ['', null, ''];
        foreach (SpotParser::headers($headers) as [$name, $value]) {
            if ($name === 'x-user-signature') {
                $sig = Signatures::unprepare(trim($value));
            } elseif ($name === 'x-user-key') {
                $key = self::userKey($value);
            } elseif ($name === 'from') {
                $from = str_contains($value, '<') ? self::fromName($value) : trim($value, " \t\n\r\0\x0b");
            }
        }
        if ($sig === '' || ! $key) {
            return [false, null, $from];
        }
        // Spotweb converts the From name from UTF-8 to ISO-8859-1 before checking
        $name = mb_check_encoding($from, 'UTF-8') ? mb_convert_encoding($from, 'ISO-8859-1', 'UTF-8') : $from;
        $ok = Signatures::verify("<$msgid>", $sig, ...$key)
            || Signatures::verify("<$msgid>".implode("\r\n", $body)."\r\n".$name, $sig, ...$key);

        return [$ok, $ok ? Signatures::spotterId($key[0]) : null, $from];
    }

    /** Read and verify the newest comments not read yet; update their spots' comment count and rating. */
    public function fetchComments(Pool $pool, ?int $limit = null): int
    {
        $limit ??= $this->cfg('comments_per_pass');
        if ($limit <= 0) {
            return 0;
        }
        $tasks = [];
        foreach (DB::table('spot_comments')->whereNull('verified')->orderByDesc('posted')->limit($limit)->get(['id', 'msgid', 'spot_msgid', 'poster']) as $c) {
            $tasks[] = [$c, $pool->submit(fn (Connection $conn) => $conn->article($c->msgid))];
        }
        $updates = $touched = [];
        foreach ($tasks as [$c, $task]) {
            try {
                $art = $task->result();
            } catch (\Throwable $e) {
                Log::warning("comment {$c->msgid}: {$e->getMessage()}");

                continue;
            }
            $touched[$c->spot_msgid] = true;
            if (! $art) {
                $updates[$c->id] = ['verified' => false];

                continue;
            }
            [$ok, $sid, $poster] = self::verifyComment($c->msgid, ...$art);
            $values = ['verified' => $ok, 'spotter_id' => $sid];
            if ($ok) {
                $values['body'] = Text::cut(SpotParser::ubb(Text::utf8(implode("\n", $art[1]))), 10240);
                $values['poster'] = Text::cut(Text::fromHeader($poster), 255) ?: $c->poster;
            }
            $updates[$c->id] = $values;
        }
        DB::transaction(function () use ($updates, $touched) {
            foreach ($updates as $id => $v) {
                DB::table('spot_comments')->where('id', $id)->update($v);
            }
            $this->updateCounts(array_map('strval', array_keys($touched)));
        });

        return count($tasks);
    }

    public function updateCounts(array $refs): void
    {
        foreach ($refs as $ref) {
            $q = fn () => DB::table('spot_comments')->where('spot_msgid', $ref)->where('verified', true);
            $n = $q()->count();
            $rated = $q()->where('rating', '>', 0)->avg('rating');
            DB::table('releases')->where('spot_msgid', $ref)->update(['spot_comments' => $n ?: null, 'spot_rating' => $rated ? round($rated, 1) : null]);
        }
    }

    /** One Spotnet round: reports, spots, comments, then full spots and comment articles. */
    public function pull(Pool $pool, ?array &$summary = null): array
    {
        $comments = $this->cfg('comments_per_pass') > 0;
        $steps = array_filter([
            'reports' => fn () => $this->pullGroup($pool, 'reports', $this->storeReports(...)),
            'spots' => fn () => $this->pullGroup($pool, 'spots', $this->storeSpots(...)),
            'comments' => $comments ? fn () => $this->pullGroup($pool, 'comments', $this->storeComments(...)) : null,
            'full spots' => function () use ($pool) {
                Status::scanner(['state' => 'spotnet: full spots', 'group' => null]);

                return $this->fetchFull($pool);
            },
            'comment articles' => $comments ? function () use ($pool) {
                Status::scanner(['state' => 'spotnet: comments', 'group' => null]);

                return $this->fetchComments($pool);
            } : null,
        ]);
        $out = [];
        $t0 = microtime(true);
        foreach ($steps as $name => $step) {
            try {
                $out[$name] = $step();
            } catch (\Throwable $e) {
                Log::warning("spotnet $name failed: {$e->getMessage()}");
                if ($summary !== null) {
                    $summary['errors'][] = "spotnet $name: {$e->getMessage()}";
                }
            }
        }
        Log::info(sprintf('spotnet: %s in %.0fs', Text::json($out), microtime(true) - $t0));
        if ($summary !== null) {
            $summary['spotnet'] = $out;
            $summary['releases'] += $out['spots'] ?? 0;
        }

        return $out;
    }

    public function status(): array
    {
        $states = DB::table('spotnet_state')->get()->keyBy('name');
        $groups = [];
        foreach ($this->groups() as $name => $group) {
            if ($name === 'comments' && $this->cfg('comments_per_pass') <= 0) {
                continue;
            }
            $s = $states[$name] ?? null;
            $groups[] = ['name' => $name, 'group' => $group, 'last_article' => (int) ($s->last_article ?? 0),
                'server_last' => $s?->server_last, 'found' => (int) ($s->found ?? 0), 'scanned_at' => Time::iso($s?->scanned_at),
                'error' => $s?->last_error];
        }

        return ['enabled' => $this->enabled(), 'nzb_group' => $this->cfg('nzb_group'), 'days' => $this->cfg('days'),
            'report_limit' => $this->cfg('report_limit'), 'spots' => DB::table('releases')->whereNotNull('spot_msgid')->count(),
            'blocked' => DB::table('spot_blocks')->count(), 'groups' => $groups];
    }
}
