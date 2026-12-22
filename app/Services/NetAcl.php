<?php

namespace App\Services;

use Illuminate\Http\Request;
use Illuminate\Support\Facades\Log;
use Symfony\Component\HttpFoundation\IpUtils;

/**
 * IP allowlist for API keys (NZBFORGE_API_ALLOWED_IPS): while set, a request with an API key is refused unless it
 * comes from a listed address or network. A browser signed in through single sign-on is not checked.
 */
final class NetAcl
{
    /** The usable entries; a typo is logged and skipped, never silently widened. */
    public static function networks(string $raw): array
    {
        $nets = [];
        foreach (explode(',', str_replace(';', ',', $raw)) as $part) {
            if (($part = trim($part)) === '') {
                continue;
            }
            [$ip, $mask] = explode('/', $part, 2) + [1 => null];
            $max = filter_var($ip, FILTER_VALIDATE_IP, FILTER_FLAG_IPV6) ? 128 : 32;
            if (! filter_var($ip, FILTER_VALIDATE_IP) || ($mask !== null && (! ctype_digit($mask) || $mask > $max))) {
                Log::warning("NZBFORGE_API_ALLOWED_IPS: ignoring '$part' (not an IP address or network)");

                continue;
            }
            $nets[] = $part;
        }

        return $nets;
    }

    public static function clientIp(Request $request): string
    {
        if (config('nzbforge.api.trust_proxy')) {
            // the last entry is the one the proxy itself added; earlier ones can be forged
            $parts = explode(',', (string) $request->headers->get('x-forwarded-for'));
            if ($last = trim(end($parts))) {
                return $last;
            }
        }

        // behind a proxy listed in FORWARDED_ALLOW_IPS this is the address it reports, else the peer itself
        return (string) $request->ip();
    }

    public static function allows(string $ip): bool
    {
        $raw = trim(config('nzbforge.api.allowed_ips'));
        if ($raw === '') {
            return true;
        }
        if (! filter_var($ip, FILTER_VALIDATE_IP)) {
            return false;
        }
        if (preg_match('/^::ffff:(\d+\.\d+\.\d+\.\d+)$/i', $ip, $m)) {
            $ip = $m[1];
        }
        $nets = self::networks($raw); // only unusable entries: nobody is let in

        return $nets && IpUtils::checkIp($ip, $nets);
    }
}
