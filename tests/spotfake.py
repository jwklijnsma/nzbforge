"""Builds signed Spotnet articles for the tests: an RSA key, spots, comments and NZB articles."""
import base64
import hashlib
import random
import zlib

SHA1_INFO = bytes.fromhex("3021300906052b0e03021a05000414")


def _prime(bits, rng):
    while True:
        n = rng.getrandbits(bits) | (1 << (bits - 1)) | 1
        if all(n % p for p in (3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37)) and _probable_prime(n, rng):
            return n


def _probable_prime(n, rng, rounds=20):
    d, r = n - 1, 0
    while d % 2 == 0:
        d //= 2
        r += 1
    for _ in range(rounds):
        x = pow(rng.randrange(2, n - 2), d, n)
        if x in (1, n - 1):
            continue
        for _ in range(r - 1):
            x = pow(x, 2, n)
            if x == n - 1:
                break
        else:
            return False
    return True


class Key:
    def __init__(self, seed=1, bits=512):
        rng = random.Random(seed)
        e = 65537
        while True:
            p, q = _prime(bits // 2, rng), _prime(bits // 2, rng)
            phi = (p - 1) * (q - 1)
            if p != q and phi % e:
                break
        self.n, self.e, self.d = p * q, e, pow(e, -1, phi)
        self.k = (self.n.bit_length() + 7) // 8

    @property
    def modulus(self):
        return base64.b64encode(self.n.to_bytes(self.k, "big")).decode()

    def sign(self, message: bytes) -> str:
        t = SHA1_INFO + hashlib.sha1(message).digest()
        em = b"\x00\x01" + b"\xff" * (self.k - 3 - len(t)) + b"\x00" + t
        return base64.b64encode(pow(int.from_bytes(em, "big"), self.d, self.n).to_bytes(self.k, "big")).decode()


def prepare(b64: str) -> str:
    """Normal base64 -> Spotnet's header form."""
    return b64.rstrip("=").replace("/", "-s").replace("+", "-p")


def hashcash_msgid(prefix="spot"):
    i = 0
    while True:
        m = f"{prefix}{i}x@spot.net"
        if hashlib.sha1(f"<{m}>".encode()).hexdigest().startswith("0000"):
            return m
        i += 1


def spot_overview(key: Key, title, poster="Spotter", cat="1", keyid="7", subcats="a09b11c02d04z00", size=1234567,
                  tag="", msgid=None, number=1, date="Mon, 30 Nov 2026 12:00:00 +0000", user_sig=True,
                  sign_key=None, raw=False, left=None):
    """One XOVER line of a spot. keyid 7: self-signed by `key` (hashcash message id); else signed by sign_key."""
    msgid = msgid or hashcash_msgid(hashlib.md5(title.encode()).hexdigest()[:8])
    header_wo_sig = f"{cat}{keyid}{subcats}.{size}.abcd.1764504000.x.y"
    subject = f"{title} | {tag}" if tag else title
    sig = (sign_key or key).sign((title + header_wo_sig + poster).encode("latin-1"))
    left = left or prepare(key.modulus)  # moderator messages carry a random string instead of a key
    if user_sig:
        left += "." + prepare(key.sign(f"<{msgid}>".encode()))
    from_ = f"{poster} <{left}@{header_wo_sig}.{prepare(sig)}>"
    line = "\t".join([str(number), subject, from_, date, f"<{msgid}>", "", "1000", "10"])
    return (line, msgid) if not raw else (line, msgid, from_, subject)


def special_zip(data: bytes) -> bytes:
    """Spotweb's specialZipStr()."""
    return data.replace(b"=", b"=D").replace(b"\n", b"=C").replace(b"\r", b"=B").replace(b"\0", b"=A")


def nzb_articles(xml: bytes, size=200):
    """Compressed, escaped NZB split over articles (lists of body lines), as posted to alt.binaries.ftd."""
    d = zlib.compressobj(9, zlib.DEFLATED, -15)
    data = special_zip(d.compress(xml) + d.flush())
    chunks = [data[j:j + size] for j in range(0, len(data), size)]
    return [[c[i:i + 64] for i in range(0, len(c), 64)] for c in chunks]


def spot_head(msgid, description="Mooi & goed", nzb_ids=("nzb1@spot.net",), image="https://img.example/p.jpg",
              website="https://www.imdb.com/title/tt0000001/"):
    segs = "".join(f"<Segment>{m}</Segment>" for m in nzb_ids)
    xml = (f'<?xml version="1.0" encoding="utf-8"?><Spotnet><Posting><Key>7</Key><Created>1764504000</Created>'
           f"<Poster>Spotter</Poster><Tag>tag</Tag><Title>Film</Title><Description>{description}[br]tweede regel"
           f"</Description><Image Width='300' Height='400'>{image}</Image><Size>1234567</Size>"
           f"<Category>01<Sub>01a09</Sub><Sub>01z00</Sub></Category><Website>{website}</Website>"
           f"<NZB>{segs}</NZB></Posting></Spotnet>").encode()
    lines = [f"Message-ID: <{msgid}>".encode(), b"From: Spotter <x@spot.net>"]
    for i in range(0, len(xml), 120):  # X-XML is split over many header lines
        lines.append(b"X-XML: " + xml[i:i + 120])
    return lines


def comment_article(key: Key, msgid, body, poster="Lezer"):
    headers = [f"From: {poster} <c@spot.net>".encode(),
               b"X-User-Key: <RSAKeyValue><Modulus>" + key.modulus.encode() + b"</Modulus><Exponent>AQAB</Exponent></RSAKeyValue>",
               b"X-User-Signature: " + prepare(key.sign(f"<{msgid}>".encode())).encode()]
    return headers, [line.encode() for line in body]
