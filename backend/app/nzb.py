import calendar
from xml.sax.saxutils import escape, quoteattr

HEAD = (
    '<?xml version="1.0" encoding="UTF-8"?>\n'
    '<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">\n'
    '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">\n'
)


def build_nzb(rel) -> str:
    ts = calendar.timegm(rel.posted.timetuple())
    out = [HEAD]
    for fd in rel.files_data:
        # Spots keep the subject, poster, date and groups of their own NZB (spotnet.parse_nzb)
        subject = fd.get("subject") or f'{rel.name} - "{fd["name"]}" yEnc (1/{fd["total"]})'
        groups = "".join(f"<group>{escape(g)}</group>" for g in fd.get("groups") or [rel.group_name])
        out.append(
            f'<file poster={quoteattr(fd.get("poster") or rel.poster)} date="{fd.get("date") or ts}" '
            f"subject={quoteattr(subject)}><groups>{groups}</groups><segments>"
        )
        for n, msgid, nbytes in fd["parts"]:
            out.append(f'<segment bytes="{nbytes}" number="{n}">{escape(msgid.strip("<>"))}</segment>')
        out.append("</segments></file>\n")
    out.append("</nzb>\n")
    return "".join(out)
