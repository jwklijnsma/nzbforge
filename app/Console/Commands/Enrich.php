<?php

namespace App\Console\Commands;

use App\Services\Enricher;
use App\Services\Status;
use Illuminate\Console\Command;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Log;

/** TVmaze/TMDB/Cinemeta lookups are rate limited, so they run next to the pull instead of stopping it. */
class Enrich extends Command
{
    protected $signature = 'nzbforge:enrich {--loop : keep going every ENRICH_EVERY seconds}';

    protected $description = 'Look up metadata for new TV and movie releases';

    public function handle(Enricher $enricher): int
    {
        if ($this->option('loop') && ! Status::scannerEnabled()) {
            return self::SUCCESS; // without the scanner, passes started by hand look metadata up themselves
        }
        do {
            if ($this->option('loop')) {
                sleep(config('nzbforge.enrich.every'));
            }
            try {
                $enricher->run();
            } catch (\Throwable $e) {
                Log::error("metadata lookup failed: {$e->getMessage()}");
            }
            DB::disconnect();
        } while ($this->option('loop'));

        return self::SUCCESS;
    }
}
