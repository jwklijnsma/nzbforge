<?php

namespace App\Spotnet;

/** Spotnet's RSA signatures and hashcash (Spotweb: Services_Signing). */
final class Signatures
{
    private const SHA1_INFO = "\x30\x21\x30\x09\x06\x05\x2b\x0e\x03\x02\x1a\x05\x00\x04\x14";

    // Keys and signatures come from anyone who posts to the groups, and the cost grows with their size.
    // Spotnet's own keys are 384 bits; this leaves room for much larger user keys but nothing that ties up a worker.
    private const MAX_MODULUS_BYTES = 512;

    private const MAX_EXPONENT_BYTES = 8;

    /** Spotnet's header-safe base64 ('-s' for '/', '-p' for '+', no padding) -> normal base64. */
    public static function unprepare(string $s): string
    {
        if (strlen($s) % 4) {
            $s .= str_repeat('=', 4 - strlen($s) % 4);
        }

        return str_replace(['-s', '-p'], ['/', '+'], $s);
    }

    /** Lenient base64: other characters and wrong padding are ignored. */
    public static function b64(?string $s): string
    {
        $s = preg_replace('/[^A-Za-z0-9+\/]/', '', (string) $s);
        if (strlen($s) % 4 === 1) {
            $s = substr($s, 0, -1);
        }

        return (string) base64_decode($s);
    }

    /** RSA PKCS#1 v1.5 with SHA-1. */
    public static function verify(string $message, string $signature, string $modulus, string $exponent = 'AQAB'): bool
    {
        if (strlen($modulus) > 2 * self::MAX_MODULUS_BYTES || strlen($exponent) > 2 * self::MAX_EXPONENT_BYTES
            || strlen($signature) > 2 * self::MAX_MODULUS_BYTES) {
            return false; // too big to be a real key: not even decoded
        }
        [$sig, $n, $e] = [self::b64($signature), self::b64($modulus), self::b64($exponent)];
        if ($sig === '' || $n === '' || $e === '') {
            return false;
        }
        $n = ltrim($n, "\0");
        $k = strlen($n);
        if (! $k || $k > self::MAX_MODULUS_BYTES || strlen(ltrim($e, "\0")) > self::MAX_EXPONENT_BYTES || strlen(ltrim($sig, "\0")) > $k) {
            return false;
        }
        [$ni, $si, $ei] = [gmp_import($n), gmp_import($sig), gmp_import($e)];
        if (gmp_cmp($si, $ni) >= 0) {
            return false;
        }
        $em = str_pad(gmp_export(gmp_powm($si, $ei, $ni)), $k, "\0", STR_PAD_LEFT);
        $t = self::SHA1_INFO.sha1($message, true);
        $pad = $k - 3 - strlen($t);

        return $pad >= 8 && hash_equals("\x00\x01".str_repeat("\xff", $pad)."\x00".$t, $em);
    }

    public static function hashcash(string $msgid): bool
    {
        return str_starts_with(sha1("<$msgid>"), '0000');
    }

    public static function spotterId(string $pubkey): string
    {
        return str_replace(['/', '+', '='], '', base64_encode(pack('V', crc32(self::b64($pubkey)))));
    }
}
