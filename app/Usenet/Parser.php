<?php

namespace App\Usenet;

use App\Support\Text;

/** Subject parsing and release classification. */
final class Parser
{
    private const FILE_RE = '/"(?P<file>[^"]+)"\s*yEnc\s*\((?P<n>\d+)\/(?P<t>\d+)\)/iu';

    private const SET_RE = '/[\[\(]\s*(\d+)\s*\/\s*(\d+)\s*[\]\)]/u';

    private const STRIP = [
        '/\.vol\d+[+-]\d+\.par2$/iD',
        '/\.par2$/iD',
        '/\.part\d+\.rar$/iD',
        '/\.(rar|r\d{2}|\d{3}|zip|7z|nfo|nzb|sfv|srr|mkv|mp4|avi|m4v|iso|flac|mp3|epub|pdf)$/iD',
    ];

    public const TV_RE = '/\bS(\d{1,2})[ ._-]?E(\d{1,3})\b|\b(\d{1,2})x(\d{2,3})\b/iu';

    private const SEASON_RE = '/\bS(\d{1,2})\b/iu';

    private const YEAR_RE = '/\b(19|20)\d{2}\b/u';

    public const UHD_RE = '/2160p|\b4k\b|\buhd\b/iu';

    public const HD_RE = '/720p|1080[pi]/iu';

    private const VIDEO_RE = '/blu-?ray|web-?dl|webrip|hdtv|dvdrip|bdrip|x26[45]|h\.?26[45]|hevc|remux/iu';

    private const LOSSLESS_RE = '/\bflac\b|\balac\b/iu';

    private const MP3_RE = '/\bmp3\b|\b320kbps\b/iu';

    private const RESOLUTION = ['2160p' => '2160p|\b4k\b|\buhd\b', '1080p' => '1080[pi]', '720p' => '720p', '576p' => '576[pi]', '480p' => '480[pi]'];

    private const SOURCE = ['Remux' => '\bremux\b', 'BluRay' => 'blu-?ray|\bbd(rip|r|25|50|66|100)?\b|\bbrrip\b|\bbdmv\b', 'WEBRip' => 'web-?rip', 'WEB-DL' => 'web-?dl|\bweb\b|\b(amzn|nf|dsnp|hmax|atvp|vrt|npo|videoland)\b', 'HDTV' => '\b(hdtv|pdtv|dvb|sdtv)\b', 'DVD' => '\bdvd(rip|r|5|9)?\b', 'CAM' => '\b(hd)?(cam|ts|telesync|telecine|tc)\b'];

    private const VIDEO = ['AV1' => '\bav1\b', 'x265' => 'x\.?265|h\.?265|\bhevc\b', 'x264' => 'x\.?264|h\.?264|\bavc\b', 'XviD' => '\b(xvid|divx)\b', 'VC-1' => '\bvc-?1\b', 'MPEG-2' => '\bmpeg-?2\b'];

    private const HDR = ['Dolby Vision' => '\b(dv|dovi|dolby[ ._-]?vision)\b', 'HDR10+' => '\bhdr10(\+|plus)', 'HDR10' => '\bhdr10\b(?!\+)', 'HDR' => '\bhdr\b'];

    private const AUDIO = ['TrueHD Atmos' => 'truehd.{0,12}atmos|atmos.{0,12}truehd', 'TrueHD' => '\btruehd\b', 'DTS-HD MA' => 'dts-?hd[ ._-]?ma', 'DTS:X' => '\bdts-?x\b', 'DTS' => '\bdts(-?hd)?\b', 'DD+ Atmos' => '(ddp|dd\+|e-?ac-?3).{0,8}atmos', 'DD+' => '\bddp|\bdd\+|\be-?ac-?3\b', 'DD' => '\bdd[ ._]?[257][ ._]?[01]\b|\bac-?3\b', 'AAC' => '\baac', 'FLAC' => '\bflac\b', 'Opus' => '\bopus\b', 'MP3' => '\bmp3\b'];

    private const SUBS = ['Dutch' => '\b(nl[ ._-]?subs?|subs?[ ._-]?nl|nlsubbed|dutch[ ._-]?subs?|nl[ ._-]?subbed)\b', 'English' => '\b(eng?[ ._-]?subs?|english[ ._-]?subs?)\b', 'Multi' => '\bmulti[ ._-]?subs?\b'];

    private const LANGS = ['Dutch' => '\b(dutch|nl|nld|flemish|vlaams|nederlands)\b', 'English' => '\b(english|eng)\b', 'German' => '\b(german|ger|deutsch)\b', 'French' => '\b(french|truefrench|vff|vf)\b', 'Spanish' => '\b(spanish|spa|castellano|latino)\b', 'Italian' => '\b(italian|ita)\b', 'Multi' => '\bmulti\b'];

