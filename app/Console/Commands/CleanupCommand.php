<?php

namespace App\Console\Commands;

use App\Services\Cleanup;
use App\Support\Jobs;
use Illuminate\Console\Command;

class CleanupCommand extends Command
{
    protected $signature = 'nzbforge:cleanup';

    protected $description = 'Retention, junk releases and database tidying';

    public function handle(): int
    {
        return Jobs::run('cleanup', function () {
            $out = Cleanup::run();
            $this->line(json_encode($out));

            return $out;
        });
    }
}
