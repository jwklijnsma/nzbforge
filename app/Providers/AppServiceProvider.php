<?php

namespace App\Providers;

use Illuminate\Database\Events\ConnectionEstablished;
use Illuminate\Support\Facades\Event;
use Illuminate\Support\ServiceProvider;

class AppServiceProvider extends ServiceProvider
{
    public function boot(): void
    {
        Event::listen(function (ConnectionEstablished $event) {
            if ($event->connection->getDriverName() !== 'sqlite') {
                return;
            }
            // WAL: the scanner writes while the web UI keeps reading; NORMAL sync is safe with WAL and much faster
            foreach ([
                'journal_mode=WAL', 'synchronous=NORMAL', 'cache_size=-131072', 'temp_store=MEMORY',
                'journal_size_limit=536870912', // WAL file back to <= 512 MB after a checkpoint
                'auto_vacuum=INCREMENTAL',      // new databases: freed space can be given back
                'foreign_keys=ON',              // deleting a collection also deletes its chunks
            ] as $pragma) {
                $event->connection->getPdo()->exec("PRAGMA $pragma");
            }
        });
    }
}
