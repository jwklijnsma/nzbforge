<?php

namespace App\Usenet;

final class Yenc
{
    private static ?array $tables = null;

    /** yEnc body lines -> bytes, using strtr (C speed) instead of a per-byte loop. */
    public static function decode(array $lines): string
    {
        if (! self::$tables) {
            $all = implode('', array_map('chr', range(0, 255)));
            $shift = fn (int $by) => implode('', array_map(fn ($b) => chr(($b - $by) & 255), range(0, 255)));
            self::$tables = [$all, $shift(42), $shift(106)]; // after "=": minus 64, then minus 42
        }
        [$all, $plain, $escaped] = self::$tables;
        $out = '';
        $in = false;
        foreach ($lines as $line) {
            if (str_starts_with($line, '=ybegin')) {
                $in = true;

                continue;
            }
            if (str_starts_with($line, '=ypart')) {
                continue;
            }
            if (str_starts_with($line, '=yend')) {
                break;
            }
            if (! $in) {
                continue;
            }
            $chunks = explode('=', $line);
            $out .= strtr($chunks[0], $all, $plain);
            foreach (array_slice($chunks, 1) as $c) {
                if ($c !== '') {
                    $out .= strtr($c[0], $all, $escaped).strtr(substr($c, 1), $all, $plain);
                }
            }
        }

        return $out;
    }
}
