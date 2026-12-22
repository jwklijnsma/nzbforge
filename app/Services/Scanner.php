<?php

namespace App\Services;

use App\Nntp\Connection;
use App\Nntp\ConnectionException;
use App\Nntp\NntpException;
use App\Nntp\Pool;
use App\Spotnet\Spotnet;
use App\Support\State;
use App\Support\Text;
use App\Support\Time;
use App\Usenet\Overview;
use App\Usenet\Yenc;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/** Usenet header scanner: NNTP -> collections -> releases. */
final class Scanner
{
    public const SKIPPED = 'Skipped: '; // last_error prefix of groups switched off by the filters

    // Group names and LIST patterns go into NNTP commands: only what real group names use
    public const GROUP_NAME = '/^[a-z0-9][a-z0-9.+_-]{0,254}$/D';

    public const GROUP_PATTERN = '/^[A-Za-z0-9.+_*?,!-]{1,255}$/D';

    /** The busy binary groups most indexers start with. Only the ones your provider carries are added. */
    public const POPULAR = [
        'alt.binaries.anime', 'alt.binaries.ath', 'alt.binaries.audiobooks', 'alt.binaries.b4e', 'alt.binaries.bloaf',
        'alt.binaries.blu-ray', 'alt.binaries.bluray', 'alt.binaries.boneless', 'alt.binaries.cd.image',
        'alt.binaries.cores', 'alt.binaries.dc', 'alt.binaries.documentaries', 'alt.binaries.dvd', 'alt.binaries.dvdr',
        'alt.binaries.e-book', 'alt.binaries.e-book.flood', 'alt.binaries.e-book.technical', 'alt.binaries.ebook',
        'alt.binaries.etc', 'alt.binaries.frogs', 'alt.binaries.games', 'alt.binaries.ghosts', 'alt.binaries.hdtv',
        'alt.binaries.hdtv.x264', 'alt.binaries.highspeed', 'alt.binaries.inner-sanctum', 'alt.binaries.misc',
        'alt.binaries.mom', 'alt.binaries.moovee', 'alt.binaries.movies.divx', 'alt.binaries.movies.x264',
        'alt.binaries.movies.xvid', 'alt.binaries.mp3', 'alt.binaries.mp3.audiobooks', 'alt.binaries.multimedia',
        'alt.binaries.multimedia.anime', 'alt.binaries.multimedia.anime.highspeed', 'alt.binaries.multimedia.documentaries',
        'alt.binaries.music.flac', 'alt.binaries.nl', 'alt.binaries.sounds.flac', 'alt.binaries.sounds.lossless',
        'alt.binaries.sounds.mp3', 'alt.binaries.sounds.mp3.complete_cd', 'alt.binaries.teevee', 'alt.binaries.town',
        'alt.binaries.tun', 'alt.binaries.tv', 'alt.binaries.u-4all', 'alt.binaries.usenet-space-cowboys',
        'alt.binaries.warez', 'alt.binaries.welovehelix', 'alt.binaries.x264',
    ];

    private array $cfg;

    public function __construct()
    {
        $this->cfg = config('nzbforge.scanner');
    }

    /** Date of the newest post still on the server (looks at the last few articles), or null. */
    private static function newestDate(Connection $c, int $first, int $last): ?int
    {
        if ($last < $first || $last <= 0) {
            return null;
        }
        try {
            foreach (array_reverse($c->xover(max($first, $last - 20), $last)) as $line) {
                $f = explode("\t", $line);
                if (count($f) > 3 && trim($f[3]) !== '') {
                    return Overview::date($f[3]);
                }
            }
        } catch (NntpException) { // e.g. 423 no articles in that range
        }

        return null;
    }

    /** Posting date of the first article at or after $n that still exists (gaps are common), or null. */
    private static function dateNear(Connection $c, int $n, int $last, int $span = 50): ?int
    {
        while ($n <= $last) {
            try {
                foreach ($c->xover($n, min($last, $n + $span - 1)) as $line) {
                    $f = explode("\t", $line);
                    if (count($f) > 3 && trim($f[3]) !== '') {
                        return Overview::date($f[3]);
                    }
                }
            } catch (NntpException) { // 423: none in this range
            }
            $n += $span;
            $span *= 4;
            if ($span > 50000) {
                return null;
            }
        }

        return null;
    }

