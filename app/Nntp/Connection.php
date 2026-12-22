<?php

namespace App\Nntp;

/** Minimal NNTP client. */
class Connection
{
    public bool $compressed = false;

    public ?string $currentGroup = null;

    public float $lastUsed = 0;

    public Reader $reader;

    /** @var resource */
    protected $sock;

    private array $cfg;

    public function __construct(?bool $compress = null, ?array $cfg = null)
    {
        $cfg = $this->cfg = $cfg ?? config('nzbforge.nntp');
        $ctx = stream_context_create(['ssl' => ['peer_name' => $cfg['host'], 'SNI_enabled' => true]]);
        $host = str_contains($cfg['host'], ':') ? "[{$cfg['host']}]" : $cfg['host'];
        $sock = @stream_socket_client("tcp://$host:{$cfg['port']}", $errno, $errstr, $cfg['connect_timeout'], STREAM_CLIENT_CONNECT, $ctx);
        if (! $sock) {
            throw new ConnectionException("could not connect: $errstr");
        }
        stream_set_timeout($sock, $cfg['connect_timeout']);
        if ($cfg['ssl'] && ! @stream_socket_enable_crypto($sock, true, STREAM_CRYPTO_METHOD_TLSv1_2_CLIENT | STREAM_CRYPTO_METHOD_TLSv1_3_CLIENT)) {
            fclose($sock);
            throw new ConnectionException('TLS handshake failed');
        }
        $this->attach($sock, $cfg['connect_timeout']);
        [$code, $msg] = $this->status(); // greeting
        if ($code !== 200 && $code !== 201) {
            fclose($sock);
            // e.g. 400/502 "too many connections": the provider's connection limit is reached
            throw new ConnectionException("server refused connection: $code $msg");
        }
        $this->reader->timeout = $cfg['timeout'];
        if ($cfg['user'] !== '') {
            [$code] = $this->cmd("AUTHINFO USER {$cfg['user']}");
            if ($code === 381) {
                [$code] = $this->cmd("AUTHINFO PASS {$cfg['pass']}");
            }
            if ($code !== 281) {
                throw new NntpException('NNTP authentication failed');
            }
        }
        if ($compress ?? $cfg['compress']) {
            // Highwinds/Giganews style header compression; servers without it just answer 500
            [$code] = $this->cmd('XFEATURE COMPRESS GZIP');
            $this->compressed = $code === 290;
        }
    }

    /** @param resource $sock */
    public function attach($sock, float $timeout = 60): void
    {
        $this->sock = $sock;
        $this->reader = new Reader($sock, $timeout, $this->cfg['max_response'] ?? config('nzbforge.nntp.max_response'));
    }

    /** A connection on an already open stream (tests). */
    public static function onStream($sock, float $timeout = 2): static
    {
        $c = (new \ReflectionClass(static::class))->newInstanceWithoutConstructor();
        $c->cfg = config('nzbforge.nntp');
        $c->attach($sock, $timeout);

        return $c;
    }

    public function close(): void
    {
        if (! is_resource($this->sock)) {
            return;
        }
        try {
            $this->reader->timeout = 5;
            $this->cmd('QUIT');
        } catch (\Throwable) {
        }
        @fclose($this->sock);
    }

    private function status(): array
    {
        $line = trim($this->reader->readline());
        if (strlen($line) < 3 || ! ctype_digit(substr($line, 0, 3))) {
            throw new ConnectionException('unexpected reply: '.substr($line, 0, 80));
        }

        return [(int) substr($line, 0, 3), substr($line, 4)];
    }

    public function cmd(string $command): array
    {
        // One command per line: a CR, LF or NUL in a group name or message id would start a second command
        if (strpbrk($command, "\r\n\0") !== false) {
            throw new NntpException('control character in NNTP command'); // nothing was sent
        }
        $data = "$command\r\n";
        while ($data !== '') {
            $n = @fwrite($this->sock, $data);
            if ($n === false) {
                throw new ConnectionException('connection closed while sending');
            }
            $data = substr($data, $n);
            if ($data !== '') {
                $r = $e = null;
                $w = [$this->sock];
                if (! @stream_select($r, $w, $e, (int) $this->reader->timeout)) {
                    throw new TimeoutException('The write operation timed out');
                }
            }
        }

        return $this->status();
    }

    /** Lines of a multi-line reply, dot-unstuffed. */
    private static function lines(string $blob): array
    {
        if ($blob === '') {
            return [];
        }
        if (str_ends_with($blob, "\r\n")) {
            $blob = substr($blob, 0, -2);
        }
        $lines = explode("\r\n", $blob);
        if (str_starts_with($blob, '..') || str_contains($blob, "\n..")) {
            foreach ($lines as &$line) {
                if (str_starts_with($line, '..')) {
                    $line = substr($line, 1);
                }
            }
        }

        return $lines;
    }

    private function multiline(): array
    {
        return self::lines($this->reader->untilEnd());
    }

    /** [first, last] article numbers. */
    public function group(string $name): array
    {
        [$code, $msg] = $this->cmd("GROUP $name");
        if ($code !== 211) {
            throw new NntpException("GROUP $name: $code $msg");
        }
        $p = preg_split('/\s+/', $msg);

        return [(int) $p[1], (int) $p[2]];
    }

