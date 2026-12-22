<?php

namespace Tests\Feature;

use App\Services\Cleanup;
use App\Services\Enricher;
use App\Support\Time;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Http;
use Tests\TestCase;

class JobsTest extends TestCase
{
    public function test_retention_and_junk(): void
    {
        config(['nzbforge.cleanup.retention_days' => 10, 'nzbforge.cleanup.skip_obfuscated' => true]);
        $this->release('Old.Release', ['posted' => Time::db(time() - 20 * 86400)]);
        $this->release('0123456789abcdef0123', ['category' => 7000]);
        $this->release('Keep.Me.S01E01');
        $out = Cleanup::run();
        $this->assertSame([1, 1, 0], [$out['retention'], $out['obfuscated'], $out['adult']]);
        $this->assertSame(['Keep.Me.S01E01'], DB::table('releases')->pluck('name')->all());
    }

    public function test_enrich_tv(): void
    {
        Http::fake(['api.tvmaze.com/*' => Http::response(['name' => 'Some Show', 'premiered' => '2020-01-01',
            'summary' => '<p>About</p>', 'genres' => ['Drama'], 'url' => 'javascript:alert(1)'])]);
        $this->release('Some.Show.S01E01.720p');
        $this->assertSame(1, app(Enricher::class)->run());
        $rel = DB::table('releases')->first();
        $this->assertSame(['Some Show', 'About', 'Drama', null], [$rel->meta_title, $rel->overview, $rel->genres, $rel->website]);
    }

    public function test_init_creates_a_new_sqlite_database(): void
    {
        $path = config('database.connections.sqlite.database');
        \Illuminate\Support\Facades\DB::purge();
        foreach (['', '-wal', '-shm'] as $suffix) {
            @unlink($path.$suffix);
        }

        $this->artisan('nzbforge:init')->assertSuccessful();
        $this->assertFileExists($path);
    }
}
