<?php

namespace App\Console\Commands;

use App\Nntp\Connection;
use App\Services\Scanner;
use App\Services\Status;
use App\Support\State;
use App\Support\Time;
use Illuminate\Console\Command;
use Illuminate\Support\Facades\Log;

class ImportGroups extends Command
{
    protected $signature = 'nzbforge:import-groups {pattern=alt.binaries.* : wildcard pattern, or "popular"}
        {--min-articles=1} {--only : switch off every other group}';

    protected $description = 'Add the groups of your provider';

    public function handle(): int
    {
        $pattern = $this->argument('pattern');
        if (! preg_match(Scanner::GROUP_PATTERN, $pattern)) {
            $this->error('not a valid group pattern');

            return self::FAILURE;
        }
        if (config('nzbforge.nntp.host') === '') {
            $this->error('NNTP_HOST is not set');

            return self::FAILURE;
        }
        if (! State::acquire('import')) {
            $this->error('an import is already running');

            return self::FAILURE;
        }
        Status::import(['state' => 'running', 'pattern' => $pattern, 'matched' => 0, 'added' => 0, 'error' => null,
            'started' => Time::isoNow(), 'finished' => null]);
        try {
            $nntp = app()->make(Connection::class);
            try {
                [$added, $matched] = Scanner::importGroups($nntp, $pattern, max(0, (int) $this->option('min-articles')),
                    (bool) $this->option('only'), fn ($m, $a) => Status::import(['matched' => $m, 'added' => $a]));
            } finally {
                $nntp->close();
            }
            Status::import(['state' => 'done', 'added' => $added, 'matched' => $matched, 'finished' => Time::isoNow()]);
            $this->line("$matched groups match '$pattern', $added new added".($this->option('only') && $matched ? ', every other group switched off' : ''));

            return self::SUCCESS;
        } catch (\Throwable $e) {
            Log::warning("group import failed: {$e->getMessage()}");
            Status::import(['state' => 'failed', 'error' => $e->getMessage(), 'finished' => Time::isoNow()]);

            return self::FAILURE;
        } finally {
            State::release('import');
        }
    }
}
