<?php

namespace Tests\Feature;

use App\Spotnet\Signatures;
use App\Spotnet\SpotParser;
use App\Spotnet\Spotnet;
use Illuminate\Support\Facades\DB;
use Tests\Support\Rsa;
use Tests\TestCase;

class SpotnetTest extends TestCase
{
    public function test_signature(): void
    {
        $key = new Rsa;
        $sig = $key->sign('hello');
        $this->assertTrue(Signatures::verify('hello', $sig, $key->modulus()));
        $this->assertFalse(Signatures::verify('hellO', $sig, $key->modulus()));
        $this->assertFalse(Signatures::verify('hello', $sig, str_repeat('A', 5000)));
    }

    public function test_only_verified_spots_are_stored(): void
    {
        [$subject, $from, $msgid] = (new Rsa)->spot('Some.Movie.2024.1080p | tag');
        $this->assertNotNull(SpotParser::header($subject, $from, $msgid));
        // key 7 spots are proven by the spotter's signature on the message id (the title isn't covered, as in Spotweb)
        $this->assertNull(SpotParser::header($subject, $from, 'nohashcash@spot.net'));
        $forged = preg_replace('/<([^.]+)\.[^@]+@/', '<$1.'.Rsa::prepare((new Rsa)->sign("<$msgid>")).'@', $from);
        $this->assertNull(SpotParser::header($subject, $forged, $msgid));

        $line = fn (string $f) => "1\t$subject\t$f\tMon, 30 Nov 2026 12:00:00 +0000\t<$msgid>\t\t1000\t10";
        $spotnet = app(Spotnet::class);
        $this->assertSame(0, $spotnet->storeSpots([$line($forged)], 0));
        $this->assertSame(1, $spotnet->storeSpots([$line($from)], 0));
        $this->assertSame(0, $spotnet->storeSpots([$line($from)], 0));
        $rel = DB::table('releases')->first();
        $this->assertSame(['Some.Movie.2024.1080p', 'tag', 2040], [$rel->name, $rel->spot_tag, (int) $rel->category]);
    }

    public function test_nzb_from_articles(): void
    {
        $xml = '<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file subject="a &quot;f.mkv&quot;">'
            .'<groups><group>alt.x</group></groups><segments><segment bytes="11" number="1">a@x</segment></segments></file></nzb>';
        $packed = str_replace(['=', "\n", "\r", "\0"], ['=D', '=C', '=B', '=A'], gzdeflate($xml));
        $this->assertSame($xml, SpotParser::decodeNzb([[$packed]]));
        $this->assertSame([[1, 'a@x', 11]], SpotParser::nzb($xml, 'alt.binaries.ftd')[0]['parts']);
    }
}