    /** First article number posted at or after $since, by binary search (as Spotweb's retriever does). */
    public static function articleAt(Connection $c, int $first, int $last, int $since, int $precision = 1000): int
    {
        if ((self::dateNear($c, $first, $last) ?? $since) >= $since) {
            return $first; // the whole group is newer than that
        }
        [$lo, $hi] = [$first, $last];
        while ($hi - $lo > $precision) {
            $mid = intdiv($lo + $hi, 2);
            $d = self::dateNear($c, $mid, $hi);
            if ($d === null || $d >= $since) {
                $hi = $mid;
            } else {
                $lo = $mid;
            }
        }

        return $lo;
    }

    /** Task for [first, last, newest post date, start article] of a group. */
    private function groupInfo(Pool $pool, string $name, bool $newest, int $position): \App\Nntp\Task
    {
        $cfg = $this->cfg;

        return $pool->submit(function (Connection $c) use ($name, $newest, $position, $cfg) {
            $c->currentGroup = null;
            [$first, $last] = $c->group($name);
            $c->currentGroup = $name;
            if ($position && $cfg['catch_up_days'] && $last - $position > $cfg['catch_up_min']) {
                $since = time() - (int) ($cfg['catch_up_days'] * 86400);
                $d = self::dateNear($c, max($first, $position + 1), $last);

                return $d && $d < $since
                    ? [$first, $last, null, self::articleAt($c, max($first, $position + 1), $last, $since)]
                    : [$first, $last, null, null];
            }
            if (! $newest) {
                return [$first, $last, null, null];
            }
            $date = self::newestDate($c, $first, $last);
            $start = null;
            if ($cfg['initial_days'] && $date && $date >= time() - ($cfg['skip_stale_days'] ?: 36500) * 86400) {
                $start = self::articleAt($c, $first, $last, time() - (int) ($cfg['initial_days'] * 86400));
            }

            return [$first, $last, $date, $start];
        });
    }

    private static function xoverParsed(Pool $pool, string $name, int $a, int $b): \App\Nntp\Task
    {
        return $pool->submit(function (Connection $c) use ($a, $b) {
            $lines = $c->xover($a, $b);

            return [count($lines), Overview::parse($lines)];
        }, $name);
    }

    /** XOVER x-y; when it keeps failing, fetch it again as two halves, down to $min, before giving up. */
    private function fetch(Pool $pool, string $name, int $x, int $y, ?int $min = null): array
    {
        $min ??= max(100, intdiv($this->cfg['batch'], 16));
        try {
            return self::xoverParsed($pool, $name, $x, $y)->result();
        } catch (ConnectionException $e) {
            if ($y - $x + 1 <= $min) {
                throw $e;
            }
            $mid = intdiv($x + $y, 2);
            Log::info("$name: $x-$y failed ({$e->getMessage()}); fetching it in two halves");
            $ranges = [[$x, $mid], [$mid + 1, $y]];
            $tasks = array_map(fn ($r) => self::xoverParsed($pool, $name, $r[0], $r[1]), $ranges);
            $count = 0;
            $parsed = [];
            foreach ($tasks as $i => $task) {
                try {
                    [$n, $p] = $task->result();
                } catch (ConnectionException) {
                    [$n, $p] = $this->fetch($pool, $name, $ranges[$i][0], $ranges[$i][1], $min);
                }
                $count += $n;
                array_push($parsed, ...$p);
            }

            return [$count, $parsed];
        }
    }

    private static function skip(object $g, string $reason): void
    {
        $g->active = false;
        $g->last_error = Text::cut(self::SKIPPED.$reason, 255);
        Log::info("{$g->name}: switched off ($reason)");
    }

