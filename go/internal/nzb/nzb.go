// Package nzb writes NZB documents and the file names used to hand them out.
package nzb

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"
)

// MaxSegments bounds one NZB, so one pathological release can't build an unbounded document.
const MaxSegments = 1_000_000

var errTooLarge = errors.New("NZB has too many segments")

// File is one file of a release as stored in releases.files_data.
type File struct {
	Name    string   `json:"name"`
	Total   any      `json:"total"`
	Parts   [][3]any `json:"parts"` // number, message id, bytes
	Subject string   `json:"subject,omitempty"`
	Poster  string   `json:"poster,omitempty"`
	Date    any      `json:"date,omitempty"`
	Groups  []string `json:"groups,omitempty"`
}

// Release is what an NZB needs to know about its release.
type Release struct {
	Name, Poster, Group string
	Posted              int64 // Unix time
}

// xmlAllowed reports whether XML 1.0 can carry r at all. Names come from whoever posted them.
func xmlAllowed(r rune) bool {
	return r == '\t' || r == '\n' || r == '\r' || (r >= 0x20 && r <= 0xD7FF) ||
		(r >= 0xE000 && r <= 0xFFFD) || r >= 0x10000
}

// Clean removes the characters XML can't carry.
func Clean(s string) string {
	return strings.Map(func(r rune) rune {
		if xmlAllowed(r) {
			return r
		}
		return -1
	}, s)
}

var escaper = strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;", `"`, "&quot;",
	"\r", "&#13;", "\n", "&#10;", "\t", "&#09;")

// Escape cleans and escapes a text or attribute value.
func Escape(s string) string { return escaper.Replace(Clean(s)) }

func msgidOK(id string) bool {
	n := utf8.RuneCountInString(id)
	return n >= 1 && n <= 512 && !strings.ContainsFunc(id, func(r rune) bool {
		return unicode.IsSpace(r) || unicode.IsControl(r) || r == '<' || r == '>'
	})
}

// Number reads a stored number, which spots may have saved as a string.
func Number(v any, def int64) int64 {
	switch x := v.(type) {
	case float64:
		return int64(math.Max(0, x))
	case json.Number:
		return Number(x.String(), def)
	case int:
		return int64(max(0, x))
	case int64:
		return max(0, x)
	case string:
		if n, err := strconv.ParseInt(strings.TrimSpace(x), 10, 64); err == nil {
			return max(0, n)
		}
	}
	return def
}

// Build renders the release as an NZB document.
func Build(r Release, files []File) (string, error) {
	ts := max(0, r.Posted)
	var b strings.Builder
	b.WriteString("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n" +
		"<!DOCTYPE nzb PUBLIC \"-//newzBin//DTD NZB 1.1//EN\" \"http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd\">\n" +
		`<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">`)
	segments := 0
	for _, f := range files {
		subject, poster, groups := f.Subject, f.Poster, f.Groups
		if subject == "" {
			subject = fmt.Sprintf(`%s - "%s" yEnc (1/%d)`, r.Name, f.Name, Number(f.Total, 0))
		}
		if poster == "" {
			poster = r.Poster
		}
		if len(groups) == 0 {
			groups = []string{r.Group}
		}
		date := Number(f.Date, ts)
		if date == 0 {
			date = ts
		}
		fmt.Fprintf(&b, `<file poster="%s" date="%d" subject="%s"><groups>`, Escape(poster), date, Escape(subject))
		for _, g := range groups {
			fmt.Fprintf(&b, "<group>%s</group>", Escape(g))
		}
		b.WriteString("</groups><segments>")
		for _, p := range f.Parts {
			id, _ := p[1].(string)
			id = strings.Trim(strings.TrimSpace(id), "<>")
			if !msgidOK(id) {
				continue // not a message id: never written into the document
			}
			if segments++; segments > MaxSegments {
				return "", errTooLarge
			}
			fmt.Fprintf(&b, `<segment bytes="%d" number="%d">%s</segment>`, Number(p[2], 0), Number(p[0], 1), Escape(id))
		}
		b.WriteString("</segments></file>")
	}
	b.WriteString("</nzb>\n")
	return b.String(), nil
}

// SafeFilename is an ASCII-only file name without quotes, slashes or control characters.
func SafeFilename(name string) string {
	clean := strings.Map(func(r rune) rune {
		if r < 128 && (unicode.IsLetter(r) || unicode.IsDigit(r) || strings.ContainsRune("._ ()[]+-", r)) {
			return r
		}
		return '_'
	}, name)
	clean = strings.Trim(clean, " .")
	if len(clean) > 150 {
		clean = clean[:150]
	}
	if clean == "" {
		clean = "release"
	}
	return clean + ".nzb"
}

// ContentDisposition gives an ASCII fallback plus the real name as an RFC 6266 filename*.
func ContentDisposition(name string) string {
	real := []rune(strings.NewReplacer("\r", "", "\n", "").Replace(Clean(name)))
	if len(real) == 0 {
		real = []rune("release")
	}
	real = real[:min(len(real), 150)]
	var enc strings.Builder
	for _, c := range []byte(string(real) + ".nzb") {
		if c < 128 && (unicode.IsLetter(rune(c)) || unicode.IsDigit(rune(c)) || strings.IndexByte("_.-~", c) >= 0) {
			enc.WriteByte(c)
		} else {
			fmt.Fprintf(&enc, "%%%02X", c)
		}
	}
	return fmt.Sprintf(`attachment; filename="%s"; filename*=UTF-8''%s`, SafeFilename(name), enc.String())
}
