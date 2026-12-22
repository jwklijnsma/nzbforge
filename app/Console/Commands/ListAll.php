<?php

namespace App\Console\Commands;

use Illuminate\Console\Command;
use Illuminate\Support\Facades\DB;

class ListAll extends Command
{
    protected $signature = 'nzbforge:list';

    protected $description = 'Groups and users';

    public function handle(): int
    {
        foreach (DB::table('groups')->orderBy('name')->get() as $g) {
            $this->line("group {$g->name} {$g->last_article}");
        }
        foreach (DB::table('users')->get() as $u) {
            $this->line("user {$u->username} ***redacted***".($u->is_admin ? ' (admin)' : ''));
        }

        return self::SUCCESS;
    }
}
