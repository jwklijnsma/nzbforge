<?php

namespace App\Spotnet;

use App\Support\Text;
use App\Support\Time;
use App\Usenet\Parser;

/** Spot headers, full spots and NZB articles. All header strings are raw bytes. */
final class SpotParser
{
    // Spotnet's public keys (Spotweb: createRsaKeys). Key 2 signs moderator messages.
    public const RSA_KEYS = [
        2 => 'ys8WSlqonQMWT8ubG0tAA2Q07P36E+CJmb875wSR1XH7IFhEi0CCwlUzNqBFhC+P',
        3 => 'uiyChPV23eguLAJNttC/o0nAsxXgdjtvUvidV2JL+hjNzc4Tc/PPo2JdYvsqUsat',
        4 => '1k6RNDVD6yBYWR6kHmwzmSud7JkNV4SMigBrs+jFgOK5Ldzwl17mKXJhl+su/GR9',
    ];

    private const COMMANDS = ['delete', 'dispose', 'remove'];

    private const TRIM = " \t\n\r\0\x0b"; // PHP's trim(): the signature is over the trimmed title

    private const GENRES = ['Action', 'Adventure', 'Animation', 'Cabaret', 'Comedy', 'Crime', 'Documentary', 'Drama', 'Family',
        'Fantasy', 'Arthouse', 'Television', 'Horror', 'Music', 'Musical', 'Mystery', 'Romance', 'Science Fiction', 'Sport',
        'Short movie', 'Thriller', 'War', 'Western'];

    public const MAX_NZB = 33554432;

    private static function int(?string $s, int $default = 0): int
    {
        return preg_match('/^\s*-?\d+/', (string) $s, $m) ? (int) $m[0] : $default;
    }

    /** 'a09b04c00d05d11z01' -> ['a' => [9], 'b' => [4], ...] */
    public static function subcats(string $s): array
    {
        preg_match_all('/([abcdz])(\d+)/', strtolower($s), $m, PREG_SET_ORDER);
        $out = [];
        foreach ($m as [, $letter, $num]) {
            $out[$letter][] = (int) $num;
        }

        return $out;
    }

    /**
     * Spot overview -> array, or null when it isn't a (verifiable) spot.
     * From: Nick <[KEY or RANDOM][.USERSIGNATURE]@[CAT][KEYID][SUBCATS].[SIZE].[RANDOM].[DATE].[...].[SIGNATURE]>
     */
    public static function header(string $subject, string $from, string $msgid): ?array
    {
        $lt = strpos($from, '<');
        if ($lt === false) {
            return null;
        }
        $parts = explode('@', substr($from, $lt + 1, -1));
        if (count($parts) < 2) {
            return null;
        }
        $header = $parts[1];
        $sigParts = explode('.', $parts[0]);
        $pubkey = Signatures::unprepare($sigParts[0]);
        $userSig = ($sigParts[1] ?? '') !== '' ? Signatures::unprepare($sigParts[1]) : '';
        $fields = explode('.', $header);
        if (count($fields) < 6 || strlen($fields[0]) < 2) {
            return null;
        }
        if (str_contains($subject, '=?') && str_contains($subject, '?=')) {
            return null; // pre-2011 encoded subjects: not supported
        }
        $poster = substr($from, 0, max($lt - 1, 0));
        $keyid = self::int($fields[0][1]);
        if ($keyid <= 1) {
            return null; // key 1: unsigned spots from before 2011
        }
        $tmp = explode('|', $subject);
        $title = trim($tmp[0], self::TRIM);
        $tag = trim($tmp[1] ?? '', self::TRIM);
        $sign = end($fields);
        if ($title === '' || $poster === '' || $sign === '') {
            return null;
        }
        $spot = ['msgid' => $msgid, 'keyid' => $keyid, 'category' => self::int($fields[0][0]) - 1,
            'subcats' => self::subcats(substr($fields[0], 2)), 'size' => max(0, self::int($fields[1])),
            'spotterid' => '', 'personal' => false, 'verified' => false];
        $check = $title.substr($header, 0, strlen($header) - strlen($sign) - 1).$poster;
        $signature = Signatures::unprepare($sign);
        if ($keyid === 7) { // self-signed: hashcash on the message id, the spotter's own key in the header
            $spot['verified'] = Signatures::hashcash($msgid);
            if ($spot['verified'] && Signatures::verify($check, $signature, $pubkey)) {
                $spot['spotterid'] = Signatures::spotterId($pubkey);
            }
        } elseif (isset(self::RSA_KEYS[$keyid])) {
            if ($keyid === 2 && strlen($pubkey) > 50) { // a spotter removing their own spot
                $spot['personal'] = true;
                $spot['verified'] = Signatures::hashcash($msgid);
                if ($spot['verified'] && Signatures::verify($check, $signature, $pubkey)) {
                    $spot['spotterid'] = Signatures::spotterId($pubkey);
                }
            } else {
                $spot['verified'] = Signatures::verify($check, $signature, self::RSA_KEYS[$keyid]);
            }
        }
        if ($spot['verified'] && $userSig !== '' && trim($pubkey, '=') !== '') {
            // newer spots: the spotter also signed the message id with their own key
            $spot['spotterid'] = Signatures::spotterId($pubkey);
            $spot['verified'] = Signatures::verify("<$msgid>", $userSig, $pubkey);
        }
        if (! $spot['verified']) {
            return null;
        }
        $words = explode(' ', $title);
        if ($keyid === 2 && count($words) > 1 && in_array(strtolower($words[0]), self::COMMANDS, true)) {
            $spot['command'] = [strtolower($words[0]), trim($words[1], '<>')];
        }

        return $spot + ['title' => Text::fromHeader($title), 'tag' => Text::fromHeader($tag), 'poster' => Text::fromHeader($poster)];
    }

