// Package nntp is the small part of NNTP the indexer needs: GROUP and XOVER, plain or compressed.
package nntp

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"compress/zlib"
	"crypto/tls"
	"errors"
	"fmt"
	"io"
	"net"
	"strconv"
	"strings"
	"time"
)

// maxResponse bounds one reply: a few KB of compressed zeros can be gigabytes.
const maxResponse = 256 << 20

var errTooLarge = errors.New("NNTP reply too large")

// Refused is a command the server answered with an error; the connection is still usable.
type Refused struct{ msg string }

func (e *Refused) Error() string { return e.msg }

// Config describes how to reach the news server.
type Config struct {
	Host, User, Password        string
	Port                        int
	TLS, Compress               bool
	ConnectTimeout, IdleTimeout time.Duration
}

// Conn is one connection. It is not safe for concurrent use.
type Conn struct {
	raw  net.Conn
	r    *bufio.Reader
	idle time.Duration
}

// deadline resets the read timeout before every read, so it limits silence rather than the whole reply.
type deadline struct{ c *Conn }

func (d deadline) Read(p []byte) (int, error) {
	d.c.raw.SetReadDeadline(time.Now().Add(d.c.idle))
	return d.c.raw.Read(p)
}

// Dial connects, signs in and asks for compressed overviews when configured.
func Dial(cfg Config) (*Conn, error) {
	addr := net.JoinHostPort(cfg.Host, strconv.Itoa(cfg.Port))
	d := &net.Dialer{Timeout: cfg.ConnectTimeout}
	var raw net.Conn
	var err error
	if cfg.TLS {
		raw, err = tls.DialWithDialer(d, "tcp", addr, &tls.Config{ServerName: cfg.Host, MinVersion: tls.VersionTLS12})
	} else {
		raw, err = d.Dial("tcp", addr)
	}
	if err != nil {
		return nil, err
	}
	c := &Conn{raw: raw, idle: cfg.IdleTimeout}
	c.r = bufio.NewReaderSize(deadline{c}, 64<<10)
	if err := c.hello(cfg); err != nil {
		raw.Close()
		return nil, err
	}
	return c, nil
}

func (c *Conn) hello(cfg Config) error {
	code, msg, err := c.status()
	if err != nil {
		return err
	}
	if code != 200 && code != 201 {
		return fmt.Errorf("server refused connection: %d %s", code, msg)
	}
	if cfg.User != "" {
		if code, _, err = c.cmd("AUTHINFO USER " + cfg.User); err == nil && code == 381 {
			code, _, err = c.cmd("AUTHINFO PASS " + cfg.Password)
		}
		if err != nil {
			return err
		}
		if code != 281 {
			return errors.New("NNTP authentication failed")
		}
	}
	if cfg.Compress {
		// servers without it answer 500, which is fine
		if _, _, err := c.cmd("XFEATURE COMPRESS GZIP"); err != nil {
			return err
		}
	}
	return nil
}

// Close says goodbye and closes the connection.
func (c *Conn) Close() {
	c.raw.SetDeadline(time.Now().Add(5 * time.Second))
	fmt.Fprint(c.raw, "QUIT\r\n")
	c.raw.Close()
}

func (c *Conn) status() (int, string, error) {
	line, err := c.r.ReadString('\n')
	if err != nil {
		return 0, "", err
	}
	line = strings.TrimSpace(line)
	if len(line) < 3 {
		return 0, "", fmt.Errorf("unexpected reply: %q", line)
	}
	code, err := strconv.Atoi(line[:3])
	if err != nil {
		return 0, "", fmt.Errorf("unexpected reply: %.80q", line)
	}
	return code, strings.TrimSpace(line[3:]), nil
}

func (c *Conn) cmd(command string) (int, string, error) {
	// one command per line: a CR, LF or NUL in a group name would start a second command
	if strings.ContainsAny(command, "\r\n\x00") {
		return 0, "", &Refused{"control character in NNTP command"}
	}
	c.raw.SetWriteDeadline(time.Now().Add(c.idle))
	if _, err := io.WriteString(c.raw, command+"\r\n"); err != nil {
		return 0, "", err
	}
	return c.status()
}

// Group selects a group and returns its first and last article numbers.
func (c *Conn) Group(name string) (first, last int64, err error) {
	code, msg, err := c.cmd("GROUP " + name)
	if err != nil {
		return 0, 0, err
	}
	f := strings.Fields(msg)
	if code != 211 || len(f) < 3 {
		return 0, 0, &Refused{fmt.Sprintf("GROUP %s: %d %s", name, code, msg)}
	}
	first, err1 := strconv.ParseInt(f[1], 10, 64)
	last, err2 := strconv.ParseInt(f[2], 10, 64)
	if err := errors.Join(err1, err2); err != nil {
		return 0, 0, err
	}
	return first, last, nil
}

// Xover returns the overview lines of articles a to b in the selected group.
func (c *Conn) Xover(a, b int64) ([]string, error) {
	code, msg, err := c.cmd(fmt.Sprintf("XOVER %d-%d", a, b))
	if err != nil {
		return nil, err
	}
	if code != 224 {
		return nil, &Refused{fmt.Sprintf("XOVER: %d %s", code, msg)}
	}
	// overview lines start with an article number; a zlib or gzip header means compressed
	head, err := c.r.Peek(1)
	if err != nil {
		return nil, err
	}
	if head[0] == 0x78 || head[0] == 0x1f {
		return c.compressed(head[0])
	}
	return lines(c.r)
}

// lines reads dot-terminated lines and undoes dot-stuffing.
func lines(r *bufio.Reader) ([]string, error) {
	var out []string
	size := 0
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			return nil, err
		}
		if size += len(line); size > maxResponse {
			return nil, errTooLarge
		}
		line = strings.TrimRight(line, "\r\n")
		if line == "." {
			return out, nil
		}
		if strings.HasPrefix(line, "..") {
			line = line[1:]
		}
		out = append(out, line)
	}
}

// compressed handles the three ways providers end such a reply: a closed stream followed by ".", a closed
// stream only, or a flushed but open stream whose text already ends in ".".
func (c *Conn) compressed(magic byte) ([]string, error) {
	var z io.Reader
	var err error
	if magic == 0x1f {
		var g *gzip.Reader
		if g, err = gzip.NewReader(c.r); err == nil {
			g.Multistream(false)
			z = g
		}
	} else {
		z, err = zlib.NewReader(c.r)
	}
	if err != nil {
		return nil, err
	}
	var text bytes.Buffer
	chunk := make([]byte, 64<<10)
	ended := func() bool {
		b := text.Bytes()
		return bytes.HasSuffix(b, []byte("\r\n.\r\n")) || string(b) == ".\r\n"
	}
	closed := false
	for !closed && !ended() {
		n, err := z.Read(chunk)
		if text.Len()+n > maxResponse {
			return nil, errTooLarge
		}
		text.Write(chunk[:n])
		if err == io.EOF {
			closed = true
		} else if err != nil {
			return nil, err
		}
	}
	// take what follows (checksum, terminator) if it is there or comes at once; never block on it
	idle := c.idle
	c.idle = 300 * time.Millisecond
	defer func() { c.idle = idle }()
	if !closed {
		z.Read(chunk)
	}
	if tail, _ := c.r.Peek(3); string(tail) == ".\r\n" {
		c.r.Discard(3)
	}
	if !ended() {
		text.WriteString(".\r\n")
	}
	return lines(bufio.NewReader(&text))
}
