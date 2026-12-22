<?php

namespace App\Services;

use App\Support\State;

/** Live job status shown by the web interface and GET /web/jobs, and the "pull now" queue. */
final class Status
{
    public const SCANNER = ['state' => 'idle', 'group' => null, 'group_index' => 0, 'group_count' => 0, 'article' => 0,
        'article_from' => 0, 'article_to' => 0, 'headers' => 0, 'started' => null, 'next_run' => null, 'last_pass' => null];

    public const IMPORT = ['state' => 'idle', 'pattern' => null, 'matched' => 0, 'added' => 0, 'error' => null,
        'started' => null, 'finished' => null];

    public static function get(): array
    {
        $scanner = State::read('scanner') + self::SCANNER;
        $import = State::read('import') + self::IMPORT;
        // a job whose process is gone is not running any more
        if (! in_array($scanner['state'], ['idle', 'waiting'], true) && ! State::locked('pass')) {
            $scanner['state'] = 'idle';
        }
        if ($import['state'] === 'running' && ! State::locked('import')) {
            $started = strtotime((string) $import['started']);
            if (! $started || time() - $started > 30) {
                $import = ['state' => 'failed', 'error' => 'the import stopped unexpectedly'] + $import;
            }
        }
        $scanner['queued'] = self::requested();
        $scanner['enabled'] = State::locked('scanner');

        return ['scanner' => $scanner, 'import' => $import];
    }

    public static function scanner(array $values): void
    {
        State::update('scanner', fn ($s) => array_merge($s, $values));
    }

    public static function import(array $values): void
    {
        State::update('import', fn ($s) => array_merge($s, $values));
    }

    public static function requested(): array
    {
        $r = State::read('requested')['groups'] ?? [];
        sort($r);

        return $r;
    }

    /** "Pull now": wake the loop (or run a one-off pass when the loop is off). */
    public static function requestPull(?array $groups = null): void
    {
        State::update('requested', fn ($r) => [
            'groups' => array_values(array_unique(array_merge($r['groups'] ?? [], $groups ?? []))),
            'wake' => true,
        ]);
        if (! State::locked('scanner') && ! State::locked('pass')) {
            State::spawn(['nzbforge:scan', '--once']);
        }
    }

    public static function done(string $group): void
    {
        State::update('requested', fn ($r) => ['groups' => array_values(array_diff($r['groups'] ?? [], [$group]))] + $r);
    }

    public static function clearWake(): void
    {
        State::update('requested', fn ($r) => ['wake' => false] + $r);
    }

    /** SCANNER=1/0 forces it on/off; default (auto): on when NNTP_HOST is set. */
    public static function scannerEnabled(): bool
    {
        return match (config('nzbforge.scanner.mode')) {
            '1', 'true', 'yes', 'on' => true,
            '0', 'false', 'no', 'off' => false,
            default => config('nzbforge.nntp.host') !== '',
        };
    }
}
