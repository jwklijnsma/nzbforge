<?php

namespace App\Http\Controllers;

use App\Services\Cleanup;
use App\Services\Downloader;
use App\Services\Nzb;
use App\Services\Releases;
use App\Services\Scanner;
use App\Services\Search;
use App\Services\Status;
use App\Spotnet\Spotnet;
use App\Support\Errors;
use App\Support\Jobs;
use App\Support\State;
use App\Support\Time;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\DB;

/** The JSON API under /web (X-Api-Key), unchanged from the Python version. */
class ApiController
{
    public function me(Request $request)
    {
        $user = $request->attributes->get('user');

        return ['username' => $user->username, 'is_admin' => (bool) $user->is_admin, 'downloader' => Downloader::name()];
    }

    public function search(Request $request)
    {
        $p = array_filter($request->query(), 'is_string');
        $query = Search::query(array_intersect_key($p, array_flip(['q', 'cat', 'maxage', 'resolution', 'source', 'lang'])));
        [$total, $more] = Search::count($query);
        $rows = Search::sorted($query, $p['sort'] ?? 'date', $p['order'] ?? 'desc')
            ->limit(max(1, min(200, (int) ($p['limit'] ?? 50))))->offset(max(0, min(1000000000, (int) ($p['offset'] ?? 0))))
            ->get(Search::SUMMARY);

        return ['total' => $total, 'more' => $more, 'items' => $rows->map(fn ($r) => Search::summary((array) $r))->all()];
    }

    public function categories()
    {
        return self::tree();
    }

    /** Category tree with counts for the sidebar. */
    public static function tree(): array
    {
        $counts = Search::categoryCounts();
        $tree = [];
        foreach (Search::CATS as $pid => [$name, $subs]) {
            $n = 0;
            foreach ($counts as $c => $v) {
                $n += $c >= $pid && $c < $pid + 1000 ? $v : 0;
            }
            $s = [];
            foreach ($subs as $sid => $sn) {
                $s[] = ['id' => $sid, 'name' => $sn, 'count' => $counts[$sid] ?? 0];
            }
            $tree[] = ['id' => $pid, 'name' => $name, 'count' => $n, 'subs' => $s];
        }

        return ['total' => array_sum($counts), 'categories' => $tree];
    }

    private static function release(string $guid): array
    {
        return Releases::find($guid) ?? abort(404, 'No such release');
    }

    public function show(string $guid)
    {
        return Search::detail(self::release($guid));
    }

    /** Fetch a spot's NZB if needed and hand the release to NZBGet / SABnzbd. */
    public static function sendRelease(array $rel): void
    {
        $rel = app(Spotnet::class)->ensureNzb($rel);
        Downloader::send(Nzb::build($rel), $rel['name'], (int) $rel['category']);
        DB::table('releases')->where('id', $rel['id'])->increment('grabs');
    }

    public function send(string $guid)
    {
        $rel = self::release($guid);
        try {
            self::sendRelease($rel);
        } catch (\Throwable $e) {
            abort(502, Errors::public($e, 'the downloader request failed'));
        }

        return ['ok' => true, 'downloader' => Downloader::name()];
    }

    public function stats()
    {
        return ['releases' => DB::table('releases')->count(), 'groups' => DB::table('groups')->count(),
            'newest' => Time::iso(DB::table('releases')->max('posted'))];
    }

    // ---------- groups ----------
    public static function group(object $g): array
    {
        $backlog = null;
        if ($g->server_last) {
            $start = $g->last_article ?: max((int) $g->server_first, $g->server_last - config('nzbforge.scanner.initial_articles'));
            $backlog = max(0, $g->server_last - $start);
        }

        return ['name' => $g->name, 'active' => (bool) $g->active, 'last_article' => (int) $g->last_article,
            'server_first' => $g->server_first, 'server_last' => $g->server_last, 'backlog' => $backlog,
            'scanned_at' => Time::iso($g->scanned_at), 'error' => $g->last_error];
    }

    public function groups()
    {
        return DB::table('groups')->orderBy('name')->get()->map(fn ($g) => self::group($g))->all();
    }

    public static function addGroup(string $name): void
    {
        $name = strtolower(trim($name));
        abort_unless(preg_match(Scanner::GROUP_NAME, $name) === 1, 400, 'Not a valid group name (letters, digits and . + _ - only)');
        abort_if(DB::table('groups')->where('name', $name)->exists(), 400, 'Group is empty or already added');
        DB::table('groups')->insert(['name' => $name, 'last_article' => 0, 'active' => true]);
    }

