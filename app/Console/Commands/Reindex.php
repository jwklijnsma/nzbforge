<?php

namespace App\Console\Commands;

use App\Services\Releases;
use App\Support\Jobs;
use Illuminate\Console\Command;

class Reindex extends Command
{
    protected $signature = 'nzbforge:reindex {--since= : YYYY-MM-DD} {--category=}';

    protected $description = 'Run the current parser over existing releases';

    public function handle(): int
    {
        $since = $this->option('since') ? strtotime($this->option('since').' UTC') : null;
        if ($since === false) {
            $this->error('--since must be a date like 2026-01-31');

            return self::FAILURE;
        }

        return Jobs::run('reindex', function () use ($since) {
            [$seen, $changed] = Releases::reindex($since, (int) $this->option('category') ?: null);
            $this->line("$seen releases looked at, $changed changed");

            return ['seen' => $seen, 'changed' => $changed];
        });
    }
}
