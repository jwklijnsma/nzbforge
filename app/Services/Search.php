<?php

namespace App\Services;

use App\Support\Time;
use App\Usenet\Parser;
use Illuminate\Database\Query\Builder;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;

/** Query filtering shared by the Newznab API, the JSON API and the web interface. */
final class Search
{
    public const CATS = [
        1000 => ['Console', []],
        2000 => ['Movies', [2030 => 'SD', 2040 => 'HD', 2045 => 'UHD']],
        3000 => ['Audio', [3010 => 'MP3', 3030 => 'Audiobook', 3040 => 'Lossless']],
        4000 => ['PC', [4030 => 'Mac', 4050 => 'Games']],
        5000 => ['TV', [5030 => 'SD', 5040 => 'HD', 5045 => 'UHD']],
        6000 => ['XXX', []],
        7000 => ['Other', [7020 => 'Ebook']],
    ];

    public const COUNT_CAP = 10000;

    private const MAX_QUERY = 200;

    private const MAX_TERMS = 12;

    public const SORTS = ['date' => 'posted', 'size' => 'size', 'title' => 'searchname', 'rating' => 'rating', 'grabs' => 'grabs'];

    public static function catName(int $id): string
    {
        $parent = $id - $id % 1000;
        [$name, $subs] = self::CATS[$parent] ?? ['Other', []];

        return $id === $parent ? $name : "$name > ".($subs[$id] ?? $id);
    }

    /** Counting millions of releases takes about a second: cached for a minute. */
    public static function categoryCounts(): array
    {
        return Cache::remember('categories', 60, fn () => DB::table('releases')->selectRaw('category, count(*) AS n')
            ->groupBy('category')->pluck('n', 'category')->map(fn ($n) => (int) $n)->all());
    }

    /** Match by id; releases not enriched yet still match if they share a parsed title with one that is. */
    private static function byId(Builder $q, string $col, int|string $value): void
    {
        $known = DB::table('releases')->where($col, $value)->whereNotNull('title')->value('title');
        $q->where(function ($q) use ($col, $value, $known) {
            $q->where($col, $value);
            if ($known) {
                $q->orWhere(fn ($q) => $q->whereNull($col)->where('searchname', 'like', Parser::searchName($known).'%'));
            }
        });
    }

    /** A releases query filtered by the parameters q, cat, season, ep, maxage, tvdbid, imdbid, tmdbid, resolution, source, lang. */
    public static function query(array $p): Builder
    {
        $query = DB::table('releases');
        $str = fn (string $k) => is_scalar($p[$k] ?? null) ? (string) $p[$k] : '';
        $digits = fn (string $k) => ctype_digit($str($k)) && strlen($str($k)) < 10;
        foreach (['tvdbid', 'tmdbid'] as $col) {
            if ($digits($col)) {
                self::byId($query, $col, (int) $str($col));
            }
        }
        if ($imdb = preg_replace('/\D/', '', $str('imdbid'))) {
            self::byId($query, 'imdbid', 'tt'.str_pad($imdb, 7, '0', STR_PAD_LEFT));
        }
        $q = mb_substr(\App\Support\Text::utf8($str('q')), 0, self::MAX_QUERY);
        if (trim($q) !== '') {
            if (SearchIndex::ready() && ($match = SearchIndex::matchQuery($q)) !== '') {
                // word index: milliseconds, not a full scan
                $query->whereRaw('id IN (SELECT rowid FROM releases_fts WHERE releases_fts MATCH ?)', [$match]);
            } else {
                $terms = preg_split('/\s+/u', str_replace(['%', '_'], ' ', mb_strtolower($q)), -1, PREG_SPLIT_NO_EMPTY);
                foreach (array_slice($terms, 0, self::MAX_TERMS) as $term) {
                    $query->where('searchname', 'like', "%$term%");
                }
            }
        }
        $ids = [];
        foreach (explode(',', $str('cat')) as $c) {
            if (ctype_digit(trim($c))) {
                $ids[] = (int) trim($c);
            }
        }
        if ($ids) {
            // A category holding a big share of all releases is better read in date order than through the
            // category index followed by a sort: "category + 0" tells the database not to use that index.
            $counts = self::categoryCounts();
            $share = 0;
            foreach ($counts as $c => $n) {
                foreach ($ids as $i) {
                    if ($i % 1000 === 0 ? ($c >= $i && $c < $i + 1000) : $c === $i) {
                        $share += $n;
                        break;
                    }
                }
            }
            $col = DB::raw($share > 0.2 * max(1, array_sum($counts)) ? 'category + 0' : 'category');
            $query->where(function ($w) use ($ids, $col) {
                foreach ($ids as $c) {
                    $c % 1000 === 0
                        ? $w->orWhereRaw($col->getValue(DB::getQueryGrammar()).' BETWEEN ? AND ?', [$c, $c + 999])
                        : $w->orWhereRaw($col->getValue(DB::getQueryGrammar()).' = ?', [$c]);
                }
            });
        }
        if ($digits('season')) {
            $query->where('season', (int) $str('season'));
        }
        if ($digits('ep')) {
            $query->where('episode', (int) $str('ep'));
        }
        if ($digits('maxage')) {
            $query->where('posted', '>=', Time::db(time() - min((int) $str('maxage'), 36500) * 86400));
        }
        foreach (['resolution', 'source'] as $col) {
            if ($str($col) !== '') {
                $query->whereIn($col, explode(',', $str($col)));
            }
        }
        if ($str('lang') === 'dutch') { // spoken Dutch or Dutch subtitles
            $query->where(fn ($w) => $w->where('languages', 'like', '%Dutch%')->orWhere('subtitles', 'like', '%Dutch%'));
        } elseif ($str('lang') === 'nlsubs') {
            $query->where('subtitles', 'like', '%Dutch%');
        }

        return $query;
    }

