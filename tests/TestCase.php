<?php

namespace Tests;

use App\Services\Collections;
use App\Services\Schema;
use App\Services\SearchIndex;
use App\Services\Users;
use App\Support\State;
use App\Support\Time;
use App\Usenet\Parser;
use Illuminate\Foundation\Testing\TestCase as BaseTestCase;
use Illuminate\Support\Facades\DB;

abstract class TestCase extends BaseTestCase
{
    protected const ADMIN_KEY = 'test-admin-key-123456';

    protected function setUp(): void
    {
        parent::setUp();
        $this->freshDatabase();
    }

    protected function freshDatabase(bool $migrate = true): void
    {
        $path = config('database.connections.sqlite.database');
        DB::purge();
        foreach (['', '-wal', '-shm'] as $suffix) {
            @unlink($path.$suffix);
        }
        touch($path);
        foreach (glob(config('nzbforge.state_dir').'/*') ?: [] as $f) {
            @unlink($f);
        }
        Collections::resetFinalize();
        if ($migrate) {
            Schema::migrate();
            SearchIndex::install();
            Users::create('admin', true, self::ADMIN_KEY);
        }
    }

    protected function admin(): array
    {
        return ['X-Api-Key' => self::ADMIN_KEY];
    }

    /** Commands the app would have started in the background. */
    protected function spawned(): array
    {
        return State::read('spawned');
    }

    /** Insert a release the way the scanner makes them. */
    protected function release(string $name, array $extra = []): array
    {
        [$cat, $season, $episode] = Parser::categorize($name);
        [$title, $year] = Parser::extractTitle($name);
        $row = array_merge([
            'guid' => sha1($name.random_int(0, PHP_INT_MAX)), 'name' => $name, 'searchname' => Parser::searchName($name),
            'group_name' => 'alt.binaries.test', 'poster' => 'poster@example', 'posted' => Time::db(time() - 3600),
            'size' => 1000, 'category' => $cat, 'season' => $season, 'episode' => $episode, 'files' => 1, 'grabs' => 0,
            'files_data' => json_encode([['name' => "$name.rar", 'total' => 1, 'parts' => [[1, 'a@b', 1000]]]]),
            'title' => $title, 'year' => $year, 'info_at' => Time::db(),
        ] + Parser::releaseInfo($name), []);
        $row = array_merge($row, $extra);
        DB::table('releases')->insert($row);

        return $row;
    }
}