    /** Write the scanner's columns of a group (active only when the scanner switched it off). */
    private static function saveGroup(object $g, array $was): void
    {
        $values = [];
        foreach (['last_article', 'server_first', 'server_last', 'scanned_at', 'last_error', 'newest_post', 'headers_seen', 'binaries_seen', 'pulled_to'] as $c) {
            $values[$c] = $g->$c;
        }
        if (! $g->active && $was[$g->id]) {
            $values['active'] = false;
        }
        DB::table('groups')->where('id', $g->id)->update($values);
    }

    /**
     * Pull new headers for $groups (rows), keeping every connection busy across group boundaries: GROUP
     * commands for the next groups and XOVER batches are already running while batches are saved. Batches are
     * saved in order, so a group's last_article only moves forward over saved headers.
     * $done($group, $headers, $error) is called once per group, in order; $tick() after each save.
     */
    public function scanGroups(Pool $pool, array $groups, ?callable $done = null, ?callable $tick = null): int
    {
        $cfg = $this->cfg;
        $groups = array_values($groups);
        $was = [];
        foreach ($groups as $g) {
            $was[$g->id] = (bool) $g->active;
        }
        $jobs = [];
        $inflight = []; // [job index, from, to, task] in submission order
        $cap = max(2, $pool->size * 2);
        $lookahead = max(4, $pool->size);
        $sub = $con = 0;
        $t0 = microtime(true);
        $total = 0;
        $count = count($groups);

        $openJobs = function () use (&$jobs, &$sub, $groups, $count, $lookahead, $pool, $cfg) {
            while (count($jobs) < $count && count($jobs) < $sub + $lookahead) {
                $g = $groups[count($jobs)];
                $jobs[] = (object) ['g' => $g, 'ranges' => null, 'a' => 0, 'last' => 0, 'headers' => 0, 'error' => null,
                    'info' => $this->groupInfo($pool, $g->name, ($cfg['skip_stale_days'] || $cfg['initial_days']) && ! $g->last_article, (int) $g->last_article)];
            }
        };

        $plan = function (object $job) use ($cfg) {
            $g = $job->g;
            $job->ranges = [];
            try {
                [$first, $last, $newest, $start] = $job->info->result();
            } catch (NntpException|ConnectionException $e) {
                $job->error = $e;

                return;
            }
            [$g->server_first, $g->server_last, $g->last_error] = [$first, $last, null];
            if ($newest) {
                $g->newest_post = Time::db($newest);
                if ($cfg['skip_stale_days'] && $newest < time() - $cfg['skip_stale_days'] * 86400) {
                    self::skip($g, 'no new posts since '.gmdate('Y-m-d', $newest)." (SKIP_STALE_DAYS={$cfg['skip_stale_days']})");

                    return; // never pulled, and nothing recent to pull
                }
            }
            if ($last < $first || $last === 0) {
                return; // empty group
            }
            if ($g->last_article > $last) { // provider reset numbering
                $g->last_article = 0;
            }
            if ($g->last_article && $start && $start > $g->last_article + 1) {
                Log::info(sprintf('%s: %d headers behind; catching up to %.0f days ago (CATCH_UP_DAYS), at article %d',
                    $g->name, $last - $g->last_article, $cfg['catch_up_days'], $start));
                $g->last_article = $start - 1;
            }
            $job->a = $g->last_article ? $g->last_article + 1 : max($first, $last - $cfg['initial_articles'], $start ?? $first);
            $job->last = $last;
            for ($x = $job->a; $x <= $last; $x += $cfg['batch']) {
                $job->ranges[] = [$x, min($x + $cfg['batch'] - 1, $last)];
            }
        };

        $show = function (int $i) use (&$jobs, $count) {
            $job = $jobs[$i];
            Status::scanner(['state' => 'scanning', 'group' => $job->g->name, 'group_index' => $i + 1, 'group_count' => $count,
                'article_from' => $job->a, 'article_to' => $job->last, 'article' => max($job->a - 1, (int) $job->g->last_article)]);
        };

        $finish = function (int $i) use (&$jobs, $was, $done) {
            $job = $jobs[$i];
            if ($job->error === null) {
                $job->g->scanned_at = Time::db();
            }
            self::saveGroup($job->g, $was);
            if ($done) {
                $done($job->g, $job->headers, $job->error);
            }
        };

        try {
            while (true) {
                $openJobs();
                while (count($inflight) < $cap && $sub < $count) { // fill the pipeline
                    $job = $jobs[$sub];
                    if ($job->ranges === null) {
                        $plan($job);
                    }
                    if ($job->ranges && $job->error === null) {
                        [$x, $y] = array_shift($job->ranges);
                        $inflight[] = [$sub, $x, $y, self::xoverParsed($pool, $job->g->name, $x, $y)];
                    } else {
                        $sub++;
                        $openJobs();
                    }
                }
                if (! $inflight) {
                    while ($con < $sub) {
                        $show($con);
                        $finish($con++);
                    }
                    if ($sub >= $count) {
                        break;
                    }

                    continue;
                }
                [$i, $x, $y, $task] = array_shift($inflight);
                while ($con < $i) { // every batch of the groups before this one is saved
                    $finish($con++);
                }
                $job = $jobs[$i];
                if ($job->error !== null) {
                    $task->cancel();

                    continue;
                }
                $show($i);
                try {
                    try {
                        [$n, $parsed] = $task->result();
                    } catch (ConnectionException) {
                        [$n, $parsed] = $this->fetch($pool, $job->g->name, $x, $y);
                    }
                } catch (NntpException|ConnectionException $e) {
                    $job->error = $e;
                    $job->ranges = [];

                    continue; // later batches are dropped; the next pass starts again at last_article + 1
                }
                $g = $job->g;
                $job->headers += $n;
                $total += $n;
                $g->last_article = $y;
                if ($parsed) {
                    $newest = Time::db(max(array_column($parsed, 'when')));
                    if ($g->pulled_to === null || $newest > $g->pulled_to) {
                        $g->pulled_to = $newest;
                    }
                }
                $g->headers_seen = (int) $g->headers_seen + $n;
                $g->binaries_seen = (int) $g->binaries_seen + count($parsed);
                if ($cfg['skip_junk_after'] && $g->headers_seen >= $cfg['skip_junk_after']
                    && $g->binaries_seen < $cfg['skip_junk_ratio'] * $g->headers_seen) {
                    self::skip($g, number_format($g->binaries_seen).' binary posts in '.number_format($g->headers_seen)." headers (SKIP_JUNK_RATIO={$cfg['skip_junk_ratio']})");
                    $job->ranges = []; // its batches still in flight are saved; nothing new is asked
                }
                DB::transaction(function () use ($g, $parsed, $was) { // headers and the new position in one transaction
                    Collections::ingest($g->id, $parsed);
                    self::saveGroup($g, $was);
                });
                $rate = $total / max(0.001, microtime(true) - $t0);
                Status::scanner(['article' => $y, 'headers' => $total, 'rate' => (int) round($rate)]);
                Log::info(sprintf('%s: %d/%d (%.0f headers/s)', $g->name, $y, $job->last, $rate));
                if ($tick) {
                    $tick();
                }
            }
        } finally {
            foreach ($inflight as $f) {
                $f[3]->cancel();
            }
            foreach (array_slice($jobs, $sub) as $job) {
                $job->info->cancel();
            }
        }

        return $total;
    }