    private const EDITION = ['Repack' => '\b(repack|rerip)\b', 'Proper' => '\bproper\b', 'Extended' => '\bextended\b', 'Unrated' => '\bunrated\b', "Director's Cut" => '\bdirectors?[ ._-]?cut\b|\bdc\b', 'Remastered' => '\bremaster(ed)?\b', 'IMAX' => '\bimax\b', '3D' => '\b3d\b', 'Complete' => '\bcomplete\b'];

    private const BOOK_EXT = ['epub', 'mobi', 'azw3', 'azw', 'cbr', 'cbz', 'pdf'];

    private const CONSOLE_EXT = ['nsp', 'xci', 'pkg', 'wbfs', 'nsz'];

    private const APP_EXT = ['exe', 'msi', 'dmg', 'pkg', 'apk'];

    private static array $bases = [];

    private static function stripExt(string $name): string
    {
        foreach (self::STRIP as $rx) {
            $new = preg_replace($rx, '', $name);
            if ($new !== $name) {
                return $new;
            }
        }

        return $name;
    }

    private static function baseOf(string $file): string
    {
        if (isset(self::$bases[$file])) { // every part of a file has the same name
            return self::$bases[$file];
        }
        if (count(self::$bases) > 65536) {
            self::$bases = [];
        }

        return self::$bases[$file] = trim(self::stripExt(self::stripExt($file)), ' .-_');
    }

    /** [file, part, parts_total, set_total, base] of a yEnc file subject, or null. */
    public static function subject(string $subject): ?array
    {
        if (! preg_match(self::FILE_RE, $subject, $m, PREG_OFFSET_CAPTURE) || (int) $m['t'][0] === 0) {
            return null;
        }
        $set = preg_match(self::SET_RE, substr($subject, 0, $m[0][1]), $s) ? (int) $s[2] : null;
        $base = self::baseOf($m['file'][0]);
        if ($base === '') {
            return null;
        }

        return ['file' => $m['file'][0], 'part' => (int) $m['n'][0], 'parts_total' => (int) $m['t'][0], 'set_total' => $set, 'base' => $base];
    }

    public static function searchName(string $name): string
    {
        return trim(mb_strtolower(preg_replace('/[._\-]+/', ' ', $name)));
    }

    /** [category, season, episode]; episode null = season pack / not TV. */
    public static function classify(string $name): array
    {
        $res = preg_match(self::UHD_RE, $name) ? 'UHD' : (preg_match(self::HD_RE, $name) ? 'HD' : 'SD');
        $tv = ['SD' => 5030, 'HD' => 5040, 'UHD' => 5045][$res];
        $movie = ['SD' => 2030, 'HD' => 2040, 'UHD' => 2045][$res];
        if (preg_match(self::TV_RE, $name, $m)) {
            [$s, $e] = $m[1] !== '' ? [$m[1], $m[2]] : [$m[3], $m[4]];

            return [$tv, (int) $s, (int) $e];
        }
        if (preg_match(self::SEASON_RE, $name, $sm) && preg_match(self::VIDEO_RE, $name)) {
            return [$tv, (int) $sm[1], null];
        }
        if (preg_match(self::YEAR_RE, $name) && (preg_match(self::VIDEO_RE, $name) || $res !== 'SD')) {
            return [$movie, null, null];
        }
        if (preg_match(self::LOSSLESS_RE, $name)) {
            return [3040, null, null];
        }
        if (preg_match(self::MP3_RE, $name)) {
            return [3010, null, null];
        }

        return [7000, null, null];
    }

    /** 'Show.Name.S02E05...' -> ['Show Name', null]; 'Some.Movie.2021...' -> ['Some Movie', 2021]. */
    public static function extractTitle(string $name): array
    {
        $year = null;
        $cut = strlen($name);
        $tv = preg_match(self::TV_RE, $name, $m, PREG_OFFSET_CAPTURE) || preg_match(self::SEASON_RE, $name, $m, PREG_OFFSET_CAPTURE);
        if ($tv) {
            $cut = $m[0][1];
        } elseif (preg_match_all(self::YEAR_RE, $name, $ym, PREG_OFFSET_CAPTURE)) {
            foreach ($ym[0] as [$y, $at]) {
                if ($at > 0) {
                    [$year, $cut] = [(int) $y, $at];
                    break;
                }
            }
        }
        $title = trim(preg_replace('/[._]+/', ' ', substr($name, 0, $cut)), ' -');
        if ($tv && preg_match('/\s((?:19|20)\d{2})$/D', $title, $ty, PREG_OFFSET_CAPTURE)) {
            $year = (int) $ty[1][0];
            $title = trim(substr($title, 0, $ty[0][1]));
        }
        $title = preg_replace('/\s+/u', ' ', $title);

        return [$title === '' ? null : $title, $year];
    }

