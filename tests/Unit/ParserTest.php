<?php

namespace Tests\Unit;

use App\Usenet\Overview;
use App\Usenet\Parser;
use PHPUnit\Framework\TestCase;

class ParserTest extends TestCase
{
    public function test_subject(): void
    {
        $this->assertSame(
            ['file' => 'Show.S01E02.part01.rar', 'part' => 7, 'parts_total' => 61, 'set_total' => 18, 'base' => 'Show.S01E02'],
            Parser::subject('[1/18] - "Show.S01E02.part01.rar" yEnc (7/61)'),
        );
        $this->assertNull(Parser::subject('just a text post'));
    }

    public function test_categorize(): void
    {
        $this->assertSame([5040, 1, 2], Parser::categorize('Show.S01E02.1080p.WEB-DL'));
        $this->assertSame([2045, null, null], Parser::categorize('Movie.2024.2160p.BluRay.x265'));
    }

    public function test_search_name(): void
    {
        $this->assertSame('some show s01e01', Parser::searchName('Some.Show_S01E01'));
    }

    public function test_overview_line(): void
    {
        $line = "1\t[1/1] - \"a.rar\" yEnc (1/2)\tp@x\tMon, 23 Nov 2026 20:00:00 +0000\t<1@x>\t\t1000\t10";
        [$p] = Overview::parse([$line, 'garbage']);
        $this->assertSame([1, 2, '<1@x>', 1000], [$p['part'], $p['parts_total'], $p['msgid'], $p['bytes']]);
    }
}
