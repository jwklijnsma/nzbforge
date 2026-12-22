<?php

namespace Tests\Feature;

use App\Services\Collections;
use App\Services\Releases;
use App\Usenet\Overview;
use Illuminate\Support\Facades\DB;
use Tests\TestCase;

class ScannerTest extends TestCase
{
    private function headers(int $from, int $to, int $age = 86400): array
    {
        $date = gmdate('D, d M Y H:i:s +0000', time() - $age);

        return Overview::parse(array_map(
            fn ($n) => "$n\t[1/1] - \"Some.Show.S01E01.mkv\" yEnc ($n/4)\tp@x\t$date\t<$n@x>\t\t1000\t10", range($from, $to)));
    }

    public function test_headers_become_a_release_across_batches(): void
    {
        DB::table('groups')->insert(['name' => 'alt.binaries.test', 'last_article' => 0, 'active' => true]);
        $group = (int) DB::table('groups')->value('id');
        Collections::ingest($group, $this->headers(1, 2));
        Collections::ingest($group, $this->headers(3, 4));
        Collections::ingest($group, $this->headers(3, 4)); // the same headers again change nothing
        DB::table('groups')->update(['pulled_to' => \App\Support\Time::db()]);

        $this->assertSame(1, Collections::finalize());
        $rel = Releases::row(DB::table('releases')->first());
        $this->assertSame([4000, 5030, 1, 1], [(int) $rel['size'], (int) $rel['category'], (int) $rel['season'], (int) $rel['files']]);
        $this->assertCount(4, $rel['files_data'][0]['parts']);
        $this->assertSame(0, DB::table('collections')->count());
        $this->assertSame(0, DB::table('collection_chunks')->count());
    }

    public function test_fresh_collections_wait(): void
    {
        DB::table('groups')->insert(['name' => 'alt.binaries.test', 'last_article' => 0, 'active' => true]);
        Collections::ingest((int) DB::table('groups')->value('id'), $this->headers(1, 4, 60));
        $this->assertSame(0, Collections::finalize());
        $this->assertSame(1, DB::table('collections')->count());
    }
}
