// Package parse splits Usenet subjects and classifies releases by name. It mirrors backend/app/parse.py.
package parse

import (
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"
)

func rx(p string) *regexp.Regexp { return regexp.MustCompile("(?i)" + p) }

// ascii makes \b behave as in the Python version: a non-ASCII letter or digit is part of a word. Every such
// rune becomes the same number of "q" bytes, so match positions stay valid for the original string.
func ascii(s string) string {
	var b strings.Builder
	for _, r := range s {
		if r >= utf8.RuneSelf && (unicode.IsLetter(r) || unicode.IsNumber(r)) {
			b.WriteString(strings.Repeat("q", utf8.RuneLen(r)))
		} else {
			b.WriteRune(r)
		}
	}
	return b.String()
}

var (
	fileRe  = rx(`"([^"]+)"\s*yEnc\s*\((\d+)/(\d+)\)`)
	setRe   = rx(`[\[\(]\s*(\d+)\s*/\s*(\d+)\s*[\]\)]`)
	stripRe = []*regexp.Regexp{
		rx(`\.vol\d+[+-]\d+\.par2$`), rx(`\.par2$`), rx(`\.part\d+\.rar$`),
		rx(`\.(rar|r\d{2}|\d{3}|zip|7z|nfo|nzb|sfv|srr|mkv|mp4|avi|m4v|iso|flac|mp3|epub|pdf)$`),
	}
)

// Subject is one article of a yEnc post.
type Subject struct {
	File       string
	Part       int
	PartsTotal int
	SetTotal   int // 0 when the subject names none
	Base       string
}

func stripExt(name string) string {
	for _, re := range stripRe {
		if out := re.ReplaceAllString(name, ""); out != name {
			return out
		}
	}
	return name
}

// ParseSubject returns false for anything that is not a part of a yEnc file.
func ParseSubject(subject string) (Subject, bool) {
	m := fileRe.FindStringSubmatchIndex(subject)
	if m == nil {
		return Subject{}, false
	}
	file := subject[m[2]:m[3]]
	part, err1 := strconv.Atoi(subject[m[4]:m[5]])
	total, err2 := strconv.Atoi(subject[m[6]:m[7]])
	if err1 != nil || err2 != nil || total == 0 {
		return Subject{}, false
	}
	s := Subject{File: file, Part: part, PartsTotal: total, Base: strings.Trim(stripExt(stripExt(file)), " .-_")}
	if set := setRe.FindStringSubmatch(subject[:m[0]]); set != nil {
		s.SetTotal, _ = strconv.Atoi(set[2])
	}
	return s, s.Base != ""
}

var (
	tvRe       = rx(`\bS(\d{1,2})[ ._-]?E(\d{1,3})\b|\b(\d{1,2})x(\d{2,3})\b`)
	seasonRe   = rx(`\bS(\d{1,2})\b`)
	yearRe     = rx(`\b(19|20)\d{2}\b`)
	uhdRe      = rx(`2160p|\b4k\b|\buhd\b`)
	hdRe       = rx(`720p|1080[pi]`)
	videoRe    = rx(`blu-?ray|web-?dl|webrip|hdtv|dvdrip|bdrip|x26[45]|h\.?26[45]|hevc|remux`)
	losslessRe = rx(`\bflac\b|\balac\b`)
	mp3Re      = rx(`\bmp3\b|\b320kbps\b`)
	sepRe      = regexp.MustCompile(`[._\-]+`)
)

// SearchName is the lower-case, space separated form that searches match.
func SearchName(name string) string {
	return strings.TrimSpace(strings.ToLower(sepRe.ReplaceAllString(name, " ")))
}

// Class is a Newznab category with season and episode; -1 means none.
type Class struct{ Category, Season, Episode int }

func atoi(s string) int { n, _ := strconv.Atoi(s); return n }

func classify(n string) Class {
	res := 0
	if uhdRe.MatchString(n) {
		res = 2
	} else if hdRe.MatchString(n) {
		res = 1
	}
	tv, movie := []int{5030, 5040, 5045}[res], []int{2030, 2040, 2045}[res]
	if m := tvRe.FindStringSubmatch(n); m != nil {
		if m[1] != "" {
			return Class{tv, atoi(m[1]), atoi(m[2])}
		}
		return Class{tv, atoi(m[3]), atoi(m[4])}
	}
	if m := seasonRe.FindStringSubmatch(n); m != nil && videoRe.MatchString(n) {
		return Class{tv, atoi(m[1]), -1}
	}
	switch {
	case yearRe.MatchString(n) && (videoRe.MatchString(n) || res != 0):
		return Class{movie, -1, -1}
	case losslessRe.MatchString(n):
		return Class{3040, -1, -1}
	case mp3Re.MatchString(n):
		return Class{3010, -1, -1}
	}
	return Class{7000, -1, -1}
}

var (
	dotsRe     = regexp.MustCompile(`[._]+`)
	lastYearRe = regexp.MustCompile(`\s((?:19|20)\d{2})$`)
	spacesRe   = regexp.MustCompile(`\s+`)
)

