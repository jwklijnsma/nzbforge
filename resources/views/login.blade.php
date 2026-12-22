<!doctype html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>nzbforge — sign in</title>
    <link rel="stylesheet" href="/app.css">
</head>
<body>
<main class="signin">
    <h1>nzbforge</h1>
    @if ($sso)
        {{-- With single sign-on on, the API key is not a way into the web page (keys stay valid for Prowlarr and scripts) --}}
        <p><a class="btn" href="/auth/login">Sign in with single sign-on</a></p>
    @else
        <p>Enter your API key to search the index.</p>
        <form method="post" action="/login">
            @csrf
            <input type="password" name="api_key" placeholder="API key" aria-label="API key" required autofocus>
            <button type="submit">Sign in</button>
        </form>
    @endif
    @error('api_key')<p class="error">{{ $message }}</p>@enderror
</main>
</body>
</html>
