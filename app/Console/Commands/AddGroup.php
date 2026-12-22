<?php

namespace App\Console\Commands;

use App\Services\Scanner;
use Illuminate\Console\Command;
use Illuminate\Support\Facades\DB;

class AddGroup extends Command
{
    protected $signature = 'nzbforge:add-group {name}';

    protected $description = 'Add a newsgroup to pull';

    public function handle(): int
    {
        $name = strtolower($this->argument('name'));
        if (! preg_match(Scanner::GROUP_NAME, $name)) {
            $this->error('not a valid group name (letters, digits and . + _ - only)');

            return self::FAILURE;
        }
        DB::table('groups')->insertOrIgnore(['name' => $name, 'last_article' => 0, 'active' => true]);
        $this->line("added $name");

        return self::SUCCESS;
    }
}
