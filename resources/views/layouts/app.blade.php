<!doctype html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>nzbforge</title>
    <link rel="stylesheet" href="/app.css">
    @livewireStyles
</head>
<body>
<div class="app">
    <header class="topbar">
        <a class="logo" href="/">nzb<b>forge</b></a>
        <form class="topsearch" action="/" method="get" role="search">
            <input name="q" value="{{ $q }}" placeholder="Search spots" aria-label="Search spots">
            <button type="submit">Search</button>
        </form>
        <livewire:job-pill />
        <nav>
            <a href="/" @class(['on' => $tab === 'spots'])>Spots</a>
            @if ($user->is_admin)<a href="/admin" @class(['on' => $tab === 'admin'])>Admin</a>@endif
            <form method="post" action="/logout">@csrf<button type="submit">Sign out ({{ $user->username }})</button></form>
        </nav>
    </header>
    {{ $slot }}
</div>
@livewireScripts
</body>
</html>