    /** Download the first segment of each release's .nfo and store it as text. */
    public function fetchNfos(Pool $pool, ?int $limit = null): int
    {
        $limit ??= $this->cfg['nfo_per_pass'];
        $todo = $checked = [];
        foreach (DB::table('releases')->whereNull('nfo_at')->orderByDesc('posted')->limit($limit * 5)->get(['id', 'files_data']) as $r) {
            if (count($todo) >= $limit) {
                break;
            }
            $checked[] = $r->id;
            foreach (json_decode($r->files_data, true) as $fd) {
                if (str_ends_with(strtolower($fd['name']), '.nfo') && $fd['parts']) {
                    $todo[$r->id] = $pool->submit(fn (Connection $c) => $c->body($fd['parts'][0][1]));
                    break;
                }
            }
        }
        $done = 0;
        $failed = $texts = [];
        foreach ($todo as $id => $task) {
            try {
                $lines = $task->result();
            } catch (\Throwable $e) {
                Log::warning("NFO fetch failed: {$e->getMessage()}");
                $failed[] = $id; // try again next time

                continue;
            }
            $data = $lines ? str_replace("\0", '', substr(Yenc::decode($lines), 0, 20000)) : '';
            if ($data !== '') {
                $texts[$id] = mb_check_encoding($data, 'UTF-8') ? $data : mb_convert_encoding($data, 'UTF-8', 'CP437');
                $done++;
            }
        }
        DB::transaction(function () use ($checked, $failed, $texts) {
            foreach (array_chunk(array_diff($checked, $failed), 500) as $ids) {
                DB::table('releases')->whereIn('id', $ids)->update(['nfo_at' => Time::db()]);
            }
            foreach ($texts as $id => $nfo) {
                DB::table('releases')->where('id', $id)->update(['nfo' => $nfo]);
            }
        });
        Log::info("nfo: fetched $done");

        return $done;
    }

