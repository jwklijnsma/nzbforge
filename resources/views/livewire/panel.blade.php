@use('App\Support\Format')
@php
    $movie = $r['category'] >= 2000 && $r['category'] < 3000;
    $rows = array_filter([
        'Category' => $r['category_name'],
        'Genre' => $r['genres'],
        'Year' => $r['year'],
        'Rating' => $r['rating'] ? "★ {$r['rating']} / 10" : null,
        'Spot rating' => $r['spot_rating'] ? "★ {$r['spot_rating']} / 10 ({$r['spot_comments']} comment".($r['spot_comments'] == 1 ? '' : 's').')' : null,
        'Tag' => $r['spot_tag'],
        'Spam reports' => $r['spot_reports'],
        'Resolution' => $r['resolution'],
        'Source' => $r['source'],
        'Video' => implode(', ', array_filter([$r['video_codec'], $r['hdr']])),
        'Audio' => $r['audio'],
        'Language' => $r['languages'],
        'Subtitles' => $r['subtitles'],
        'Edition' => $r['edition'],
        'Size' => $r['spot'] && ! $r['file_list'] ? Format::size($r['size']) : Format::size($r['size'])." in {$r['files']} file".($r['files'] === 1 ? '' : 's'),
        'Release group' => $r['release_group'],
        'Poster' => $r['spotter_id'] ? "{$r['poster']} ({$r['spotter_id']})" : $r['poster'],
        'Newsgroup' => $r['group'],
        'Posted' => Format::full($r['posted']),
        'Grabs' => $r['grabs'],
    ], fn ($v) => $v !== null && $v !== '');
    $links = array_filter([
        'Website' => Format::url($r['website']),
        'IMDb' => $r['imdbid'] ? "https://www.imdb.com/title/".urlencode($r['imdbid'])."/" : null,
        'TMDB' => $r['tmdbid'] && ! str_contains((string) $r['website'], 'themoviedb') ? "https://www.themoviedb.org/movie/{$r['tmdbid']}" : null,
        'TheTVDB' => $r['tvdbid'] ? "https://thetvdb.com/dereferrer/series/{$r['tvdbid']}" : null,
    ]);
    $title = $r['title'].Format::episode($r).($r['year'] && $movie ? " ({$r['year']})" : '');
@endphp
<div class="scrim" wire:click.self="close" wire:keydown.escape.window="close" wire:key="panel-{{ $r['guid'] }}">
    <aside class="panel" role="dialog" aria-label="Spot details">
        <div class="panelbar {{ Format::cat($r['category'])[1] }}">
            <span>{{ $r['category_name'] }}</span>
            <button class="close" wire:click="close" aria-label="Close">✕</button>
        </div>
        <div class="panelbody">
            <h2>{{ $title }}</h2>
            <p class="rel">{{ $r['name'] }}</p>
            <div class="spot">
                @if (Format::url($r['poster_url']))
                    <img src="{{ Format::url($r['poster_url']) }}" alt="Poster for {{ $r['title'] }}" referrerpolicy="no-referrer">
                @else
                    <div class="noposter"><span class="cat {{ Format::cat($r['category'])[1] }}">{{ Format::cat($r['category'])[0] }}</span></div>
                @endif
                <table class="info"><tbody>
                @foreach ($rows as $k => $v)<tr><th>{{ $k }}</th><td>{{ $v }}</td></tr>@endforeach
                @if ($links)
                    <tr><th>Links</th><td class="links">@foreach ($links as $label => $url)<a href="{{ $url }}" target="_blank" rel="noopener noreferrer">{{ $label }}</a>@endforeach</td></tr>
                @endif
                </tbody></table>
            </div>
            <div class="actions">
                <a class="btn" href="/api?t=get&id={{ $r['guid'] }}&apikey={{ urlencode($apiKey) }}">Download NZB</a>
                @if ($downloader)
                    @include('livewire.send', ['guid' => $r['guid'], 'small' => false])
                @endif
            </div>
            <h3>Description</h3>
            @if ($r['spot_description'])<p class="overview spotdesc">{{ $r['spot_description'] }}</p>@endif
            @if ($r['overview'])<p class="overview">{{ $r['overview'] }}</p>
            @elseif (! $r['spot_description'])<p class="empty">No description yet. TV and movie spots are looked up a few minutes after they're indexed{{ $movie ? ' (movies need TMDB_API_KEY)' : '' }}.</p>@endif
            @if ($r['nfo'])
                <details><summary>NFO</summary><pre class="nfo">{{ $r['nfo'] }}</pre></details>
            @endif
            @if ($r['spot'])
                <h3>Comments{{ $r['comments'] ? ' ('.count($r['comments']).')' : '' }}</h3>
                @if (! $r['comments'])<p class="empty">No comments yet.</p>
                @else
                    <ul class="comments">
                        @foreach ($r['comments'] as $c)
                            <li><div class="chead"><b>{{ $c['poster'] }}</b>@if ($c['rating'])<span class="rating">★ {{ $c['rating'] }}</span>@endif<span class="count">{{ Format::date($c['posted']) }}</span></div><p>{{ $c['body'] }}</p></li>
                        @endforeach
                    </ul>
                @endif
            @endif
            <h3>Files</h3>
            @if ($r['spot'] && ! $r['file_list'])<p class="empty">The NZB of this spot is fetched from Usenet the first time it is downloaded or sent.</p>@endif
            <table class="files">
                <thead><tr><th>Name</th><th>Parts</th><th>Size</th></tr></thead>
                <tbody>
                @foreach ($r['file_list'] as $f)
                    <tr @class(['incomplete' => $f['parts'] < $f['total']])><td class="name">{{ $f['name'] }}</td><td>{{ $f['parts'] }}/{{ $f['total'] }}</td><td>{{ Format::size($f['size']) }}</td></tr>
                @endforeach
                </tbody>
            </table>
        </div>
    </aside>
</div>