    private static function first(array $table, string $s): ?string
    {
        foreach ($table as $label => $rx) {
            if (preg_match("/$rx/iu", $s)) {
                return (string) $label;
            }
        }

        return null;
    }

    private static function matching(array $table, string $s): array
    {
        return array_values(array_map('strval', array_keys(array_filter($table, fn ($rx) => preg_match("/$rx/iu", $s)))));
    }

    /** Resolution, source, codecs, languages... from a release name. */
    public static function releaseInfo(string $name): array
    {
        $s = str_replace('_', '.', $name);
        $noSubs = $s;
        foreach (self::SUBS as $rx) {
            $noSubs = preg_replace("/$rx/iu", ' ', $noSubs) ?? $noSubs; // "NL.Subs" is a subtitle, not the spoken language
        }
        $hdr = self::matching(self::HDR, $s);
        if (in_array('HDR10+', $hdr, true)) {
            $hdr = array_values(array_diff($hdr, ['HDR10']));
        }
        if (in_array('HDR', $hdr, true) && count($hdr) > 1 && array_filter($hdr, fn ($h) => str_starts_with($h, 'HDR10'))) {
            $hdr = array_values(array_diff($hdr, ['HDR']));
        }
        $group = null;
        if (preg_match('/-([A-Za-z0-9]{2,20})$/D', $s, $m)
            && ! preg_match('/^(\d+|S\d+E\d+|\d{3,4}p|x26[45]|h26[45]|flac|mp3|web|aac|dts|atmos|hevc|avc)$/iD', $m[1])) {
            $group = $m[1];
        }
        $join = fn (array $a) => $a ? implode(', ', $a) : null;

        return [
            'resolution' => self::first(self::RESOLUTION, $s),
            'source' => self::first(self::SOURCE, $s),
            'video_codec' => self::first(self::VIDEO, $s),
            'hdr' => $join($hdr),
            'audio' => self::first(self::AUDIO, $s),
            'languages' => $join(self::matching(self::LANGS, $noSubs)),
            'subtitles' => $join(self::matching(self::SUBS, $s)),
            'edition' => $join(self::matching(self::EDITION, $s)),
            'release_group' => $group,
        ];
    }

    /** Categories classify() doesn't know (games, apps, books, erotica). */
    public static function classifyExtra(string $name, array $exts = []): ?int
    {
        $exts = array_map('strtolower', $exts);
        $is = fn (string $rx) => preg_match("/$rx/iu", $name) === 1;

        return match (true) {
            $is('\bxxx\b|\bporn\b') => 6000,
            $is('\b(audiobook|luisterboek)\b') => 3030,
            (bool) array_intersect($exts, self::BOOK_EXT) || $is('\b(e-?book|epub|mobi|azw3|retail ebook)\b') => 7020,
            (bool) array_intersect($exts, self::CONSOLE_EXT) || $is('\b(nsw|switch|ps[345]|psv|xbox(one|360|series)?|wii ?u?|3ds|nds)\b') => 1000,
            $is('-(codex|plaza|skidrow|rune|tenoke|flt|doge|empress|razor1911|tinyiso|darksiders|hoodlum|reloaded|prophet|elamigos|fitgirl|dodi)$|\bgog\b|\bfitgirl\b|\belamigos\b') => 4050,
            $is('\b(macos|mac ?os ?x|osx)\b') => 4030,
            (bool) array_intersect($exts, self::APP_EXT) || $is('\b(x64|x86|win(dows)?(32|64)?|multilingual|portable|keygen|incl|retail|activator)\b|\bv\d+(\.\d+){1,3}\b') => 4000,
            default => null,
        };
    }

    /** classify() plus the extra Spotweb-style categories for anything that would end up in Other. */
    public static function categorize(string $name, array $exts = []): array
    {
        [$cat, $season, $episode] = self::classify($name);
        if (preg_match('/\bxxx\b|\bporn\b/iu', $name)) {
            return [6000, null, null];
        }
        if ($cat === 7000) {
            $cat = self::classifyExtra($name, $exts) ?? 7000;
        }

        return [$cat, $season, $episode];
    }

    public static function fileExts(?array $filesData): array
    {
        $out = [];
        foreach ($filesData ?? [] as $f) {
            $n = strtolower($f['name']);
            if (str_contains($n, '.') && ! preg_match('/\.(par2|sfv|nfo|nzb)$/D', $n)) {
                $ext = substr($n, strrpos($n, '.') + 1);
                if (! preg_match('/^(r\d\d|\d{3}|rar|zip|7z)$/D', $ext)) {
                    $out[$ext] = $ext;
                }
            }
        }

        return array_map('strval', array_values($out));
    }
}
