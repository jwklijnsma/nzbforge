<?php

namespace App\Services;

use App\Support\Text;
use App\Support\Time;

final class Nzb
{
    private const HEAD = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        ."<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n";

    /**
     * The release as NZB XML: every value is escaped, and anything that is not a plain message id or number
     * is dropped instead of being written out.
     */
    public static function build(array $rel): string
    {
        $max = config('nzbforge.nzb_max_segments');
        $ts = Time::ts($rel['posted']);
        $num = fn ($v, int $d = 0) => is_numeric($v) ? max(0, (int) $v) : $d;
        $out = [self::HEAD, '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'];
        $segments = 0;
        foreach ($rel['files_data'] as $fd) {
            // Spots keep the subject, poster, date and groups of their own NZB
            $subject = ($fd['subject'] ?? null) ?: "{$rel['name']} - \"{$fd['name']}\" yEnc (1/".$num($fd['total']).')';
            $out[] = '<file poster="'.Text::xml(($fd['poster'] ?? null) ?: $rel['poster']).'" date="'.($num($fd['date'] ?? $ts, $ts) ?: $ts)
                .'" subject="'.Text::xml($subject).'"><groups>';
            foreach (($fd['groups'] ?? null) ?: [$rel['group_name']] as $g) {
                $out[] = '<group>'.Text::xml($g).'</group>';
            }
            $out[] = '</groups><segments>';
            foreach ($fd['parts'] as [$n, $msgid, $bytes]) {
                $msgid = trim(trim((string) $msgid), '<>');
                // no whitespace, angle brackets or control characters: never written into the document
                if (! preg_match('/^[^\s<>\x00-\x1f\x7f]{1,512}$/uD', $msgid)) {
                    continue;
                }
                if (++$segments > $max) {
                    throw new \InvalidArgumentException("NZB has more than $max segments");
                }
                $out[] = '<segment bytes="'.$num($bytes).'" number="'.$num($n, 1).'">'.Text::xml($msgid).'</segment>';
            }
            $out[] = '</segments></file>';
        }
        $out[] = "</nzb>\n";

        return implode('', $out);
    }

    /** ASCII-only file name without quotes, slashes or control characters. */
    public static function safeFilename(?string $name, string $ext = '.nzb'): string
    {
        $base = substr(trim(preg_replace('/[^A-Za-z0-9._ ()\[\]+-]/u', '_', Text::utf8((string) $name)), ' .'), 0, 150);

        return ($base ?: 'release').$ext;
    }

    /** A plain ASCII fallback plus the real name as RFC 6266 filename*. */
    public static function contentDisposition(?string $name, string $ext = '.nzb'): string
    {
        $real = Text::cut(str_replace(["\r", "\n"], '', Text::xmlSafe($name ?: 'release')), 150).$ext;

        return 'attachment; filename="'.self::safeFilename($name, $ext).'"; filename*=UTF-8\'\''.rawurlencode($real);
    }
}