    /** Add every group on the provider matching $pattern. "popular": the POPULAR list. Returns [added, matched]. */
    public static function importGroups(Connection $nntp, string $pattern = 'alt.binaries.*', int $minArticles = 1, bool $only = false, ?callable $progress = null): array
    {
        $popular = $pattern === 'popular';
        $have = DB::table('groups')->pluck('name')->flip()->all();
        $keep = [];
        $added = $matched = 0;
        $new = [];
        foreach ($nntp->listActive($popular ? 'alt.binaries.*' : $pattern) as [$name, $first, $last, $flag]) {
            if ($popular && ! in_array($name, self::POPULAR, true)) {
                continue;
            }
            if (str_starts_with($flag, '=') || str_starts_with($flag, 'x') || $last - $first + 1 < $minArticles) {
                continue; // aliases, removed groups, (almost) empty groups
            }
            $matched++;
            $keep[$name] = true;
            if (! isset($have[$name])) {
                $new[] = ['name' => Text::cut($name, 255), 'server_first' => $first, 'server_last' => $last, 'last_article' => 0, 'active' => true];
                $have[$name] = true;
                $added++;
            }
            if ($progress && $matched % 500 === 0) {
                $progress($matched, $added);
            }
        }
        DB::transaction(function () use ($new, $only, $keep) {
            foreach (array_chunk($new, 500) as $rows) {
                DB::table('groups')->insert($rows);
            }
            if ($only && $keep) {
                foreach (DB::table('groups')->get(['id', 'name', 'active', 'last_error']) as $g) {
                    $on = isset($keep[$g->name]);
                    if ($on && ! $g->active && str_starts_with((string) $g->last_error, self::SKIPPED)) {
                        continue; // switched off as dead/junk: leave it off
                    }
                    DB::table('groups')->where('id', $g->id)->update(['active' => $on]);
                }
            }
        });

        return [$added, $matched];
    }

    /** Turn finished collections into releases and fetch NFOs. */
    private function postprocess(Pool $pool, array &$summary): void
    {
        Status::scanner(['state' => 'building releases', 'group' => null]);
        $summary['releases'] += Collections::finalize();
        Releases::tagPending();
        Status::scanner(['state' => 'fetching NFOs']);
        $this->fetchNfos($pool);
    }