// ExtractTitle turns "Some.Movie.2021.2160p" into ("Some Movie", 2021); year 0 means none.
func ExtractTitle(name string) (title string, year int) {
	n := ascii(name)
	cut := len(name)
	marker := tvRe.FindStringIndex(n)
	if marker == nil {
		marker = seasonRe.FindStringIndex(n)
	}
	if marker != nil {
		cut = marker[0]
	} else {
		for _, y := range yearRe.FindAllStringIndex(n, -1) {
			if y[0] > 0 {
				year, cut = atoi(n[y[0]:y[1]]), y[0]
				break
			}
		}
	}
	title = strings.Trim(dotsRe.ReplaceAllString(name[:cut], " "), " -")
	if marker != nil {
		if m := lastYearRe.FindStringSubmatchIndex(title); m != nil {
			year, title = atoi(title[m[2]:m[3]]), strings.TrimSpace(title[:m[0]])
		}
	}
	return spacesRe.ReplaceAllString(title, " "), year
}

type label struct {
	name string
	re   *regexp.Regexp
}

func table(pairs ...string) []label {
	var t []label
	for i := 0; i < len(pairs); i += 2 {
		t = append(t, label{pairs[i], rx(pairs[i+1])})
	}
	return t
}

var (
	resolutions = table("2160p", `2160p|\b4k\b|\buhd\b`, "1080p", `1080[pi]`, "720p", `720p`, "576p", `576[pi]`, "480p", `480[pi]`)
	sources     = table("Remux", `\bremux\b`, "BluRay", `blu-?ray|\bbd(rip|r|25|50|66|100)?\b|\bbrrip\b|\bbdmv\b`,
		"WEBRip", `web-?rip`, "WEB-DL", `web-?dl|\bweb\b|\b(amzn|nf|dsnp|hmax|atvp|vrt|npo|videoland)\b`,
		"HDTV", `\b(hdtv|pdtv|dvb|sdtv)\b`, "DVD", `\bdvd(rip|r|5|9)?\b`, "CAM", `\b(hd)?(cam|ts|telesync|telecine|tc)\b`)
	codecs = table("AV1", `\bav1\b`, "x265", `x\.?265|h\.?265|\bhevc\b`, "x264", `x\.?264|h\.?264|\bavc\b`,
		"XviD", `\b(xvid|divx)\b`, "VC-1", `\bvc-?1\b`, "MPEG-2", `\bmpeg-?2\b`)
	// RE2 has no lookahead: "HDR10 not followed by +" consumes the next character instead
	hdrs = table("Dolby Vision", `\b(dv|dovi|dolby[ ._-]?vision)\b`, "HDR10+", `\bhdr10(\+|plus)`,
		"HDR10", `\bhdr10(?:$|[^+\w])`, "HDR", `\bhdr\b`)
	audios = table("TrueHD Atmos", `truehd.{0,12}atmos|atmos.{0,12}truehd`, "TrueHD", `\btruehd\b`,
		"DTS-HD MA", `dts-?hd[ ._-]?ma`, "DTS:X", `\bdts-?x\b`, "DTS", `\bdts(-?hd)?\b`,
		"DD+ Atmos", `(ddp|dd\+|e-?ac-?3).{0,8}atmos`, "DD+", `\bddp|\bdd\+|\be-?ac-?3\b`,
		"DD", `\bdd[ ._]?[257][ ._]?[01]\b|\bac-?3\b`, "AAC", `\baac`, "FLAC", `\bflac\b`, "Opus", `\bopus\b`, "MP3", `\bmp3\b`)
	subs = table("Dutch", `\b(nl[ ._-]?subs?|subs?[ ._-]?nl|nlsubbed|dutch[ ._-]?subs?|nl[ ._-]?subbed)\b`,
		"English", `\b(eng?[ ._-]?subs?|english[ ._-]?subs?)\b`, "Multi", `\bmulti[ ._-]?subs?\b`)
	languages = table("Dutch", `\b(dutch|nl|nld|flemish|vlaams|nederlands)\b`, "English", `\b(english|eng)\b`,
		"German", `\b(german|ger|deutsch)\b`, "French", `\b(french|truefrench|vff|vf)\b`,
		"Spanish", `\b(spanish|spa|castellano|latino)\b`, "Italian", `\b(italian|ita)\b`, "Multi", `\bmulti\b`)
	editions = table("Repack", `\b(repack|rerip)\b`, "Proper", `\bproper\b`, "Extended", `\bextended\b`,
		"Unrated", `\bunrated\b`, "Director's Cut", `\bdirectors?[ ._-]?cut\b|\bdc\b`,
		"Remastered", `\bremaster(ed)?\b`, "IMAX", `\bimax\b`, "3D", `\b3d\b`, "Complete", `\bcomplete\b`)
	groupRe     = rx(`-([A-Za-z0-9]{2,20})$`)
	notAGroupRe = rx(`^(?:\d+|S\d+E\d+|\d{3,4}p|x26[45]|h26[45]|flac|mp3|web|aac|dts|atmos|hevc|avc)$`)
)

