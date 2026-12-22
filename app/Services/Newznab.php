<?php

namespace App\Services;

use App\Support\Text;
use App\Support\Time;

/** Newznab API XML: caps, errors, RSS results. */
final class Newznab
{
    private const TITLE = 'nzbforge';

    private const XML = '<?xml version="1.0" encoding="UTF-8"?>'."\n";

    public static function error(int $code, string $description): string
    {
        return self::XML."<error code=\"$code\" description=\"".Text::xml($description).'"/>';
    }

    public static function caps(string $base): string
    {
        $cats = '';
        foreach (Search::CATS as $pid => [$name, $subs]) {
            $cats .= "<category id=\"$pid\" name=\"$name\">";
            foreach ($subs as $sid => $sub) {
                $cats .= "<subcat id=\"$sid\" name=\"$sub\"/>";
            }
            $cats .= '</category>';
        }

        return self::XML.'<caps><server version="0.1" title="'.self::TITLE.'" strapline="" email="" url="'.Text::xml($base).'"/>'
            .'<limits max="100" default="50"/><registration available="no" open="no"/><searching>'
            .'<search available="yes" supportedParams="q"/>'
            .'<tv-search available="yes" supportedParams="q,tvdbid,imdbid,season,ep"/>'
            .'<movie-search available="yes" supportedParams="q,imdbid,tmdbid"/>'
            ."</searching><categories>$cats</categories></caps>";
    }

    private static function item(array $r, string $base, string $apikey): string
    {
        $link = "$base/api?t=get&id={$r['guid']}&apikey=$apikey";
        $pub = gmdate('D, d M Y H:i:s +0000', Time::ts($r['posted']));
        $cat = (int) $r['category'];
        $parent = $cat - $cat % 1000;
        $attrs = [['category', $parent]];
        if ($cat !== $parent) {
            $attrs[] = ['category', $cat];
        }
        array_push($attrs, ['size', $r['size']], ['guid', $r['guid']], ['files', $r['files']], ['grabs', $r['grabs']],
            ['poster', $r['poster']], ['group', $r['group_name']], ['usenetdate', $pub]);
        if ($r['season'] !== null) {
            $attrs[] = ['season', sprintf('S%02d', $r['season'])];
        }
        if ($r['episode'] !== null) {
            $attrs[] = ['episode', sprintf('E%02d', $r['episode'])];
        }
        if ($r['imdbid']) {
            $attrs[] = ['imdb', substr($r['imdbid'], 2)];
        }
        foreach (['tvdbid' => 'tvdbid', 'tmdbid' => 'tmdbid', 'coverurl' => 'poster_url', 'rating' => 'rating', 'year' => 'year'] as $name => $col) {
            if ($r[$col]) {
                $attrs[] = [$name, $r[$col]];
            }
        }
        $xml = implode('', array_map(fn ($a) => "<newznab:attr name=\"{$a[0]}\" value=\"".Text::xml($a[1]).'"/>', $attrs));

        return '<item><title>'.Text::xml($r['name']).'</title>'
            .'<guid isPermaLink="false">'.Text::xml($r['guid']).'</guid>'
            .'<link>'.Text::xml($link)."</link><pubDate>$pub</pubDate>"
            .'<category>'.Text::xml(Search::catName($cat)).'</category>'
            .'<description>'.Text::xml($r['overview'] ?: $r['name']).'</description>'
            .'<enclosure url="'.Text::xml($link)."\" length=\"{$r['size']}\" type=\"application/x-nzb\"/>"
            ."$xml</item>";
    }

    public static function rss(array $rows, int $total, int $offset, string $base, string $apikey): string
    {
        return self::XML.'<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom" '
            .'xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/">'
            .'<channel><title>'.self::TITLE.'</title><description>'.self::TITLE.' feed</description>'
            ."<newznab:response offset=\"$offset\" total=\"$total\"/>"
            .implode('', array_map(fn ($r) => self::item($r, $base, $apikey), $rows))
            .'</channel></rss>';
    }
}
