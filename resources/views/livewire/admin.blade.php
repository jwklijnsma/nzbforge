@use('App\Support\Format')
@php
    $busy = ! in_array($scanner['state'], ['idle', 'waiting']);
    [$inGroup, $overall] = Format::progress($scanner);
    $lp = $scanner['last_pass'];
    $next = $scanner['next_run'] ? max(0, strtotime($scanner['next_run']) - time()) : null;
    $running = $import['state'] === 'running';
@endphp
<div class="adminwrap" wire:poll.{{ $busy || $running ? '2s' : '5s' }}>
<section class="admin">
    <p class="count">
        {{ number_format($stats['releases']) }} releases · {{ number_format($active) }} of {{ number_format($groups->count()) }} groups active
        @if ($backlog > 0) · {{ number_format($backlog) }} headers still to pull @endif
        @if ($stats['newest']) · newest from {{ Format::full($stats['newest']) }} @endif
    </p>
    <div class="cards">
        <div class="card">
            <div class="cardhead">
                <h3>Scanner</h3>
                <button wire:click="pullGroups" @disabled($busy || (! $active && ! $spotnet['enabled']))>{{ $busy ? 'Pulling…' : 'Pull all groups now' }}</button>
            </div>
            @if ($scanner['state'] === 'scanning')
                <p><b>{{ $scanner['group'] }}</b> <span class="count">group {{ number_format($scanner['group_index']) }} of {{ number_format($scanner['group_count']) }}</span></p>
                <progress class="meter" max="1" value="{{ $inGroup }}" aria-label="Current group"></progress>
                <p class="count small">{{ round($inGroup * 100) }}% of this group</p>
                <p class="count small">All groups: {{ round($overall * 100) }}%</p>
                <progress class="meter" max="1" value="{{ $overall }}" aria-label="All groups"></progress>
                <p class="count small">{{ number_format($scanner['headers']) }} headers this pull{{ ! empty($scanner['rate']) ? ' · '.number_format($scanner['rate']).' headers/s' : '' }} · {{ $scanner['connections'] ?? 0 }} connections{{ ! empty($scanner['compressed']) ? ' · compressed' : '' }} · started {{ Format::ago($scanner['started']) }}</p>
            @elseif ($busy)
                <p>{{ ucfirst($scanner['state']) }}…</p>
                <progress class="meter" aria-label="{{ $scanner['state'] }}"></progress>
            @else
                <p class="count">
                    @if (! $scanner['enabled']) Automatic pulling is off (SCANNER=0 or NNTP_HOST not set). You can still pull by hand.
                    @elseif ($next !== null) Waiting · next pull in <b>{{ intdiv($next, 60) }}:{{ sprintf('%02d', $next % 60) }}</b>
                    @else Idle @endif
                </p>
            @endif
            @if ($scanner['queued'])<p class="count small">Queued: {{ implode(', ', $scanner['queued']) }}</p>@endif
            @if ($lp)
                <p class="lastpass">Last pull {{ Format::ago($lp['finished']) }}: {{ number_format($lp['groups']) }} groups{{ ! empty($lp['only']) ? ' (by hand)' : '' }}, {{ number_format($lp['headers']) }} headers, <b>{{ number_format($lp['releases']) }} new releases</b>, took {{ $lp['seconds'] < 120 ? $lp['seconds'].'s' : round($lp['seconds'] / 60).' min' }}</p>
                @if ($lp['errors'])
                    <details wire:ignore.self><summary class="bad">{{ count($lp['errors']) }} errors</summary><ul class="errs">@foreach (array_slice($lp['errors'], 0, 50) as $e)<li>{{ $e }}</li>@endforeach</ul></details>
                @endif
            @endif
        </div>

        <div class="card">
            <h3>Add groups</h3>
            <form class="row" wire:submit="addGroup">
                <input wire:model="name" placeholder="alt.binaries.example" aria-label="Group name" required>
                <button type="submit">Add group</button>
            </form>
            <form class="row" wire:submit="import">
                <input wire:model="pattern" placeholder="alt.binaries.*" aria-label="Group pattern">
                <label class="minart">min. articles <input type="number" min="0" step="1000" wire:model="minArticles"></label>
                <button type="submit" @disabled($running)>{{ $running ? 'Importing…' : 'Import all from provider' }}</button>
            </form>
            <div class="row">
                <button wire:click="popular" @disabled($running) title="The busy binary groups most indexers start with">Add popular groups</button>
                <button wire:click="popular(true)" wire:confirm="Add the popular groups and switch off every other group? Nothing is deleted; you can switch groups on again in the list." @disabled($running) title="Add the popular groups and switch off all others">Popular groups only</button>
            </div>
            @if ($running)
                <progress class="meter" aria-label="Group import"></progress><p class="count small">Reading the group list from your provider · {{ number_format($import['matched']) }} matching so far</p>
            @elseif ($import['state'] === 'done')
                <p class="count small">Import of <code>{{ $import['pattern'] }}</code> {{ Format::ago($import['finished']) }}: {{ number_format($import['matched']) }} groups match, <b>{{ number_format($import['added']) }} new</b> added.</p>
            @elseif ($import['state'] === 'failed')
                <p class="error">Import failed: {{ $import['error'] }}</p>
            @endif
        </div>

        <div class="card">
            <h3>Spotnet</h3>
            @if (! $spotnet['enabled'])
                <p class="count">Off. Set <code>SPOTNET=1</code> to index spots from {{ implode(', ', array_column($spotnet['groups'], 'group')) }} (NZBs from {{ $spotnet['nzb_group'] }}).</p>
            @else
                <p class="count">{{ number_format($spotnet['spots']) }} spots · {{ number_format($spotnet['blocked']) }} removed (moderator, spotter or {{ $spotnet['report_limit'] ? $spotnet['report_limit'].'+ spam reports' : 'reports off' }})</p>
                <table class="groups spotnet">
                    <thead><tr><th>Group</th><th>Pulled to</th><th>On server</th><th>Found</th><th>Last pulled</th></tr></thead>
                    <tbody>
                    @foreach ($spotnet['groups'] as $g)
                        <tr>
                            <td class="name">{{ $g['group'] }}<div class="count small">{{ $g['name'] }}</div>@if ($g['error'])<div class="error small" title="{{ $g['error'] }}">{{ $g['error'] }}</div>@endif</td>
                            <td class="num">{{ $g['last_article'] ? number_format($g['last_article']) : '–' }}</td>
                            <td class="num">{{ $g['server_last'] ? number_format($g['server_last']) : '–' }}</td>
                            <td class="num">{{ number_format($g['found']) }}</td>
                            <td>{{ $scanner['state'] === "spotnet: {$g['name']}" ? 'pulling now' : Format::ago($g['scanned_at']) }}</td>
                        </tr>
                    @endforeach
                    </tbody>
                </table>
            @endif
        </div>
    </div>
    @if ($error)<p class="error">{{ $error }}</p>@endif

    <div class="grouphead">
        <h3>Groups</h3>
        <input wire:model.live.debounce.300ms="filter" placeholder="Filter groups" aria-label="Filter groups">
        <div class="seg" role="group" aria-label="Show">
            @foreach (['all' => 'All', 'active' => 'Active', 'off' => 'Off', 'skipped' => 'Skipped', 'errors' => 'Errors'] as $v => $l)
                <button @class(['on' => $show === $v]) wire:click="showOnly('{{ $v }}')">{{ $l }}</button>
            @endforeach
        </div>
        <span class="count">{{ number_format($shown->count()) }} shown</span>
    </div>
    @if ($groups->isEmpty())
        <p class="empty">No groups yet. Add one above, or import all groups from your provider.</p>
    @else
        <table class="groups">
            <thead><tr><th>On</th><th>Group</th><th>Pulled up to</th><th>Newest on server</th><th>To pull</th><th>Last pulled</th><th><span class="sr">Actions</span></th></tr></thead>
            <tbody>
            @foreach ($shown->take($limit) as $g)
                @php($now = $scanner['state'] === 'scanning' && $scanner['group'] === $g['name'])
                @php($queued = in_array($g['name'], $scanner['queued']))
                <tr wire:key="g-{{ $g['name'] }}" @class(['off' => ! $g['active'], 'pulling' => $now])>
                    <td><input type="checkbox" @checked($g['active']) wire:click="toggle('{{ $g['name'] }}')" aria-label="Pull {{ $g['name'] }} automatically"></td>
                    <td class="name">{{ $g['name'] }}@if ($g['error'])<div class="error small" title="{{ $g['error'] }}">{{ $g['error'] }}</div>@endif</td>
                    <td class="num">{{ $g['last_article'] ? number_format($g['last_article']) : '–' }}</td>
                    <td class="num">{{ $g['server_last'] ? number_format($g['server_last']) : '–' }}</td>
                    <td class="num">
                        @if ($now) <progress class="meter" max="1" value="{{ $inGroup }}" aria-label="Pulling {{ $g['name'] }}"></progress><span class="small">{{ round($inGroup * 100) }}%</span>
                        @elseif ($g['backlog'] === null) –
                        @elseif ($g['backlog'] === 0) ✓
                        @else {{ number_format($g['backlog']) }} @endif
                    </td>
                    <td>{{ $now ? 'pulling now' : ($queued ? 'queued' : Format::ago($g['scanned_at'])) }}</td>
                    <td class="acts">
                        <button class="small" wire:click="pullGroups('{{ $g['name'] }}')" @disabled($now || $queued)>Pull</button>
                        <button class="small ghost" wire:click="remove('{{ $g['name'] }}')" wire:confirm="Remove {{ $g['name'] }}? Releases already indexed stay; unfinished collections are dropped.">Remove</button>
                    </td>
                </tr>
            @endforeach
            </tbody>
        </table>
    @endif
    @if ($shown->count() > $limit)<button class="more" wire:click="more">Show more ({{ number_format($shown->count() - $limit) }} left)</button>@endif
    <div class="indexer-url">
        <p>Add this to Prowlarr as a Generic Newznab indexer:</p>
        <code>URL: {{ url('/') }} &nbsp; API path: /api &nbsp; API key: {{ $apiKey }}</code>
    </div>
</section>
</div>
