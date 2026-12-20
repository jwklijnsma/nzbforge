import calendar
import os
import re
import urllib.parse
import xml.etree.ElementTree as ET

NS = "http://www.newzbin.com/DTD/2003/nzb"
HEAD = (
    '<?xml version="1.0" encoding="UTF-8"?>\n'
    '<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">\n'
)
ET.register_namespace("", NS)

# Upper bound on the segments of one NZB (about 100 MB of XML), so one pathological release can't make a
# single request build an unbounded document.
MAX_SEGMENTS = int(os.getenv("NZB_MAX_SEGMENTS", "1000000"))

# Characters XML 1.0 can't carry at all (control characters, lone surrogates, U+FFFE/U+FFFF). Usenet
# subjects and names are chosen by whoever posts them, so they have to be removed before they reach a
# document: one such character makes the whole feed or NZB unparseable for Sonarr, Radarr and Prowlarr.
_XML_BAD = dict.fromkeys([*range(0x00, 0x09), 0x0B, 0x0C, *range(0x0E, 0x20), *range(0xD800, 0xE000), 0xFFFE, 0xFFFF])
# A Usenet message id as it is used in an NZB: no whitespace, angle brackets or control characters.
_MSGID_OK = re.compile(r"^[^\s<>\x00-\x1f\x7f]{1,512}$")


def xml_text(value) -> str:
    """Text made safe for an XML 1.0 document (the serializer does the escaping)."""
    return str(value if value is not None else "").translate(_XML_BAD)


def msgid_ok(msgid: str) -> bool:
    return bool(_MSGID_OK.match(msgid))


def _num(value, default=0) -> int:
    try:
        return max(0, int(value))
    except (TypeError, ValueError):
        return default


def build_nzb(rel) -> str:
    """The release as NZB XML, built with ElementTree: every value is escaped by the serializer, and
    anything that is not a plain message id or number is dropped instead of being written out."""
    ts = calendar.timegm(rel.posted.timetuple())
    root = ET.Element(f"{{{NS}}}nzb")
    segments = 0
    for fd in rel.files_data:
        # Spots keep the subject, poster, date and groups of their own NZB (spotnet.parse_nzb)
        subject = fd.get("subject") or f'{rel.name} - "{fd["name"]}" yEnc (1/{_num(fd["total"])})'
        f = ET.SubElement(root, f"{{{NS}}}file", {
            "poster": xml_text(fd.get("poster") or rel.poster),
            "date": str(_num(fd.get("date"), ts) or ts),
            "subject": xml_text(subject),
        })
        groups = ET.SubElement(f, f"{{{NS}}}groups")
        for g in fd.get("groups") or [rel.group_name]:
            ET.SubElement(groups, f"{{{NS}}}group").text = xml_text(g)
        segs = ET.SubElement(f, f"{{{NS}}}segments")
        for n, msgid, nbytes in fd["parts"]:
            msgid = str(msgid).strip().strip("<>")
            if not msgid_ok(msgid):
                continue  # not a message id: never written into the document
            segments += 1
            if segments > MAX_SEGMENTS:
                raise ValueError(f"NZB has more than {MAX_SEGMENTS} segments")
            ET.SubElement(segs, f"{{{NS}}}segment", {"bytes": str(_num(nbytes)), "number": str(_num(n, 1))}).text = \
                xml_text(msgid)
    return HEAD + ET.tostring(root, encoding="unicode") + "\n"


def safe_filename(name: str, ext: str = ".nzb") -> str:
    """ASCII-only file name without quotes, slashes or control characters (for the downloader and headers)."""
    base = re.sub(r"[^A-Za-z0-9._ ()\[\]+-]", "_", str(name or "")).strip(" .")[:150] or "release"
    return base + ext


def content_disposition(name: str, ext: str = ".nzb") -> str:
    """Content-Disposition for a download: a plain ASCII fallback plus the real name as RFC 6266 filename*.

    A release name comes from Usenet; putting it in the header as it is would let a quote add a second
    filename, and any character outside Latin-1 made the response fail with a 500."""
    real = str(name or "release").translate(_XML_BAD).replace("\r", "").replace("\n", "")[:150] + ext
    return f"attachment; filename=\"{safe_filename(name, ext)}\"; filename*=UTF-8''{urllib.parse.quote(real, safe='')}"