    /** Overview lines as raw bytes (Spotnet signatures are over the bytes). */
    public function xover(int $a, int $b): array
    {
        [$code, $msg] = $this->cmd("XOVER $a-$b");
        if ($code !== 224) {
            throw new NntpException("XOVER: $code $msg");
        }
        // Overview lines start with an article number; a zlib (0x78) or gzip (0x1f) byte means compressed.
        $first = $this->reader->peek(1);

        return $first === "\x78" || $first === "\x1f" ? $this->compressed() : $this->multiline();
    }

    /**
     * zlib/gzip stream (usually followed by ".\r\n"); inside it the usual dot-terminated lines. Providers
     * differ in how they end it: a closed stream plus ".\r\n", a closed stream only, or a flushed-but-open
     * stream whose text already ends in "\r\n.\r\n". All three are handled without waiting for bytes that
     * may never come.
     */
    private function compressed(): array
    {
        $r = $this->reader;
        $max = $this->cfg['max_response'];
        $z = inflate_init($r->peek(1) === "\x1f" ? ZLIB_ENCODING_GZIP : ZLIB_ENCODING_DEFLATE);
        $out = '';
        $fed = 0;
        while (inflate_get_status($z) !== ZLIB_STREAM_END) {
            if ((str_ends_with($out, "\r\n.\r\n") || $out === ".\r\n") && ! $r->ready(0.3)) {
                break; // whole listing received and nothing more coming: the stream was only flushed
            }
            // small input chunks bound the inflate: a few KB of compressed zeros can be gigabytes
            $chunk = $r->read(8192);
            if ($chunk === '') {
                throw new ConnectionException('connection closed inside compressed XOVER');
            }
            $piece = @inflate_add($z, $chunk);
            if ($piece === false) {
                throw new DecodeException('broken compressed XOVER');
            }
            $fed += strlen($chunk);
            $out .= $piece;
            if (strlen($out) > $max) {
                throw new ResponseTooLarge('compressed reply unpacks to more than '.($max >> 20).' MB');
            }
            if (inflate_get_status($z) === ZLIB_STREAM_END) {
                $unused = $fed - inflate_get_read_len($z);
                if ($unused > 0) { // bytes read past the end of the stream: put them back
                    $r->unread(substr($chunk, -$unused));
                }
            }
        }
        // The usual ".\r\n" after the stream: take it if it is there or arrives within 0.3 s, never block.
        $term = ".\r\n";
        while ($r->buffered() < 3 && str_starts_with($term, substr($r->buf, $r->pos)) && $r->more(0.3)) {
        }
        $have = substr($r->buf, $r->pos, 3);
        if ($have !== '' && str_starts_with($term, $have)) {
            $r->pos += strlen($have);
        }
        if (str_ends_with($out, "\r\n.\r\n")) {
            $out = substr($out, 0, -3);
        } elseif ($out === ".\r\n") {
            $out = '';
        }

        return self::lines($out);
    }

    /** [[name, first, last, flag]] from LIST ACTIVE (falls back to plain LIST). */
    public function listActive(string $pattern = '*'): array
    {
        [$code, $msg] = $this->cmd("LIST ACTIVE $pattern");
        if ($code !== 215) {
            [$code, $msg] = $this->cmd('LIST');
        }
        if ($code !== 215) {
            throw new NntpException("LIST: $code $msg");
        }
        $out = [];
        foreach ($this->multiline() as $line) {
            $p = preg_split('/\s+/', trim($line));
            if (count($p) >= 4 && fnmatch($pattern, $p[0]) && is_numeric($p[1]) && is_numeric($p[2])) {
                $out[] = [mb_strtolower(mb_scrub($p[0])), (int) $p[2], (int) $p[1], $p[3]];
            }
        }

        return $out;
    }

    public function body(string $msgid): ?array
    {
        [$code] = $this->cmd('BODY <'.trim($msgid, '<>').'>');

        return $code === 222 ? $this->multiline() : null;
    }

    /** Header lines of an article, or null when the server doesn't have it. */
    public function head(string $msgid): ?array
    {
        [$code] = $this->cmd('HEAD <'.trim($msgid, '<>').'>');

        return $code === 221 ? $this->multiline() : null;
    }

    /** [header lines, body lines], or null when the server doesn't have it. */
    public function article(string $msgid): ?array
    {
        [$code] = $this->cmd('ARTICLE <'.trim($msgid, '<>').'>');
        if ($code !== 220) {
            return null;
        }
        $lines = $this->multiline();
        $cut = array_search('', $lines, true);
        $cut = $cut === false ? count($lines) : $cut;

        return [array_slice($lines, 0, $cut), array_slice($lines, $cut + 1)];
    }

    /** Cheap round trip (DATE) to check an idle connection wasn't dropped by the provider. */
    public function ping(float $timeout = 10): void
    {
        $keep = $this->reader->timeout;
        $this->reader->timeout = $timeout;
        try {
            if ($this->reader->buffered()) {
                throw new ConnectionException('stray data on idle connection');
            }
            $this->cmd('DATE'); // any status line proves it is alive
        } finally {
            $this->reader->timeout = $keep;
        }
    }
}