    /** Spotnet's z subcategory (0 movie, 1 series, 2 book, 3 erotica, 4 picture), derived when missing. */
    private static function type(int $hcat, array $sub): int
    {
        if (! empty($sub['z'])) {
            return $sub['z'][0];
        }
        if ($hcat !== 0) {
            return 0;
        }
        $erotic = array_merge([23, 24, 25, 26], range(72, 89));
        $z = null;
        foreach (['a', 'b', 'd'] as $letter) {
            foreach ($sub[$letter] ?? [] as $n) {
                if ($letter === 'd' && in_array($n, $erotic, true)) {
                    $z = 3;
                } elseif (($letter === 'b' && $n === 4) || ($letter === 'd' && $n === 11)) {
                    $z = 1;
                } elseif ($letter === 'a' && ($n === 5 || $n === 11)) {
                    $z = 2;
                } elseif ($letter === 'a' && ($n === 12 || $n === 13)) {
                    $z = 4;
                } else {
                    $z ??= 0;
                }
            }
        }

        return $z ?? 0;
    }

    /** Spotnet category -> Newznab category (after Spotweb's newznabapi tables). */
    public static function category(int $hcat, array $sub, string $title = ''): int
    {
        $a = $sub['a'] ?? [];
        $z = self::type($hcat, $sub);
        $has = fn (array $n) => (bool) array_intersect($a, $n);
        switch ($hcat) {
            case 0: // image
                if ($z === 2 || $has([5, 11])) {
                    return 7020;
                }
                if ($z === 3) {
                    return 6000;
                }
                if ($z === 4) {
                    return 7000;
                }
                $base = $z === 1 ? 5000 : 2000;
                if ($has([15]) || preg_match(Parser::UHD_RE, $title)) {
                    return $base + 45;
                }

                return $base + ($has([4, 6, 7, 8, 9, 14]) || preg_match(Parser::HD_RE, $title) ? 40 : 30);
            case 1: // sound
                return $z === 3 ? 3030 : ($has([2, 4, 5, 7, 8]) ? 3040 : 3010);
            case 2: // games
                return $has([0, 1, 2]) ? 4050 : ($has([13, 14, 15]) ? 4000 : 1000);
            case 3: // applications
                return $a && ! array_diff($a, [1]) ? 4030 : 4000;
        }

        return 7000;
    }

    /** Parser::releaseInfo() of the title, completed with what the spot's subcategories say. */
    public static function info(int $hcat, array $sub, string $title): array
    {
        $info = Parser::releaseInfo($title);
        if ($hcat !== 0) {
            return $info + ['genres' => null];
        }
        [$a, $b, $c] = [$sub['a'] ?? [], $sub['b'] ?? [], $sub['c'] ?? []];
        $merge = function (?string $have, array $extra) {
            $out = array_values(array_filter(explode(', ', (string) $have)));
            $out = array_merge($out, array_values(array_diff($extra, $out)));

            return $out ? implode(', ', $out) : null;
        };
        $subs = array_merge(array_intersect($c, [1, 2, 6]) ? ['Dutch'] : [], array_intersect($c, [3, 4, 7]) ? ['English'] : []);
        $langs = [];
        foreach ([11 => 'Dutch', 10 => 'English', 12 => 'German', 13 => 'French', 14 => 'Spanish', 15 => 'Asian'] as $n => $name) {
            if (in_array($n, $c, true)) {
                $langs[] = $name;
            }
        }
        $info['subtitles'] = $merge($info['subtitles'], $subs);
        $info['languages'] = $merge($info['languages'], $langs);
        $info['source'] ??= match (true) {
            in_array(11, $b, true) => 'WEB-DL', in_array(12, $b, true) => 'WEBRip', in_array(6, $a, true) => 'BluRay',
            in_array(4, $b, true) => 'HDTV', (bool) array_intersect($a, [3, 10]) => 'DVD', (bool) array_intersect($b, [0, 7, 8, 9]) => 'CAM',
            default => null,
        };
        if (! $info['resolution'] && in_array(15, $a, true)) {
            $info['resolution'] = '2160p';
        }
        $genres = [];
        foreach ($sub['d'] ?? [] as $n) {
            if (isset(self::GENRES[$n])) {
                $genres[self::GENRES[$n]] = self::GENRES[$n];
            }
        }

        return $info + ['genres' => $genres ? implode(', ', $genres) : null];
    }

