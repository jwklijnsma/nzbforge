<?php

namespace App\Livewire;

use App\Http\Controllers\ApiController;
use App\Services\Status;
use App\Spotnet\Spotnet;
use Illuminate\Support\Facades\DB;
use Symfony\Component\HttpKernel\Exception\HttpException;

class Admin extends SignedIn
{
    private const PAGE = 200;

    protected bool $adminOnly = true;

    public string $name = '';

    public string $pattern = 'alt.binaries.*';

    public int $minArticles = 1;

    public string $filter = '';

    public string $show = 'all';

    public int $limit = self::PAGE;

    public string $error = '';

    private function attempt(callable $action): void
    {
        $this->error = '';
        try {
            $action();
        } catch (HttpException $e) {
            $this->error = $e->getMessage();
        }
    }

    public function updatedFilter(): void
    {
        $this->limit = self::PAGE;
    }

    public function showOnly(string $show): void
    {
        $this->show = $show;
        $this->limit = self::PAGE;
    }

    public function more(): void
    {
        $this->limit += self::PAGE;
    }

    public function addGroup(): void
    {
        $this->attempt(function () {
            ApiController::addGroup($this->name);
            $this->name = '';
        });
    }

    public function import(): void
    {
        $this->attempt(fn () => ApiController::startImport($this->pattern, $this->minArticles, false));
    }

    public function popular(bool $only = false): void
    {
        $this->attempt(fn () => ApiController::startImport('popular', $this->minArticles, $only));
    }

    public function pullGroups(?string $group = null): void
    {
        $this->attempt(fn () => ApiController::startPull($group === null ? [] : [$group]));
    }

    public function toggle(string $name): void
    {
        $this->attempt(fn () => ApiController::setActive($name, ! DB::table('groups')->where('name', $name)->value('active')));
    }

    public function remove(string $name): void
    {
        $this->attempt(fn () => ApiController::removeGroup($name));
    }

    public function render(Spotnet $spotnet)
    {
        $api = app(ApiController::class);
        $groups = collect($api->groups());
        $f = strtolower(trim($this->filter));
        $shown = $groups->filter(fn ($g) => ($f === '' || str_contains($g['name'], $f)) && match ($this->show) {
            'active' => $g['active'],
            'off' => ! $g['active'],
            'errors' => $g['error'] && ! str_starts_with($g['error'], 'Skipped'),
            'skipped' => str_starts_with((string) $g['error'], 'Skipped'),
            default => true,
        });
        $jobs = Status::get();

        return view('livewire.admin', [
            'stats' => $api->stats(), 'groups' => $groups, 'shown' => $shown, 'spotnet' => $spotnet->status(),
            'scanner' => $jobs['scanner'], 'import' => $jobs['import'], 'active' => $groups->where('active', true)->count(),
            'backlog' => $groups->sum(fn ($g) => $g['active'] ? $g['backlog'] : 0), 'apiKey' => $this->user()->api_key,
        ])->layout('layouts.app', ['user' => $this->user(), 'tab' => 'admin', 'q' => '']);
    }
}
