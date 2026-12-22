<?php

namespace App\Console\Commands;

use App\Services\SearchIndex;
use Illuminate\Console\Command;

class SearchIndexBuild extends Command
{
    protected $signature = 'nzbforge:search-index';

    protected $description = 'Build the word index for releases that do not have it yet';

    public function handle(): int
    {
        SearchIndex::build();

        return self::SUCCESS;
    }
}
