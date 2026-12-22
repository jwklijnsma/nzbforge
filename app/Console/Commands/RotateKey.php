<?php

namespace App\Console\Commands;

use Illuminate\Console\Command;
use Illuminate\Support\Facades\DB;

class RotateKey extends Command
{
    protected $signature = 'nzbforge:rotate-key {name}';

    protected $description = 'New API key for a user; the old one stops working at once';

    public function handle(): int
    {
        $name = $this->argument('name');
        $key = bin2hex(random_bytes(16));
        if (! DB::table('users')->where('username', $name)->update(['api_key' => $key])) {
            $this->error("no such user: $name");

            return self::FAILURE;
        }
        $this->line("$name new API key: $key"); // shown once, like create-user

        return self::SUCCESS;
    }
}
