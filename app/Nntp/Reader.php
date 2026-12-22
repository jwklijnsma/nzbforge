<?php

namespace App\Nntp;

/**
 * Buffered reader on a non-blocking socket. Inside a Fiber (the connection pool) a wait suspends the fiber,
 * so other connections carry on; outside one it blocks with stream_select.
 */
class Reader
{
    public const MAX_LINE = 65536;

    public string $buf = '';

    public int $pos = 0;

    /** @param resource $sock */
    public function __construct(private $sock, public float $timeout = 60, private readonly int $maxResponse = 536870912)
    {
        stream_set_blocking($sock, false);
    }

    /** True when the socket became readable within $seconds. */
    private function wait(float $seconds): bool
    {
        if (\Fiber::getCurrent()) {
            return \Fiber::suspend([$this->sock, microtime(true) + $seconds]);
        }
        $r = [$this->sock];
        $w = $e = null;

        return @stream_select($r, $w, $e, (int) $seconds, (int) (fmod($seconds, 1) * 1e6)) > 0;
    }

    /** Append what can be read right now: true = got bytes, false = nothing yet, null = closed. */
    private function pull(): ?bool
    {
        // Read before select: TLS can hold decrypted bytes that select() doesn't see
        $data = @fread($this->sock, 262144);
        if ($data === false || $data === '') {
            return feof($this->sock) || $data === false ? null : false;
        }
        if ($this->pos > 1048576) { // compact now and then instead of on every read
            $this->buf = substr($this->buf, $this->pos);
            $this->pos = 0;
        }
        $this->buf .= $data;

        return true;
    }

    /** Wait for more bytes; false when the server closed the connection. */
    public function fill(): bool
    {
        $deadline = microtime(true) + $this->timeout;
        while (true) {
            $got = $this->pull();
            if ($got !== false) {
                return (bool) $got;
            }
            $left = $deadline - microtime(true);
            if ($left <= 0) {
                throw new TimeoutException('The read operation timed out');
            }
            $this->wait($left);
        }
    }

    /** True when more bytes can be had without waiting longer than $seconds. */
    public function ready(float $seconds): bool
    {
        if ($this->buffered()) {
            return true;
        }
        $deadline = microtime(true) + $seconds;
        while (true) {
            $got = $this->pull();
            if ($got !== false) {
                return true; // bytes, or end of stream (a read won't block)
            }
            $left = $deadline - microtime(true);
            if ($left <= 0) {
                return false;
            }
            $this->wait($left);
        }
    }

    /** Like ready(), but waits for bytes beyond what is buffered and reads them. */
    public function more(float $seconds): bool
    {
        $deadline = microtime(true) + $seconds;
        while (true) {
            $got = $this->pull();
            if ($got !== false) {
                return (bool) $got;
            }
            $left = $deadline - microtime(true);
            if ($left <= 0) {
                return false;
            }
            $this->wait($left);
        }
    }

    public function buffered(): int
    {
        return strlen($this->buf) - $this->pos;
    }

    public function readline(): string
    {
        while (true) {
            $i = strpos($this->buf, "\n", $this->pos);
            if ($i !== false) {
                $line = substr($this->buf, $this->pos, $i + 1 - $this->pos);
                $this->pos = $i + 1;

                return $line;
            }
            if ($this->buffered() > self::MAX_LINE) {
                throw new ConnectionException('unexpected reply: line too long');
            }
            if (! $this->fill()) {
                throw new ConnectionException('connection closed');
            }
        }
    }

    public function peek(int $n = 1): string
    {
        while ($this->buffered() < $n) {
            if (! $this->fill()) {
                break;
            }
        }

        return substr($this->buf, $this->pos, $n);
    }

    public function read(int $n = 262144): string
    {
        if (! $this->buffered() && ! $this->fill()) {
            return '';
        }
        $out = substr($this->buf, $this->pos, $n);
        $this->pos += strlen($out);

        return $out;
    }

    public function unread(string $data): void
    {
        $this->buf = substr($this->buf, 0, $this->pos).$data.substr($this->buf, $this->pos);
    }

    /** Bytes up to and including the last line's CRLF of a dot-terminated multi-line reply. */
    public function untilEnd(): string
    {
        if ($this->peek(3) === ".\r\n") { // empty reply
            $this->pos += 3;

            return '';
        }
        $search = $this->pos;
        while (true) {
            $i = strpos($this->buf, "\r\n.\r\n", $search);
            if ($i !== false) {
                $out = substr($this->buf, $this->pos, $i + 2 - $this->pos);
                $this->pos = $i + 5;

                return $out;
            }
            $search = max($this->pos, strlen($this->buf) - 5);
            if ($this->buffered() > $this->maxResponse) {
                throw new ResponseTooLarge('reply is larger than '.($this->maxResponse >> 20).' MB');
            }
            $before = $this->pos;
            if (! $this->fill()) {
                throw new ConnectionException('connection closed inside a multi-line reply');
            }
            $search -= $before - $this->pos; // the buffer may have been compacted
        }
    }
}