    /** [matches, more]: exact up to COUNT_CAP. No filters: the cached total. */
    public static function count(Builder $query): array
    {
        if (! $query->wheres) {
            return [array_sum(self::categoryCounts()), false];
        }
        $n = DB::query()->fromSub((clone $query)->select('id')->limit(self::COUNT_CAP + 1), 't')->count();

        return [min($n, self::COUNT_CAP), $n > self::COUNT_CAP];
    }

    public static function sorted(Builder $query, string $sort, string $order): Builder
    {
        $col = self::SORTS[$sort] ?? 'posted';
        $dir = $order === 'asc' ? 'asc' : 'desc';
        // only rating can be empty; NULLS LAST on the others stops SQLite using their index
        $col === 'rating' ? $query->orderByRaw("rating $dir NULLS LAST") : $query->orderBy($col, $dir);

        return $col === 'posted' ? $query : $query->orderByDesc('posted');
    }

    public const SUMMARY = ['guid', 'name', 'category', 'size', 'posted', 'grabs', 'files', 'group_name', 'poster', 'title',
        'meta_title', 'year', 'poster_url', 'rating', 'season', 'episode', 'resolution', 'source', 'video_codec', 'hdr',
        'audio', 'languages', 'subtitles', 'edition', 'release_group', 'genres', 'spot_msgid', 'spot_comments', 'spot_rating',
        'spot_reports', 'spot_tag'];

    /** A release as the JSON API and the web interface show it. */
    public static function summary(array $r): array
    {
        $out = [
            'guid' => $r['guid'], 'name' => $r['name'], 'category' => (int) $r['category'], 'category_name' => self::catName((int) $r['category']),
            'size' => (int) $r['size'], 'posted' => Time::iso($r['posted']), 'grabs' => (int) $r['grabs'], 'files' => (int) $r['files'],
            'group' => $r['group_name'], 'poster' => $r['poster'], 'title' => $r['meta_title'] ?: $r['title'], 'year' => $r['year'],
            'poster_url' => $r['poster_url'], 'rating' => $r['rating'], 'season' => $r['season'], 'episode' => $r['episode'],
        ];
        foreach (['resolution', 'source', 'video_codec', 'hdr', 'audio', 'languages', 'subtitles', 'edition', 'release_group', 'genres'] as $f) {
            $out[$f] = $r[$f];
        }

        return $out + ['spot' => (bool) $r['spot_msgid'], 'spot_comments' => $r['spot_comments'], 'spot_rating' => $r['spot_rating'],
            'spot_reports' => $r['spot_reports'], 'spot_tag' => $r['spot_tag']];
    }

    /** Everything about one release, with its comments and file list. */
    public static function detail(array $r): array
    {
        $comments = $r['spot_msgid'] ? DB::table('spot_comments')->where('spot_msgid', $r['spot_msgid'])->where('verified', true)
            ->orderBy('posted')->limit(200)->get() : collect();

        return array_merge(self::summary($r), [
            'title' => $r['meta_title'] ?: $r['title'] ?: $r['name'],
            'overview' => $r['overview'], 'imdbid' => $r['imdbid'], 'tvdbid' => $r['tvdbid'], 'tmdbid' => $r['tmdbid'], 'nfo' => $r['nfo'],
            'website' => $r['website'], 'spot_description' => $r['spot_description'], 'spotter_id' => $r['spotter_id'],
            'spot_msgid' => $r['spot_msgid'],
            'comments' => $comments->map(fn ($c) => ['poster' => $c->poster, 'posted' => Time::iso($c->posted), 'rating' => $c->rating ?: null,
                'body' => $c->body, 'spotter_id' => $c->spotter_id])->all(),
            'file_list' => array_map(fn ($f) => ['name' => $f['name'], 'parts' => count($f['parts']), 'total' => $f['total'],
                'size' => array_sum(array_column($f['parts'], 2))], $r['files_data']),
        ]);
    }
}
