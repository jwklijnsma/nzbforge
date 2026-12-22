<?php

namespace App\Services;

use Illuminate\Support\Facades\DB;

final class Users
{
    private const PLACEHOLDERS = ['change-me', 'changeme', 'replace-me', 'your-key', 'example'];

    public static function byKey(string $key): ?object
    {
        return $key === '' ? null : DB::table('users')->where('api_key', $key)->first();
    }

    public static function create(string $name, bool $admin = false, ?string $key = null): string
    {
        $key ??= bin2hex(random_bytes(16));
        DB::table('users')->insert(['username' => $name, 'api_key' => $key, 'is_admin' => $admin]);

        return $key;
    }

    /** Why ADMIN_KEY can't be used as the first admin's API key (null when it is fine). */
    public static function adminKeyProblem(string $key): ?string
    {
        if (strlen($key) < 12) {
            return 'is shorter than 12 characters';
        }
        foreach (self::PLACEHOLDERS as $p) {
            if (str_starts_with(strtolower($key), $p)) {
                return 'is still the placeholder from the example file';
            }
        }

        return null;
    }

    /** The admin user of a brand new database. Returns the message to print, or null. */
    public static function ensureAdmin(): ?string
    {
        if (DB::table('users')->exists()) {
            return null;
        }
        $key = config('nzbforge.admin_key');
        if ($key !== '' && ($problem = self::adminKeyProblem($key))) {
            // A key from the example file is public knowledge: refuse it instead of creating an admin with it
            throw new \RuntimeException("ADMIN_KEY $problem. Set a long random value (for example: openssl rand -hex 16) or remove ADMIN_KEY to have one generated.");
        }
        $created = self::create('admin', true, $key ?: null);

        // A generated key is shown once, here; a key you set yourself is never written to the log
        return $key === '' ? "[nzbforge] created admin user, API key: $created" : '[nzbforge] created admin user with the API key from ADMIN_KEY';
    }
}