    /** The releases row of a spot. */
    public static function release(array $spot, int $posted, string $group): array
    {
        $title = Text::cut($spot['title'], 512);
        [$hcat, $sub] = [$spot['category'], $spot['subcats']];
        $cat = self::category($hcat, $sub, $title);
        [$clean, $year] = Parser::extractTitle(preg_replace('/[()\[\]{}]/', ' ', $title));
        $season = $episode = null;
        if ($cat >= 5000 && $cat < 6000) {
            [, $season, $episode] = Parser::classify($title);
        }

        return [
            'guid' => sha1("spot|{$spot['msgid']}"), 'name' => $title, 'searchname' => Text::cut(Parser::searchName($title), 512),
            'group_name' => $group, 'poster' => Text::cut($spot['poster'], 255), 'posted' => Time::db($posted), 'size' => $spot['size'],
            'category' => $cat, 'season' => $season, 'episode' => $episode, 'files' => 1, 'grabs' => 0, 'files_data' => '[]',
            'title' => $clean, 'year' => $year, 'info_at' => Time::db(), 'spot_msgid' => $spot['msgid'],
            'spot_tag' => Text::cut($spot['tag'], 128) ?: null, 'spotter_id' => $spot['spotterid'] ?: null,
        ] + self::info($hcat, $sub, $title);
    }

    /** [[lowercase name, value]], folded lines joined. */
    public static function headers(array $lines): array
    {
        $out = [];
        foreach ($lines as $line) {
            if ($out && $line !== '' && ($line[0] === ' ' || $line[0] === "\t")) {
                $out[count($out) - 1][1] .= $line;
            } elseif (str_contains($line, ':')) {
                [$name, $value] = explode(':', $line, 2);
                $out[] = [strtolower(trim($name)), str_starts_with($value, ' ') ? substr($value, 1) : $value];
            }
        }

        return $out;
    }

    public static function ubb(string $text): string
    {
        $text = preg_replace('/\[br\]/i', "\n", $text);

        return trim(preg_replace('/\[\/?(b|i|u|s|center|left|right|quote|size(=\d+)?|color(=[#\w]+)?)\]/i', '', $text));
    }

    /** XML without a DTD (no entity tricks), or null. */
    public static function xml(string $xml): ?\DOMDocument
    {
        if ($xml === '' || stripos($xml, '<!ENTITY') !== false) {
            return null;
        }
        $doc = new \DOMDocument;
        $old = libxml_use_internal_errors(true);
        $ok = $doc->loadXML($xml, LIBXML_NONET | LIBXML_COMPACT | LIBXML_PARSEHUGE);
        libxml_clear_errors();
        libxml_use_internal_errors($old);

        return $ok && $doc->documentElement ? $doc : null;
    }

