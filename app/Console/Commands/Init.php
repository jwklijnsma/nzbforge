<?php

namespace App\Console\Commands;

use App\Services\Releases;
use App\Services\Schema;
use App\Services\SearchIndex;
use App\Services\Users;
use Illuminate\Console\Command;

class Init extends Command
{
    protected $signature = 'nzbforge:init';

    protected $description = 'Create or upgrade the database and the first admin user (run at every start)';

    public function handle(): int
    {
        Schema::migrate();
        SearchIndex::install();
        try {
            if ($message = Users::ensureAdmin()) {
                $this->line($message);
            }
        } catch (\RuntimeException $e) {
            $this->error($e->getMessage());

            return self::FAILURE;
        }
        Releases::tagPending(); // Spotweb-style details for releases indexed before they existed

        return self::SUCCESS;
    }
}
