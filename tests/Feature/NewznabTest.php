<?php

namespace Tests\Feature;

use Illuminate\Support\Facades\DB;
use Tests\TestCase;

class NewznabTest extends TestCase
{
    public function test_caps_and_keys(): void
    {
        $this->get('/api?t=caps')->assertOk()->assertSee('<tv-search', false);
        $this->get('/api?t=search&apikey=wrong')->assertSee('code="100"', false);
    }

    public function test_search_and_get(): void
    {
        $rel = $this->release('Some.Show.S01E02.1080p.WEB-DL');
        $this->release('Other.Movie.2024.720p');
        $key = self::ADMIN_KEY;

        $this->get("/api?t=tvsearch&q=some+sho&season=1&ep=2&cat=5000&apikey=$key")->assertOk()
            ->assertSee('Some.Show.S01E02', false)->assertDontSee('Other.Movie', false)->assertSee('total="1"', false);

        $nzb = $this->get("/api?t=get&id={$rel['guid']}&apikey=$key")->assertOk()->assertHeader('Content-Type', 'application/x-nzb');
        $this->assertNotFalse(simplexml_load_string($nzb->getContent()));
        $this->assertSame(1, (int) DB::table('releases')->where('guid', $rel['guid'])->value('grabs'));
        $this->get("/api?t=get&id=nope&apikey=$key")->assertSee('code="300"', false);
    }

    public function test_ip_allowlist(): void
    {
        config(['nzbforge.api.allowed_ips' => '192.0.2.0/24']);
        $this->get('/api?t=search&apikey='.self::ADMIN_KEY)->assertSee('not allowed from this IP', false);
        $this->getJson('/web/me', $this->admin())->assertForbidden();
        config(['nzbforge.api.allowed_ips' => '127.0.0.1']);
        $this->getJson('/web/me', $this->admin())->assertOk();
        config(['nzbforge.api.allowed_ips' => 'not-an-address']);
        $this->getJson('/web/me', $this->admin())->assertForbidden();
    }

    public function test_health_and_security_headers(): void
    {
        $this->get('/healthz')->assertOk()->assertHeader('X-Frame-Options', 'DENY');
    }
}
