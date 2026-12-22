<?php

namespace Tests\Unit;

use App\Nntp\Connection;
use Tests\TestCase;

class NntpTest extends TestCase
{
    /** A connection that has $replies waiting on its socket. */
    private function connection(string $replies): array
    {
        [$client, $server] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
        fwrite($server, $replies);

        return [Connection::onStream($client), $server];
    }

    public function test_plain_and_dot_stuffed_lines(): void
    {
        [$c, $server] = $this->connection("222 ok\r\n..dot\r\nline\r\n.\r\n");
        $this->assertSame(['.dot', 'line'], $c->body('a@b'));
    }

    public function test_compressed_overview_with_and_without_terminator(): void
    {
        $lines = "1\ta\r\n2\tb\r\n";
        foreach (["224 ok\r\n".gzcompress($lines).".\r\n", "224 ok\r\n".gzcompress($lines)] as $reply) {
            [$c, $server] = $this->connection($reply);
            $this->assertSame(["1\ta", "2\tb"], $c->xover(1, 2));
        }
    }

    public function test_command_injection_is_refused(): void
    {
        [$c] = $this->connection('');
        $this->expectException(\App\Nntp\NntpException::class);
        $c->group("alt.x\r\nQUIT");
    }
}
