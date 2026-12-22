<?php

namespace App\Support;

use App\Nntp\NntpException;
use Illuminate\Support\Facades\Log;

/**
 * Errors the app raises itself carry text meant for the user. Anything else (socket, TLS, parser errors) can
 * carry provider host names or internals, so it is logged and the client gets a generic message.
 */
final class Errors
{
    public static function public(\Throwable $e, string $fallback): string
    {
        $own = in_array($e::class, [\RuntimeException::class, \InvalidArgumentException::class, NntpException::class], true);
        if ($own) {
            return Text::cut($e->getMessage(), 200);
        }
        Log::warning("$fallback: ".$e::class.': '.$e->getMessage());

        return $fallback;
    }
}
