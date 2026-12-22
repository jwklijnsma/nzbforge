<?php

namespace App\Support;

final class Text
{
    /** Valid UTF-8: invalid bytes become the replacement character. */
    public static function utf8(string $s): string
    {
        return mb_check_encoding($s, 'UTF-8') ? $s : mb_scrub($s, 'UTF-8');
    }

    /** Header bytes -> text: UTF-8 when it is, else latin-1 (Spotnet posters use both). */
    public static function fromHeader(string $s): string
    {
        return mb_check_encoding($s, 'UTF-8') ? $s : mb_convert_encoding($s, 'UTF-8', 'ISO-8859-1');
    }

    public static function cut(string $s, int $chars): string
    {
        return mb_substr($s, 0, $chars, 'UTF-8');
    }

    /** Characters XML 1.0 can't carry are removed: Usenet names are chosen by whoever posts them. */
    public static function xmlSafe(mixed $value): string
    {
        return preg_replace('/[^\x09\x0A\x0D\x20-\x{D7FF}\x{E000}-\x{FFFD}\x{10000}-\x{10FFFF}]/u', '', self::utf8((string) $value));
    }

    public static function xml(mixed $value): string
    {
        return htmlspecialchars(self::xmlSafe($value), ENT_XML1 | ENT_QUOTES, 'UTF-8');
    }

    public static function json(mixed $value): string
    {
        return json_encode($value, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_INVALID_UTF8_SUBSTITUTE | JSON_THROW_ON_ERROR);
    }
}
