<?php

namespace App\Support;

use Illuminate\Console\Command;

/** One maintenance job at a time, with its result for GET /web/maintenance. */
final class Jobs
{
    public static function status(): array
    {
        $s = State::read('maintenance') + ['running' => null, 'last' => null];
        if ($s['running'] && ! State::locked('maintenance-run')) {
            $s['running'] = null;
        }

        return $s;
    }

    public static function run(string $name, callable $job): int
    {
        if (! State::acquire('maintenance-run')) {
            fwrite(STDERR, "another maintenance job is running\n");

            return Command::FAILURE;
        }
        State::write('maintenance', ['running' => $name, 'last' => State::read('maintenance')['last'] ?? null]);
        $last = ['job' => $name];
        try {
            $last['result'] = $job();

            return Command::SUCCESS;
        } catch (\Throwable $e) {
            $last['error'] = $e->getMessage();
            throw $e;
        } finally {
            State::write('maintenance', ['running' => null, 'last' => $last + ['at' => Time::isoNow()]]);
            State::release('maintenance-run');
        }
    }
}
