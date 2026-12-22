<?php

namespace App\Livewire;

use App\Http\Controllers\ApiController;
use App\Services\Downloader;
use App\Services\Releases;
use App\Services\Search;
use App\Support\Errors;
use Livewire\Attributes\Url;

class Spots extends SignedIn
{
    private const PAGE = 100;

    #[Url] public string $q = '';

    #[Url] public string $cat = '';

    #[Url] public string $resolution = '';

    #[Url] public string $source = '';

    #[Url] public string $lang = '';

    #[Url] public string $maxage = '';

    #[Url] public string $sort = 'date';

    #[Url] public string $order = 'desc';

    public int $shown = self::PAGE;

    public ?string $open = null;

    /** guid => 'sent' or the error message */
    public array $sent = [];

    public function updated(string $property): void
    {
        if ($property !== 'open') {
            $this->shown = self::PAGE;
        }
    }

    /** Set a filter; choosing the active one again clears it (categories always set). */
    public function filter(string $field, string $value): void
    {
        abort_unless(in_array($field, ['cat', 'resolution', 'source', 'lang', 'maxage'], true), 400);
        $this->$field = $field !== 'cat' && $this->$field === $value ? '' : $value;
        $this->shown = self::PAGE;
    }

    public function clearFilters(): void
    {
        $this->reset('resolution', 'source', 'lang', 'maxage', 'shown');
    }

    public function sortBy(string $column): void
    {
        abort_unless(isset(Search::SORTS[$column]), 400);
        $this->order = $this->sort === $column ? ($this->order === 'desc' ? 'asc' : 'desc') : ($column === 'title' ? 'asc' : 'desc');
        $this->sort = $column;
        $this->shown = self::PAGE;
    }

    public function more(): void
    {
        $this->shown = min($this->shown + self::PAGE, 2000);
    }

    public function show(string $guid): void
    {
        $this->open = $guid;
    }

    public function close(): void
    {
        $this->open = null;
    }

    public function send(string $guid): void
    {
        $rel = Releases::find($guid) ?? abort(404);
        try {
            ApiController::sendRelease($rel);
            $this->sent[$guid] = 'sent';
        } catch (\Throwable $e) {
            $this->sent[$guid] = Errors::public($e, 'the downloader request failed');
        }
    }

    public function render()
    {
        $query = Search::query($this->only(['q', 'cat', 'resolution', 'source', 'lang', 'maxage']));
        [$total, $more] = Search::count($query);
        $rows = Search::sorted($query, $this->sort, $this->order)->limit($this->shown)->get(Search::SUMMARY)
            ->map(fn ($r) => Search::summary((array) $r))->all();
        $panel = $this->open ? Releases::find($this->open) : null;
        $tree = ApiController::tree();
        $catName = 'All spots';
        foreach ($tree['categories'] as $c) {
            if ((string) $c['id'] === $this->cat) {
                $catName = $c['name'];
            }
            foreach ($c['subs'] as $s) {
                if ((string) $s['id'] === $this->cat) {
                    $catName = "{$c['name']} › {$s['name']}";
                }
            }
        }

        return view('livewire.spots', [
            'rows' => $rows, 'total' => $total, 'more' => $more, 'tree' => $tree, 'catName' => $catName,
            'panel' => $panel ? Search::detail($panel) : null, 'downloader' => Downloader::name(), 'apiKey' => $this->user()->api_key,
        ])->layout('layouts.app', ['user' => $this->user(), 'tab' => 'spots', 'q' => $this->q]);
    }
}
