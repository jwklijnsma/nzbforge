@use('App\Support\Format')
<div class="layout">
    <aside class="sidebar">
        <h4>Categories</h4>
        <ul class="tree">
            <li><button @class(['on' => $cat === '']) wire:click="filter('cat', '')"><span>All spots</span><span class="n">{{ number_format($tree['total']) }}</span></button></li>
            @foreach ($tree['categories'] as $c)
                @continue($c['count'] === 0 && ! in_array($c['id'], [2000, 5000, 3000]))
                <li wire:key="cat-{{ $c['id'] }}">
                    <button @class(['on' => $cat === (string) $c['id']]) wire:click="filter('cat', '{{ $c['id'] }}')">
                        <span><span class="dot {{ Format::cat($c['id'])[1] }}"></span>{{ $c['name'] }}</span><span class="n">{{ number_format($c['count']) }}</span>
                    </button>
                    @if ($c['subs'] && $cat !== '' && $cat[0] === (string) $c['id'][0])
                        <ul>
                            @foreach ($c['subs'] as $s)
                                <li><button @class(['on' => $cat === (string) $s['id']]) wire:click="filter('cat', '{{ $s['id'] }}')"><span>{{ $s['name'] }}</span><span class="n">{{ number_format($s['count']) }}</span></button></li>
                            @endforeach
                        </ul>
                    @endif
                </li>
            @endforeach
        </ul>
        @foreach ([
            'Language' => ['lang', ['dutch' => 'Dutch (audio or subs)', 'nlsubs' => 'NL subs only']],
            'Resolution' => ['resolution', ['2160p' => '2160p', '1080p' => '1080p', '720p' => '720p', '576p' => '576p', '480p' => '480p']],
            'Source' => ['source', ['Remux' => 'Remux', 'BluRay' => 'BluRay', 'WEB-DL' => 'WEB-DL', 'WEBRip' => 'WEBRip', 'HDTV' => 'HDTV', 'DVD' => 'DVD']],
            'Posted' => ['maxage', ['' => 'Any time', 1 => '24 hours', 3 => '3 days', 7 => 'Week', 30 => 'Month']],
        ] as $heading => [$field, $options])
            <h4>{{ $heading }}</h4>
            <div class="chips">
                @foreach ($options as $value => $label)
                    <button @class(['chip', 'on' => $this->$field === (string) $value]) wire:click="filter('{{ $field }}', '{{ $value }}')">{{ $label }}</button>
                @endforeach
            </div>
        @endforeach
    </aside>

    <main class="list">
        <div class="toolbar">
            <h2>{{ $catName }}</h2>
            <span class="count">{{ number_format($total) }}{{ $more ? '+' : '' }} spots{{ $q !== '' ? " matching “{$q}”" : '' }}</span>
            @if ($resolution.$source.$lang.$maxage !== '')<button class="link" wire:click="clearFilters">Clear filters</button>@endif
            <label class="sortsel">Sort
                <select wire:model.live="sort">
                    <option value="date">Date</option><option value="title">Title</option><option value="size">Size</option><option value="rating">Rating</option><option value="grabs">Grabs</option>
                </select>
            </label>
        </div>
        @if (! $rows)
            <p class="empty">No spots here. Add groups on the Admin tab and let the scanner run, or loosen the filters.</p>
        @else
            <table class="spots">
                <thead>
                <tr>
                    <th class="c-cat">Cat</th>
                    <th><button class="sort" wire:click="sortBy('title')">Title{{ $sort === 'title' ? ($order === 'asc' ? ' ▲' : ' ▼') : '' }}</button></th>
                    <th class="c-genre">Genre</th><th class="c-poster">Poster</th>
                    <th><button class="sort" wire:click="sortBy('date')">Date{{ $sort === 'date' ? ($order === 'asc' ? ' ▲' : ' ▼') : '' }}</button></th>
                    <th><button class="sort" wire:click="sortBy('size')">Size{{ $sort === 'size' ? ($order === 'asc' ? ' ▲' : ' ▼') : '' }}</button></th>
                    <th class="c-act"><span class="sr">Actions</span></th>
                </tr>
                </thead>
                <tbody>
                @foreach ($rows as $r)
                    <tr wire:key="r-{{ $r['guid'] }}" @class(['sel' => $open === $r['guid']])>
                        <td class="c-cat"><span class="cat {{ Format::cat($r['category'])[1] }}">{{ Format::cat($r['category'])[0] }}</span></td>
                        <td class="c-title" title="{{ $r['name'] }}" wire:click="show('{{ $r['guid'] }}')">
                            <div class="t1">
                                <button class="titlebtn">{{ Format::title($r) }}</button>
                                @if ($r['rating'])<span class="rating">★ {{ $r['rating'] }}</span>
                                @elseif ($r['spot_rating'])<span class="rating" title="Spotnet rating">★ {{ $r['spot_rating'] }}</span>@endif
                                @if ($r['spot_comments'])<span class="spotmeta" title="Spotnet comments">💬 {{ $r['spot_comments'] }}</span>@endif
                                @if ($r['spot_reports'])<span class="spotmeta bad" title="Reported as spam">⚠ {{ $r['spot_reports'] }}</span>@endif
                                <span class="tags">@foreach (Format::tags($r) as [$tag, $class])<span class="tag {{ $class }}">{{ $tag }}</span>@endforeach</span>
                            </div>
                            @if ($r['title'])<div class="t2">{{ $r['name'] }}</div>@endif
                        </td>
                        <td class="c-genre">{{ $r['genres'] }}</td>
                        <td class="c-poster">{{ $r['poster'] }}</td>
                        <td class="c-date">{{ Format::date($r['posted']) }}</td>
                        <td class="c-size">{{ Format::size($r['size']) }}</td>
                        <td class="c-act">
                            <a class="nzb" href="/api?t=get&id={{ $r['guid'] }}&apikey={{ urlencode($apiKey) }}" title="Download NZB">NZB</a>
                            @if ($downloader)
                                @include('livewire.send', ['guid' => $r['guid'], 'small' => true])
                            @endif
                        </td>
                    </tr>
                @endforeach
                </tbody>
            </table>
        @endif
        @if (count($rows) < $total || $more)
            @if ($shown < 2000)
                <button class="more" wire:click="more" wire:loading.attr="disabled">Show more</button>
            @else
                <p class="count">Narrow the search or filters to see older spots.</p>
            @endif
        @endif
    </main>

    @if ($panel)
        @include('livewire.panel', ['r' => $panel])
    @endif
</div>
