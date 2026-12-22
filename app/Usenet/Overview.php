<?php

namespace App\Usenet;

use App\Support\Text;

final class Overview
{
    private const MONTHS = ['Jan' => 1, 'Feb' => 2, 'Mar' => 3, 'Apr' => 4, 'May' => 5, 'Jun' => 6, 'Jul' => 7,
        'Aug' => 8, 'Sep' => 9, 'Oct' => 10, 'Nov' => 11, 'Dec' => 12];

    private static array $dates = [];

    /** Overview date -> unix time. Fast path for 'Mon, 23 Nov 2026 20:00:00 +0000'. */
    public static function date(string $s): int
    {
        if (isset(self::$dates[$s])) { // parts of one post share their date to the second
            return self::$dates[$s];
        }
        if (count(self::$dates) > 65536) {
            self::$dates = [];
        }
        $p = preg_split('/\s+/', trim($s), -1, PREG_SPLIT_NO_EMPTY);
        if ($p && str_ends_with($p[0], ',')) {
            array_shift($p);
        }
        if (count($p) >= 4) {
            $month = self::MONTHS[ucfirst(strtolower(substr($p[1], 0, 3)))] ?? null;
            $hms = explode(':', $p[3]);
            $tz = $p[4] ?? '+0000';
            if ($month && count($hms) >= 2 && ctype_digit($p[0]) && ctype_digit($p[2]) && ctype_digit($hms[0]) && ctype_digit($hms[1])) {
                $ts = gmmktime((int) $hms[0], (int) $hms[1], (int) ($hms[2] ?? 0), $month, (int) $p[0], (int) $p[2]);
                if (preg_match('/^[+-]\d{4}$/D', $tz)) {
                    $off = 3600 * (int) substr($tz, 1, 2) + 60 * (int) substr($tz, 3);

                    return self::$dates[$s] = $tz[0] === '+' ? $ts - $off : $ts + $off;
                }
                if (in_array(strtoupper($tz), ['GMT', 'UTC', 'UT', 'Z'], true)) {
                    return self::$dates[$s] = $ts;
                }
            }
        }
        $ts = strtotime($s); // anything unusual

        return $ts === false ? time() : $ts;
    }

    /** XOVER lines -> [[file, part, parts_total, set_total, base, poster, msgid, when, bytes]]. */
    public static function parse(array $lines): array
    {
        $out = [];
        foreach ($lines as $line) {
            $f = explode("\t", $line);
            if (count($f) < 7) {
                continue;
            }
            $info = Parser::subject(Text::utf8($f[1]));
            if (! $info) {
                continue;
            }
            $info['base'] = Text::cut($info['base'], 512);
            $info['poster'] = Text::cut(Text::utf8($f[2]), 255);
            $info['msgid'] = Text::utf8($f[4]);
            $info['when'] = self::date($f[3]);
            $info['bytes'] = (int) $f[6];
            $out[] = $info;
        }

        return $out;
    }
}
