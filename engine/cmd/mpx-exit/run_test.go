package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

type panel struct {
	*httptest.Server
	secret  seal.Exit
	mu      sync.Mutex
	d       document
	reports []report
}

const testSecret = "00112233445566778899aabbccddeeff"

func newPanel(t *testing.T) *panel {
	p := &panel{secret: seal.NewExit(testSecret)}
	p.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p.mu.Lock()
		defer p.mu.Unlock()
		var got report
		body, _ := io.ReadAll(r.Body)
		plain, answer, err := p.secret.Receive(body)
		if err != nil || json.Unmarshal(plain, &got) != nil || got.Time == 0 || r.Method != "POST" {
			t.Errorf("bad report")
		}
		p.reports = append(p.reports, got)
		d := p.d
		if got.Revision == d.Revision {
			d = document{API: 2, Revision: d.Revision, Unchanged: true}
		}
		data, _ := json.Marshal(d)
		w.Write(answer(data))
	}))
	t.Cleanup(p.Close)
	return p
}

func (p *panel) set(f func(*document)) {
	p.mu.Lock()
	defer p.mu.Unlock()
	f(&p.d)
	p.d.Revision += "x"
}

func (p *panel) last() report {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.reports[len(p.reports)-1]
}

func echo(t *testing.T) string {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.Close() })
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func() { io.Copy(c, c); c.Close() }()
		}
	}()
	return l.Addr().String()
}

func freePort(t *testing.T) int {
	l, err := net.Listen("tcp", "0.0.0.0:0")
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	return l.Addr().(*net.TCPAddr).Port
}

func eventually(t *testing.T, what string, f func() bool) {
	t.Helper()
	for range 200 {
		if f() {
			return
		}
		time.Sleep(50 * time.Millisecond)
	}
	t.Fatal(what)
}

// say sends text through a route and reports whether it came back.
func say(port int, key, route, text string) error {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	s, err := multipath.DialTunnel(ctx, []string{fmt.Sprintf("127.0.0.1:%d", port)}, key, multipath.SchedulerAuto, nil)
	if err != nil {
		return err
	}
	defer s.Close()
	st, err := s.OpenRoute(ctx, route)
	if err != nil {
		return err
	}
	defer st.Close()
	st.SetDeadline(time.Now().Add(5 * time.Second))
	if _, err = io.WriteString(st, text); err != nil {
		return err
	}
	got := make([]byte, len(text))
	if _, err = io.ReadFull(st, got); err != nil {
		return err
	}
	if string(got) != text {
		return fmt.Errorf("got %q", got)
	}
	return nil
}

func TestExitFollowsThePanel(t *testing.T) {
	p := newPanel(t)
	a, b := echo(t), echo(t)
	keyA, _ := multipath.NewKey()
	keyB, _ := multipath.NewKey()
	port := freePort(t)
	p.set(func(d *document) {
		*d = document{API: 2, Revision: "r", Interval: 1, Listen: port, Routes: []route{{Name: "a", TCP: a}, {Name: "b", TCP: b}},
			Access: []accessEntry{{Routes: []string{"a", "b"}}, {Routes: []string{"b"}}}, Users: []user{{ID: "1", Key: keyA, Devices: 2, Access: 0}, {ID: "2", Key: keyB, Access: 1}}}
	})
	directory := t.TempDir()
	var log lockedBuffer
	start := func() func() {
		ctx, cancel := context.WithCancel(context.Background())
		done := make(chan error, 1)
		go func() {
			done <- run(ctx, settings{p.URL + "/api/v1/sync/token#" + testSecret}, directory, directory+"/status.json", &log)
		}()
		return func() {
			cancel()
			if err := <-done; err != nil {
				t.Error(err)
			}
		}
	}
	stop := start()
	eventually(t, "never came up", func() bool { return say(port, keyA, "a", "hello") == nil })
	if err := say(port, keyB, "b", "hello"); err != nil {
		t.Fatal(err)
	}
	if err := say(port, keyB, "a", "hello"); err == nil {
		t.Fatal("a user reached a route of another group")
	}
	used := func(id string) (u reportUser) {
		for _, one := range p.last().Users {
			if one.ID == id {
				u = one
			}
		}
		return u
	}
	eventually(t, "traffic was not reported", func() bool { u := used("1"); return u.Up == 5 && u.Down == 5 })

	// Another port and without user 2.
	old := port
	port = freePort(t)
	p.set(func(d *document) { d.Listen = port; d.Users = d.Users[:1] })
	eventually(t, "the port did not change", func() bool { return say(port, keyA, "a", "again") == nil })
	if say(port, keyB, "b", "hello") == nil || say(old, keyA, "a", "hello") == nil {
		t.Fatal("a removed user or the old port still works")
	}
	eventually(t, "traffic was lost with the old port", func() bool { u := used("1"); return u.Up == 10 && u.Down == 10 && used("2").Up == 5 })
	stop()
	if data, err := os.ReadFile(directory + "/last.bin"); err != nil || bytes.Contains(data, []byte(keyA)) {
		t.Fatal("the kept configuration is readable")
	}

	// Without the panel the last configuration is used.
	p.Close()
	stop = start()
	eventually(t, "did not start without the panel", func() bool { return say(port, keyA, "b", "hello") == nil })
	stop()
	if text := log.String(); strings.Contains(text, testSecret) || strings.Contains(text, keyA) {
		t.Fatal("a secret is in the log: " + text)
	}
}

type lockedBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (l *lockedBuffer) Write(p []byte) (int, error) {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.b.Write(p)
}
func (l *lockedBuffer) String() string { l.mu.Lock(); defer l.mu.Unlock(); return l.b.String() }

func TestDocumentIsChecked(t *testing.T) {
	good := `{"api":2,"revision":"1","listen":8849,"routes":[{"name":"a","tcp":"192.0.2.1:443"}],"access":[{"routes":["a"]}],"users":[{"id":"1","key":"k","access":0}],"later":true}`
	if d, err := decode([]byte(good)); err != nil || d.MaxSessions == 0 {
		t.Fatal(err)
	}
	for _, change := range [][2]string{{`"api":2`, `"api":1`}, {`8849`, `80`}, {`"name":"a"`, `"name":"A B"`}, {`192.0.2.1:443`, `192.0.2.1`}, {`192.0.2.1:443`, `127.0.0.1:8849`}, {`"access":0`, `"access":3`}} {
		if _, err := decode([]byte(strings.Replace(good, change[0], change[1], 1))); err == nil {
			t.Errorf("%s accepted", change[1])
		}
	}
	for _, address := range []string{"", "ftp://a/exit/x", "https://panel.example.com/", "https://panel.example.com/api/v1/sync/x"} {
		if checkAddress(address) == nil {
			t.Errorf("%q accepted", address)
		}
	}
}
