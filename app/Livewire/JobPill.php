<?php

namespace App\Livewire;

use App\Services\Status;
use App\Support\Format;

class JobPill extends SignedIn
{
    public function render()
    {
        ['scanner' => $sc, 'import' => $im] = Status::get();
        $text = match (true) {
            $sc['state'] === 'scanning' => "Pulling {$sc['group_index']}/{$sc['group_count']} · ".round(Format::progress($sc)[1] * 100).'%',
            ! in_array($sc['state'], ['idle', 'waiting'], true) => ucfirst($sc['state']).'…',
            $im['state'] === 'running' => 'Importing groups · '.number_format($im['matched']),
            default => null,
        };

        return view('livewire.job-pill', ['text' => $text]);
    }
}
