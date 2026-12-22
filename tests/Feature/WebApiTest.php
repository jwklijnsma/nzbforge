<?php

namespace Tests\Feature;

use App\Services\Users;
use Illuminate\Support\Facades\Http;
use Tests\TestCase;

class WebApiTest extends TestCase
{
    public function test_auth(): void
    {
        $this->getJson('/web/me')->assertUnauthorized()->assertJson(['detail' => 'Invalid API key']);
        $this->getJson('/web/me', $this->admin())->assertOk()->assertJson(['username' => 'admin', 'is_admin' => true]);
        $key = Users::create('reader');
        $this->getJson('/web/groups', ['X-Api-Key' => $key])->assertForbidden();
    }

    public function test_search_filters_and_detail(): void
    {
        $rel = $this->release('Some.Movie.2024.1080p.BluRay.NL');
        $this->getJson('/web/search?q=some&resolution=1080p', $this->admin())->assertOk()->assertJsonPath('total', 1)
            ->assertJsonPath('items.0.guid', $rel['guid']);
        $this->getJson('/web/search?resolution=720p', $this->admin())->assertJsonPath('total', 0);
        $this->getJson("/web/release/{$rel['guid']}", $this->admin())->assertOk()->assertJsonPath('file_list.0.parts', 1);
        $this->getJson('/web/release/nope', $this->admin())->assertNotFound();
        $this->getJson('/web/categories', $this->admin())->assertJsonPath('total', 1);
    }

    public function test_groups_and_jobs(): void
    {
        $this->postJson('/web/groups', ['name' => 'alt.binaries.test'], $this->admin())->assertOk();
        $this->postJson('/web/groups', ['name' => 'alt.binaries.test'], $this->admin())->assertStatus(400);
        $this->postJson('/web/groups', ['name' => "bad name\r\n"], $this->admin())->assertStatus(400);
        $this->patchJson('/web/groups/alt.binaries.test', ['active' => false], $this->admin())->assertOk()->assertJsonPath('active', false);
        $this->postJson('/web/pull', [], $this->admin())->assertStatus(400); // no NNTP_HOST
        config(['nzbforge.nntp.host' => 'news.example']);
        $this->postJson('/web/pull', ['groups' => ['alt.binaries.test']], $this->admin())->assertStatus(202)
            ->assertJsonPath('queued.0', 'alt.binaries.test');
        $this->assertSame(['nzbforge:scan', '--once'], $this->spawned()[0]);
        $this->deleteJson('/web/groups/alt.binaries.test', [], $this->admin())->assertOk();
    }

    public function test_send_to_downloader(): void
    {
        config(['nzbforge.downloader.kind' => 'nzbget', 'nzbforge.downloader.url' => 'http://nzbget.example:6789']);
        $rel = $this->release('Some.Show.S01E01');
        Http::fake(['nzbget.example:6789/*' => Http::sequence()->push(['result' => 5])->push('', 302, ['Location' => 'http://evil.example'])]);
        $this->postJson("/web/release/{$rel['guid']}/send", [], $this->admin())->assertOk();
        $this->postJson("/web/release/{$rel['guid']}/send", [], $this->admin())->assertStatus(502);
        Http::assertSentCount(2); // the redirect was not followed
    }
}
