<?php

namespace App\Livewire;

use App\Support\WebSession;
use Livewire\Component;

/** Every request of a component (also Livewire's update calls) is checked against the session. */
abstract class SignedIn extends Component
{
    protected bool $adminOnly = false;

    public function boot(): void
    {
        $user = WebSession::user();
        abort_unless($user !== null, 401);
        abort_if($this->adminOnly && ! $user->is_admin, 403, 'Admin only');
    }

    protected function user(): object
    {
        return WebSession::user();
    }
}
