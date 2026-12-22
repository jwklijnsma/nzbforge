<?php

namespace App\Support;

/** How the web interface writes sizes, times and tags. */
final class Format
{
    public const CATS = [1000 => ['Console', 'c-games'], 2000 => ['Movie', 'c-image'], 3000 => ['Audio', 'c-sound'],
        4000 => ['PC', 'c-apps'], 5000 => ['TV', 'c-image'], 6000 => ['XXX', 'c-xxx'], 7000 => ['Other', 'c-other']];

    public static function cat(int $id): array
    {
        return self::CATS[$id - $id % 1000] ?? self::CATS[7000];
    }

    public static function size(int|float $bytes): string
    {
        $units = ['B', 'KB', 'MB', 'GB', 'TB'];
        for ($i = 0; $bytes >= 1024 && $i < 4; $i++) {
            $bytes /= 1024;
        }

        return number_format($bytes, $i > 2 ? 2 : ($i ? 1 : 0), '.', '').' '.$units[$i];
    }

    private static function local(string $iso): \DateTimeImmutable
    {
        $tz = in_array($z = config('nzbforge.display_timezone'), timezone_identifiers_list(), true) ? $z : 'UTC';

        return (new \DateTimeImmutable($iso))->setTimezone(new \DateTimeZone($tz));
    }

    public static function date(string $iso): string
    {
        $d = self::local($iso);
        $now = self::local('now');
        $days = (int) $d->setTime(0, 0)->diff($now->setTime(0, 0))->format('%r%a');

        return match (true) {
            $days === 0 => 'Today '.$d->format('H:i'),
            $days === 1 => 'Yesterday '.$d->format('H:i'),
            default => $d->format($days > 300 ? 'd M Y' : 'd M'),
        };
    }

    public static function full(string $iso): string
    {
        return self::local($iso)->format('d M Y H:i');
    }

    public static function ago(?string $iso): string
    {
        if (! $iso) {
            return 'never';
        }
        $s = max(0, time() - strtotime($iso));

        return match (true) {
            $s < 60 => 'just now',
            $s < 3600 => round($s / 60).' min ago',
            $s < 86400 => round($s / 3600).' h ago',
            default => round($s / 86400).' d ago',
        };
    }

    public static function episode(array $r): string
    {
        if ($r['season'] === null) {
            return '';
        }

        return sprintf(' S%02d', $r['season']).($r['episode'] === null ? '' : sprintf('E%02d', $r['episode']));
    }

    public static function title(array $r): string
    {
        $movie = $r['category'] >= 2000 && $r['category'] < 3000;

        return ($r['title'] ?: $r['name']).self::episode($r).($r['year'] && $movie ? " ({$r['year']})" : '');
    }

    /** [[label, css class]] */
    public static function tags(array $r): array
    {
        $tags = [];
        if ($r['resolution']) {
            $tags[] = [$r['resolution'], ['2160p' => 't-uhd', '1080p' => 't-hd', '720p' => 't-hd'][$r['resolution']] ?? ''];
        }
        foreach ($r['hdr'] ? explode(', ', $r['hdr']) : [] as $h) {
            $tags[] = [$h === 'Dolby Vision' ? 'DV' : $h, 't-hdr'];
        }
        foreach (['source', 'video_codec', 'audio'] as $f) {
            if ($r[$f]) {
                $tags[] = [$r[$f], ''];
            }
        }
        if (str_contains((string) $r['languages'], 'Dutch')) {
            $tags[] = ['NL', 't-nl'];
        }
        if (str_contains((string) $r['subtitles'], 'Dutch')) {
            $tags[] = ['NL subs', 't-nl'];
        }
        foreach ($r['edition'] ? explode(', ', $r['edition']) : [] as $e) {
            $tags[] = [$e, 't-ed'];
        }

        return $tags;
    }

    /** [fraction of the current group, fraction of all groups] */
    public static function progress(array $sc): array
    {
        $span = $sc['article_to'] - $sc['article_from'] + 1;
        $in = $span > 0 && $sc['article'] ? max(0, min(1, ($sc['article'] - $sc['article_from'] + 1) / $span)) : 0;

        return [$in, $sc['group_count'] ? ($sc['group_index'] - 1 + $in) / $sc['group_count'] : 0];
    }

    /** Links and images come from Usenet posters and metadata sites: only plain http(s). */
    public static function url(?string $u): ?string
    {
        $u = trim((string) $u);

        return preg_match('#^https?://#i', $u) ? $u : null;
    }
}
