<?php

namespace Tests\Feature;

use App\Livewire\Admin;
use App\Livewire\Spots;
use App\Support\WebSession;
use Illuminate\Support\Facades\DB;
use Livewire\Livewire;
use Tests\TestCase;

class WebUiTest extends TestCase
{
    private function signIn(): void
    {
        WebSession::signIn(DB::table('users')->first());
    }

    public function test_sign_in(): void
    {
        $this->get('/')->assertRedirect('/login');
        $this->post('/login', ['api_key' => 'wrong'])->assertSessionHasErrors('api_key');
        $this->post('/login', ['api_key' => self::ADMIN_KEY])->assertRedirect('/');
        $this->get('/')->assertOk()->assertSee('All spots');
        $this->get('/admin')->assertOk()->assertSee('Add groups');
    }

    public function test_spots(): void
    {
        $rel = $this->release('Some.Movie.2024.1080p.<script>');
        $this->signIn();
        Livewire::test(Spots::class)->assertSee('Some.Movie')->assertDontSee('<script>', false)
            ->call('filter', 'resolution', '720p')->assertSee('No spots here')
            ->call('clearFilters')->call('show', $rel['guid'])->assertSee('Download NZB')->call('close');
    }

    public function test_admin(): void
    {
        $this->signIn();
        Livewire::test(Admin::class)->set('name', 'alt.binaries.test')->call('addGroup')->assertSee('alt.binaries.test')
            ->call('toggle', 'alt.binaries.test')->call('remove', 'alt.binaries.test')->assertSee('No groups yet');
    }

    public function test_rotated_key_ends_the_session(): void
    {
        $this->signIn();
        DB::table('users')->update(['api_key' => 'another-key-1234567890']);
        $this->get('/')->assertRedirect('/login');
    }
}