    /** HEAD of a spot -> description, website, image url, tag and the NZB's article ids. */
    public static function full(array $lines): array
    {
        $xml = '';
        foreach (self::headers($lines) as [$name, $value]) {
            if ($name === 'x-xml') {
                $xml .= $value;
            }
        }
        $xml = Text::fromHeader($xml);
        if (strlen($xml) > 50 * 1024) {
            return [];
        }
        $xml = str_replace(['spot.net></Segment>', 'spot.ne</Segment>'], ['spot.net</Segment>', 'spot.net</Segment>'], $xml);
        $xml = preg_replace('/[\x00-\x08\x0b\x0c\x0e-\x1f]/', '', $xml);
        foreach (['Title', 'Description', 'Image', 'Tag', 'Website'] as $name) { // some clients post unescaped text
            $xml = preg_replace("/(<$name>)(?!<!\[CDATA\[)(.*?)(<\/$name>)/is", '$1<![CDATA[$2]]>$3', $xml) ?? $xml;
        }
        $out = [];
        if ($doc = self::xml($xml)) {
            $child = function (\DOMElement $el, string $name): ?\DOMElement {
                foreach ($el->childNodes as $n) {
                    if ($n instanceof \DOMElement && $n->nodeName === $name) {
                        return $n;
                    }
                }

                return null;
            };
            $post = $child($doc->documentElement, 'Posting') ?? $doc->documentElement;
            $txt = fn (string $name) => trim((string) $child($post, $name)?->textContent);
            $out = ['description' => self::ubb($txt('Description')), 'website' => $txt('Website'), 'tag' => $txt('Tag')];
            $img = $child($post, 'Image');
            if ($img && ! $child($img, 'Segment')) {
                $out['image'] = trim($img->textContent);
            }
            $out['nzb'] = [];
            if ($nzb = $child($post, 'NZB')) {
                foreach ($nzb->childNodes as $s) {
                    if ($s instanceof \DOMElement && $s->nodeName === 'Segment' && trim($s->textContent) !== '') {
                        $out['nzb'][] = trim($s->textContent);
                    }
                }
            }
        } else {
            $out['nzb'] = [];
            if (preg_match('/<NZB>(.*?)<\/NZB>/s', $xml, $m)) {
                preg_match_all('/<Segment>([^<]+)<\/Segment>/', $m[1], $s);
                $out['nzb'] = $s[1];
            }
            $out['description'] = preg_match('/<Description>(?:<!\[CDATA\[)?(.*?)(?:\]\]>)?<\/Description>/s', $xml, $d) ? self::ubb($d[1]) : '';
        }
        foreach ($out['nzb'] as $m) {
            if (strpbrk($m, '<>') !== false) {
                $out['nzb'] = []; // one bad message id and the NZB is not used
                break;
            }
        }

        return $out;
    }

    /** Bodies of the NZB articles -> NZB XML (Spotweb: unspecialZipStr + gzinflate). */
    public static function decodeNzb(array $bodies): string
    {
        $data = implode('', array_map(fn ($lines) => implode('', $lines), $bodies));
        $data = preg_replace_callback('/=([ABCD])/', fn ($m) => ['A' => "\0", 'B' => "\r", 'C' => "\n", 'D' => '='][$m[1]], $data);
        foreach ([ZLIB_ENCODING_RAW, ZLIB_ENCODING_DEFLATE, ZLIB_ENCODING_GZIP] as $encoding) { // raw as Spotnet posts it
            $z = inflate_init($encoding);
            $out = '';
            foreach (str_split($data, 8192) as $chunk) {
                $piece = @inflate_add($z, $chunk);
                if ($piece === false) {
                    continue 2;
                }
                $out .= $piece;
                if (strlen($out) > self::MAX_NZB) {
                    throw new \InvalidArgumentException('NZB too large');
                }
            }

            return $out;
        }
        if (preg_match('/^\s*<(\?xml|nzb |!DOC)/', $data)) {
            return $data;
        }
        throw new \InvalidArgumentException('NZB could not be decoded');
    }

    /** NZB -> files_data (with the NZB's own subject, poster, date and groups per file). */
    public static function nzb(string $xml, string $defaultGroup): array
    {
        $doc = self::xml($xml) ?? throw new \InvalidArgumentException('NZB is not valid XML');
        $kids = fn (\DOMElement $el, string $name) => array_values(array_filter(iterator_to_array($el->childNodes, false),
            fn ($n) => $n instanceof \DOMElement && $n->localName === $name));
        $files = [];
        foreach ($kids($doc->documentElement, 'file') as $f) {
            $subject = $f->getAttribute('subject');
            $name = preg_match('/"([^"]+)"/', $subject, $m) ? $m[1] : $subject;
            $groups = $parts = [];
            foreach ($kids($f, 'groups') as $el) {
                foreach ($el->childNodes as $g) {
                    if ($g instanceof \DOMElement && trim($g->textContent) !== '') {
                        $groups[] = trim($g->textContent);
                    }
                }
            }
            foreach ($kids($f, 'segments') as $el) {
                foreach ($el->childNodes as $s) {
                    if ($s instanceof \DOMElement && trim($s->textContent) !== '') {
                        $parts[] = [self::int($s->getAttribute('number'), 1), trim($s->textContent), self::int($s->getAttribute('bytes'))];
                    }
                }
            }
            sort($parts);
            $files[] = ['name' => Text::cut($name, 255) ?: 'file', 'total' => count($parts), 'parts' => $parts, 'subject' => $subject,
                'poster' => $f->getAttribute('poster') ?: null, 'date' => self::int($f->getAttribute('date')) ?: null,
                'groups' => $groups ?: [$defaultGroup]];
        }

        return $files;
    }
}