    /**
     * One pass over all active groups (or just the names in $only), then build/enrich releases. During long
     * passes releases are also built every POSTPROCESS_EVERY seconds. Metadata is looked up meanwhile by the
     * separate nzbforge:enrich process.
     */
    public function pass(?array $only = null): bool
    {
        if (! State::acquire('pass')) {
            return false; // a pass is already running; it picks up the queued request
        }
        $t0 = time();
        $summary = ['groups' => 0, 'headers' => 0, 'releases' => 0, 'errors' => [], 'only' => $only ?: null];
        Status::scanner(['state' => 'connecting', 'started' => Time::isoNow(), 'headers' => 0, 'group' => null, 'group_index' => 0,
            'group_count' => 0, 'article' => 0, 'article_from' => 0, 'article_to' => 0, 'next_run' => null, 'rate' => 0,
            'connections' => config('nzbforge.nntp.connections')]);
        $pool = new Pool;
        try {
            $pool->connect();
            Status::scanner(['compressed' => $pool->compressed]);
            $q = DB::table('groups')->orderBy('name');
            $only ? $q->whereIn('name', $only) : $q->where('active', true);
            $groups = ($only || $this->cfg['binaries']) ? $q->get()->all() : []; // BINARIES=0: Spotnet only
            $lastPost = microtime(true);
            $netFails = 0;

            $done = function (object $g, int $headers, ?\Throwable $err) use (&$summary, &$netFails, $pool) {
                if ($err === null) {
                    $summary['headers'] += $headers;
                    $summary['groups']++;
                    $netFails = 0;
                } else { // this group only; keep going
                    $msg = $err->getMessage();
                    DB::table('groups')->where('id', $g->id)->update(['last_error' => Text::cut($msg, 255)]);
                    $summary['errors'][] = "{$g->name}: $msg";
                    Log::warning("{$g->name}: skipped ($msg)");
                    if ($err instanceof ConnectionException && ++$netFails >= 3) {
                        throw $err; // every retry on fresh connections failed: server is down
                    }
                }
                Status::scanner(['connections' => $pool->connections(), 'compressed' => $pool->compressed && $pool->compress]);
                Status::done($g->name);
            };
            $tick = function () use (&$lastPost, &$summary, $pool) {
                if (microtime(true) - $lastPost > $this->cfg['postprocess_every']) {
                    $this->postprocess($pool, $summary);
                    $lastPost = microtime(true);
                }
            };

            $this->scanGroups($pool, $groups, $done, $tick);
            $spotnet = app(Spotnet::class);
            if (! $only && $spotnet->enabled()) {
                $spotnet->pull($pool, $summary);
            }
            $this->postprocess($pool, $summary);
            $pool->close();
            Status::scanner(['state' => 'looking up metadata', 'group' => null]);
            app(Enricher::class)->run();
        } catch (\Throwable $e) {
            $summary['errors'][] = $e->getMessage();
            throw $e;
        } finally {
            $pool->close();
            $summary['finished'] = Time::isoNow();
            $summary['seconds'] = time() - $t0;
            $summary['errors'] = array_slice($summary['errors'], 0, 200);
            Status::scanner(['state' => 'idle', 'group' => null, 'last_pass' => $summary]);
            State::release('pass');
        }

        return true;
    }

    private function runRequested(): void
    {
        $only = Status::requested();
        try {
            $this->pass($only ?: null);
        } catch (\Throwable $e) {
            Log::error("scan pass failed: {$e->getMessage()}");
        }
    }

    /** One pass now (a "pull now" while the loop is off, or the CLI). */
    public function once(): void
    {
        $this->runRequested();
        Status::clearWake();
    }

    /** The scan loop: a pass every SCAN_INTERVAL seconds, or at once on "pull now". */
    public function loop(): void
    {
        if (! State::acquire('scanner')) {
            Log::warning('a scanner is already running');

            return;
        }
        $interval = $this->cfg['interval'];
        Log::info("scanner started (every {$interval}s)");
        while (true) {
            Status::clearWake();
            $this->runRequested();
            DB::disconnect();
            if (Status::requested()) {
                sleep(1); // never spin on a request that keeps failing

                continue;
            }
            $next = time() + $interval;
            Status::scanner(['state' => 'waiting', 'next_run' => gmdate('Y-m-d\TH:i:s\Z', $next)]);
            while (time() < $next && ! (State::read('requested')['wake'] ?? false)) {
                sleep(1);
            }
        }
    }
}
