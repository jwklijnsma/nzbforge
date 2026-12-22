<?php

namespace App\Console\Commands;

use App\Services\Users;
use Illuminate\Console\Command;

class CreateUser extends Command
{
    protected $signature = 'nzbforge:create-user {name} {--admin}';

    protected $description = 'Create a user and show the API key once';

    public function handle(): int
    {
        $name = $this->argument('name');
        $key = Users::create($name, (bool) $this->option('admin'));
        $this->line("$name API key: $key");

        return self::SUCCESS;
    }
}
