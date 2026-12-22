<?php

namespace Tests\Support;

/** A small RSA key for building signed Spotnet articles, in Spotnet's header-safe base64. */
final class Rsa
{
    public readonly \GMP $n;

    private readonly \GMP $d;

    private readonly int $k;

    public function __construct()
    {
        do {
            $p = gmp_nextprime(gmp_import("\xc0".random_bytes(31)));
            $q = gmp_nextprime(gmp_import("\xc0".random_bytes(31)));
            $phi = gmp_mul(gmp_sub($p, 1), gmp_sub($q, 1));
        } while (gmp_cmp(gmp_gcd(65537, $phi), 1) !== 0);
        $this->n = gmp_mul($p, $q);
        $this->d = gmp_invert(65537, $phi);
        $this->k = strlen(gmp_export($this->n));
    }

    public function modulus(): string
    {
        return base64_encode(gmp_export($this->n));
    }

    public function sign(string $message): string
    {
        $t = hex2bin('3021300906052b0e03021a05000414').sha1($message, true);
        $em = "\x00\x01".str_repeat("\xff", $this->k - 3 - strlen($t))."\x00".$t;

        return base64_encode(str_pad(gmp_export(gmp_powm(gmp_import($em), $this->d, $this->n)), $this->k, "\0", STR_PAD_LEFT));
    }

    public static function prepare(string $b64): string
    {
        return str_replace(['/', '+'], ['-s', '-p'], rtrim($b64, '='));
    }

    /** [subject, from, msgid] of a self-signed (keyid 7) spot. */
    public function spot(string $title, string $subcats = 'a09b11c02d04z00'): array
    {
        for ($i = 0; ! str_starts_with(sha1('<'.($msgid = "spot{$i}x@spot.net").'>'), '0000'); $i++) {
        }
        $head = "17{$subcats}.1234567.abcd.1764504000.x.y";
        $left = self::prepare($this->modulus()).'.'.self::prepare($this->sign("<$msgid>"));

        return [$title, "Spotter <$left@$head.".self::prepare($this->sign($title.$head.'Spotter')).'>', $msgid];
    }
}
