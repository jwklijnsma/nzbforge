<?php

namespace App\Support;

/**
 * Small shared state between the web server, the scanner process and one-off jobs: JSON files and file
 * locks next to the database. Deliberately not in the database, so status and health checks never wait
 * for a write lock while the scanner is busy.
 */
final class State
{
    private static array $held = [];

    public static function path(string $name): string
    {
        $dir = config('nzbforge.state_dir');
        if (! is_dir($dir)) {
            @mkdir($dir, 0770, true);
        }

        return "$dir/$name";
    }

    public static function read(string $name): array
    {
        $raw = @file_get_contents(self::path("$name.json"));

        return $raw ? (json_decode($raw, true) ?: []) : [];
    }

    public static function write(string $name, array $value): void
    {
        $path = self::path("$name.json");
        $tmp = $path.'.'.getmypid().'.tmp';
        file_put_contents($tmp, Text::json($value));
        rename($tmp, $path);
    }

    /** Read, change and write under a lock; returns the new value. */
    public static function update(string $name, callable $change): array
    {
        $lock = fopen(self::path("$name.lock"), 'c');
        flock($lock, LOCK_EX);
        try {
            $value = $change(self::read($name));
            self::write($name, $value);

            return $value;
        } finally {
            fclose($lock);
        }
    }

    /** Take a process-wide lock without waiting; held until release() or the process ends. */
    public static function acquire(string $name): bool
    {
        if (isset(self::$held[$name])) {
            return false;
        }
        $f = fopen(self::path("$name.lock"), 'c');
        if (! flock($f, LOCK_EX | LOCK_NB)) {
            fclose($f);

            return false;
        }
        self::$held[$name] = $f;

        return true;
    }

    public static function release(string $name): void
    {
        if (isset(self::$held[$name])) {
            fclose(self::$held[$name]);
            unset(self::$held[$name]);
        }
    }

    public static function locked(string $name): bool
    {
        if (isset(self::$held[$name])) {
            return true;
        }
        if (! self::acquire($name)) {
            return true;
        }
        self::release($name);

        return false;
    }

    /** Run an artisan command in its own background process (jobs started from the web interface). */
    public static function spawn(array $args): void
    {
        if (app()->runningUnitTests()) {
            self::update('spawned', fn ($s) => [...$s, $args]);

            return;
        }
        $php = (new \Symfony\Component\Process\PhpExecutableFinder)->find(false) ?: 'php';
        $cmd = implode(' ', array_map('escapeshellarg', [$php, base_path('artisan'), ...$args]));
        // in the container the job logs to the container's log
        $log = is_writable('/proc/1/fd/2') ? '/proc/1/fd/2' : storage_path('logs/jobs.log');
        exec("nohup $cmd >> ".escapeshellarg($log).' 2>&1 &');
    }
}
