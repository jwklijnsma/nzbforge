<?php

namespace Tests\Feature;

use App\Services\Schema;
use App\Services\SearchIndex;
use App\Services\Users;
use Illuminate\Support\Facades\DB;
use Tests\TestCase;

/** A database made by the Python version keeps working. */
class UpgradeTest extends TestCase
{
    public function test_python_database(): void
    {
        $this->freshDatabase(false);
        DB::unprepared(file_get_contents(__DIR__.'/../fixtures/python-schema.sql'));
        DB::table('users')->insert(['username' => 'admin', 'api_key' => self::ADMIN_KEY, 'is_admin' => 1]);
        DB::table('releases')->insert([
            'guid' => str_repeat('a', 40), 'name' => 'Old.Show.S01E01', 'searchname' => 'old show s01e01',
            'group_name' => 'alt.x', 'poster' => 'p', 'posted' => '2026-01-02 03:04:05.000000', 'size' => 5, 'category' => 5030,
            'files' => 1, 'grabs' => 0, 'files_data' => '[{"name": "a.rar", "total": 1, "parts": [[1, "a@b", 5]]}]',
        ]);

        Schema::migrate();
        SearchIndex::install();
        $this->assertFalse(SearchIndex::ready()); // rows from before the triggers
        SearchIndex::build();
        Schema::migrate(); // running it again is fine

        $this->assertTrue(SearchIndex::ready());
        $this->assertNull(Users::ensureAdmin());
        $this->getJson('/web/search?q=old+show', $this->admin())->assertJsonPath('total', 1)
            ->assertJsonPath('items.0.posted', '2026-01-02T03:04:05Z');
    }
}
