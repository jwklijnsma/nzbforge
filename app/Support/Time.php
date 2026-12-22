<?php

namespace App\Support;

/** Times are unix seconds in code and naive UTC "Y-m-d H:i:s.ffffff" in the database (as SQLAlchemy wrote them). */
final class Time
{
    public static function db(?int $ts = null): string
    {
        return gmdate('Y-m-d H:i:s', $ts ?? time()).'.000000';
    }

    public static function ts(?string $db): ?int
    {
        return $db === null || $db === '' ? null : strtotime(substr($db, 0, 19).' UTC');
    }

    public static function iso(?string $db): ?string
    {
        return $db === null || $db === '' ? null : str_replace(' ', 'T', preg_replace('/\.0+$/', '', $db)).'Z';
    }

    public static function isoNow(): string
    {
        return gmdate('Y-m-d\TH:i:s\Z');
    }
}