    public function storeGroup(Request $request)
    {
        $name = $request->input('name');
        abort_unless(is_string($name) && strlen($name) <= 255, 422, 'name is required');
        self::addGroup($name);

        return ['ok' => true];
    }

    private static function findGroup(string $name): object
    {
        return DB::table('groups')->where('name', $name)->first() ?? abort(404, 'No such group');
    }

    public static function setActive(string $name, bool $active): array
    {
        $g = self::findGroup($name);
        $values = ['active' => $active];
        if ($active && ! $g->active) { // switched on by hand: forget why it was switched off
            $values += ['headers_seen' => null, 'binaries_seen' => null];
            if (str_starts_with((string) $g->last_error, Scanner::SKIPPED)) {
                $values['last_error'] = null;
            }
        }
        DB::table('groups')->where('id', $g->id)->update($values);

        return self::group(self::findGroup($name));
    }

    public function updateGroup(Request $request, string $name)
    {
        $active = $request->input('active');
        abort_unless(is_bool($active), 422, 'active must be true or false');

        return self::setActive($name, $active);
    }

    public static function removeGroup(string $name): void
    {
        $g = self::findGroup($name);
        DB::transaction(function () use ($g) {
            DB::table('collection_chunks')->whereIn('collection_id', DB::table('collections')->select('id')->where('group_id', $g->id))->delete();
            DB::table('collections')->where('group_id', $g->id)->delete();
            DB::table('groups')->where('id', $g->id)->delete();
        });
    }

    public function destroyGroup(string $name)
    {
        self::removeGroup($name);

        return ['ok' => true];
    }

    // ---------- jobs ----------
    public static function startImport(string $pattern, int $minArticles, bool $only): void
    {
        abort_if(config('nzbforge.nntp.host') === '', 400, 'NNTP_HOST is not set');
        $pattern = trim($pattern) ?: '*';
        abort_unless(preg_match(Scanner::GROUP_PATTERN, $pattern) === 1, 400, 'Not a valid group pattern');
        abort_if(Status::get()['import']['state'] === 'running', 409, 'An import is already running');
        Status::import(['state' => 'running', 'pattern' => $pattern, 'matched' => 0, 'added' => 0, 'error' => null,
            'started' => Time::isoNow(), 'finished' => null]);
        State::spawn(array_merge(['nzbforge:import-groups', $pattern, '--min-articles='.max(0, $minArticles)], $only ? ['--only'] : []));
    }

    public function import(Request $request)
    {
        self::startImport((string) $request->input('pattern', 'alt.binaries.*'), (int) $request->input('min_articles', 1), (bool) $request->input('only', false));

        return response()->json(Status::get()['import'], 202);
    }

    public static function startPull(array $names): void
    {
        abort_if(config('nzbforge.nntp.host') === '', 400, 'NNTP_HOST is not set');
        $names = array_values(array_filter(array_map(fn ($n) => strtolower(trim((string) $n)), $names)));
        if ($names) {
            $missing = array_diff($names, DB::table('groups')->whereIn('name', $names)->pluck('name')->all());
            abort_if((bool) $missing, 404, 'Unknown group: '.implode(', ', $missing));
        }
        Status::requestPull($names ?: null);
    }

    public function pull(Request $request)
    {
        $groups = $request->input('groups', []);
        abort_unless(is_array($groups) && count($groups) <= 5000, 422, 'groups must be a list');
        self::startPull($groups);

        return response()->json(Status::get()['scanner'], 202);
    }

    public function spotnet(Spotnet $spotnet)
    {
        return $spotnet->status();
    }

    public function jobs()
    {
        return Status::get();
    }

    // ---------- maintenance ----------
    private static function maintain(string $name, array $command): array
    {
        $running = Jobs::status()['running'];
        abort_if($running !== null, 409, "$running is still running");
        State::spawn($command);

        return ['started' => $name];
    }

    public function reindex(Request $request)
    {
        $since = (string) $request->query('since', '');
        abort_if($since !== '' && ! preg_match('/^\d{4}-\d{2}-\d{2}/', $since), 400, 'since must be a date like 2026-01-31');
        $category = (int) $request->query('category', 0);

        return self::maintain('reindex', array_merge(['nzbforge:reindex'], $since !== '' ? ["--since=$since"] : [], $category ? ["--category=$category"] : []));
    }

    public function cleanup()
    {
        return self::maintain('cleanup', ['nzbforge:cleanup']);
    }

    public function maintenance()
    {
        return Jobs::status() + Cleanup::stats();
    }
}