func matching(t []label, s string) (out []string) {
	for _, l := range t {
		if l.re.MatchString(s) {
			out = append(out, l.name)
		}
	}
	return out
}

func first(t []label, s string) string {
	if m := matching(t, s); len(m) > 0 {
		return m[0]
	}
	return ""
}

// Info holds the Spotweb-style details parsed from a name; "" means unknown.
type Info struct {
	Resolution, Source, VideoCodec, HDR, Audio, Languages, Subtitles, Edition, ReleaseGroup string
}

// ReleaseInfo reads resolution, source, codecs, languages and so on from a release name.
func ReleaseInfo(name string) Info {
	raw := strings.ReplaceAll(name, "_", ".")
	s := ascii(raw)
	spoken := s
	for _, l := range subs { // "NL.Subs" is a subtitle, not the spoken language
		spoken = l.re.ReplaceAllString(spoken, " ")
	}
	hdr := matching(hdrs, s)
	if slices.Contains(hdr, "HDR10+") {
		hdr = slices.DeleteFunc(hdr, func(h string) bool { return h == "HDR10" })
	}
	if len(hdr) > 1 && slices.ContainsFunc(hdr, func(h string) bool { return strings.HasPrefix(h, "HDR10") }) {
		hdr = slices.DeleteFunc(hdr, func(h string) bool { return h == "HDR" })
	}
	group := ""
	if m := groupRe.FindStringSubmatch(raw); m != nil && !notAGroupRe.MatchString(m[1]) {
		group = m[1]
	}
	join := func(l []string) string { return strings.Join(l, ", ") }
	return Info{
		Resolution: first(resolutions, s), Source: first(sources, s), VideoCodec: first(codecs, s), HDR: join(hdr),
		Audio: first(audios, s), Languages: join(matching(languages, spoken)), Subtitles: join(matching(subs, s)),
		Edition: join(matching(editions, s)), ReleaseGroup: group,
	}
}

var (
	xxxRe       = rx(`\bxxx\b|\bporn\b`)
	consoleRe   = rx(`\b(nsw|switch|ps[345]|psv|xbox(one|360|series)?|wii ?u?|3ds|nds)\b`)
	pcGameRe    = rx(`-(codex|plaza|skidrow|rune|tenoke|flt|doge|empress|razor1911|tinyiso|darksiders|hoodlum|reloaded|prophet|elamigos|fitgirl|dodi)$|\bgog\b|\bfitgirl\b|\belamigos\b`)
	macRe       = rx(`\b(macos|mac ?os ?x|osx)\b`)
	appRe       = rx(`\b(x64|x86|win(dows)?(32|64)?|multilingual|portable|keygen|incl|retail|activator)\b|\bv\d+(\.\d+){1,3}\b`)
	bookRe      = rx(`\b(e-?book|epub|mobi|azw3|retail ebook)\b`)
	audiobookRe = rx(`\b(audiobook|luisterboek)\b`)
	archiveRe   = regexp.MustCompile(`^(?:r\d\d|\d{3}|rar|zip|7z)$`)
)

// FileExts returns the extensions of the content files, for Categorize.
func FileExts(names []string) map[string]bool {
	out := map[string]bool{}
	for _, n := range names {
		n = strings.ToLower(n)
		i := strings.LastIndexByte(n, '.')
		if i < 0 || strings.HasSuffix(n, ".par2") || strings.HasSuffix(n, ".sfv") ||
			strings.HasSuffix(n, ".nfo") || strings.HasSuffix(n, ".nzb") {
			continue
		}
		if ext := n[i+1:]; !archiveRe.MatchString(ext) {
			out[ext] = true
		}
	}
	return out
}

// Categorize classifies a name, including the extra categories for what would otherwise be Other.
func Categorize(name string, exts map[string]bool) Class {
	n := ascii(name)
	if xxxRe.MatchString(n) {
		return Class{6000, -1, -1}
	}
	c := classify(n)
	if c.Category != 7000 {
		return c
	}
	has := func(list ...string) bool { return slices.ContainsFunc(list, func(e string) bool { return exts[e] }) }
	switch {
	case audiobookRe.MatchString(n):
		c.Category = 3030
	case has("epub", "mobi", "azw3", "azw", "cbr", "cbz", "pdf") || bookRe.MatchString(n):
		c.Category = 7020
	case has("nsp", "xci", "pkg", "wbfs", "nsz") || consoleRe.MatchString(n):
		c.Category = 1000
	case pcGameRe.MatchString(n):
		c.Category = 4050
	case macRe.MatchString(n):
		c.Category = 4030
	case has("exe", "msi", "dmg", "pkg", "apk") || appRe.MatchString(n):
		c.Category = 4000
	}
	return c
}
