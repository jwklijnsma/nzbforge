<?php

namespace App\Console\Commands;

use App\Services\Scanner;
use App\Services\Status;
use Illuminate\Console\Command;

class Scan extends Command
{
    protected $signature = 'nzbforge:scan {--once : one pass, then stop}';

    protected $description = 'Pull headers from the Usenet server and build releases';

    public function handle(Scanner $scanner): int
    {
        if (! $this->option('once') && ! Status::scannerEnabled()) {
            return self::SUCCESS; // SCANNER=0, or auto without NNTP_HOST
        }
        $this->option('once') ? $scanner->once() : $scanner->loop();

        return self::SUCCESS;
    }
}
