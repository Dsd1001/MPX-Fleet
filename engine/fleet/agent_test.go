package fleet

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/client"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

const tunnelText = `{"schema_version":4,"kind":"tunnel","id":"1","name":"T","tunnel":{"transport_key":"0000000000000000000000000000000000000000000000000000000000000001","scheduler_mode":"auto","relays":[{"host":"127.0.0.1","port":9}]},"landings":{"entries":[{"route":"l1","name":"A","listen_port":21001},{"route":"l2","name":"B","listen_port":21002}]}}`

func panel(t *testing.T, status, asked *string, late *time.Duration) *httptest.Server {
	seal.Testing()
	answer := func(w http.ResponseWriter, code int, body string) {
		w.WriteHeader(code)
		w.Write([]byte(body))
	}
	config := func(sealed func(string)) {
		tunnels := "[" + tunnelText + "]"
		if *status != "active" {
			tunnels = "[]"
		}
		sealed(`{"api":2,"name":"P","downloads":[{"platform":"linux","version":"1.10.0","url":"https://example.com/x"}],"revision":"` + *status + `","interval":60,"account":{"name":"a","status":"` + *status + `"},"tunnels":` + tunnels + `}`)
	}
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/s/abc", "/s/xyz":
			q, err := seal.Receive(r.Header.Get("Authorization"), Token(r.URL.String()), time.Now().Add(-*late))
			if err != nil {
				w.Header().Set("Date", time.Now().Add(-*late).UTC().Format(http.TimeFormat))
				answer(w, 200, "dm1lc3M6Ly8=")
				return
			}
			*asked += string(rune('0' + q.Op))
			sealed := func(body string) { w.Write(q.Answer([]byte(body))) }
			if *status == "gone" {
				sealed(`{"error":{"code":"not_found","message":"no"}}`)
			} else if *status == "full" {
				sealed(`{"error":{"code":"devices","message":"full"}}`)
			} else {
				config(sealed)
			}
		case "/s/old":
			answer(w, 403, `{"status":"fail","message":"token is error","data":null,"error":null}`)
		case "/s/plain":
			answer(w, 200, "dm1lc3M6Ly8=")
		default:
			http.NotFound(w, r)
		}
	}))
	t.Cleanup(s.Close)
	return s
}

func TestAgent(t *testing.T) {
	status, dir, ctx := "active", t.TempDir(), context.Background()
	asked, late := "", time.Duration(0)
	t.Setenv(StoreKeyVariable, "")
	p := panel(t, &status, &asked, &late)
	log := &strings.Builder{}
	open := func() *Agent {
		os.Setenv(StoreKeyVariable, strings.Repeat("ab", 32))
		a, err := New(dir, Device{Platform: "linux", Version: "1.9.0"}, func(s string) { log.WriteString(s + "\n") })
		if err != nil {
			t.Fatal(err)
		}
		return a
	}
	a := open()
	want := func(c Command, code string) {
		t.Helper()
		r := a.Do(ctx, c)
		if got := ""; r.Error != nil {
			got = r.Error.Code
			if got != code {
				t.Fatalf("%s: %q, want %q (%s)", c.Do, got, code, r.Error.Message)
			}
		} else if code != "" {
			t.Fatalf("%s succeeded, want %q", c.Do, code)
		}
	}
	want(Command{Do: "connect"}, "invalid")
	want(Command{Do: "subscribe", Link: ""}, "invalid")
	want(Command{Do: "subscribe", Link: p.URL}, "invalid")
	want(Command{Do: "subscribe", Link: p.URL + "/s/old"}, "invalid")
	want(Command{Do: "subscribe", Link: p.URL + "/s/plain"}, "failed")
	want(Command{Do: "subscribe", Link: " " + p.URL + "/s/abc\n"}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21002}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l3", Port: 3000}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 80}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21003}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l2", Port: 21001}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 0}, "invalid") // l2 has it now
	a = open()
	s := a.Snapshot()
	if !s.Subscribed || s.Name != "P" || "http://"+s.Site != p.URL || len(s.Tunnels) != 1 || s.Tunnels[0].Entries[0].Port != 21003 || s.Tunnels[0].Entries[0].PanelPort != 21001 || s.Tunnels[0].State != "off" {
		t.Fatalf("after a restart: %+v", s)
	}
	if u := a.Snapshot().Update; u == nil || u.Version != "1.10.0" {
		t.Fatalf("update: %+v", u)
	}
	files, _ := os.ReadDir(dir)
	for _, f := range files {
		if data, _ := os.ReadFile(dir + "/" + f.Name()); strings.Contains(string(data), "abc") || strings.Contains(string(data), "transport_key") {
			t.Fatal(f.Name() + " is readable")
		}
	}
	late = 3 * time.Hour // the clock of one of them is wrong
	want(Command{Do: "refresh"}, "")
	if s = a.Snapshot(); s.Problem != "" {
		t.Fatalf("another clock: %+v", s)
	}
	late = 0
	status = "expired"
	a.refresh(ctx, true)
	if s = a.Snapshot(); s.Notice != "账号已到期" || len(s.Tunnels) != 0 || !s.Subscribed {
		t.Fatalf("expired: %+v", s)
	}
	status = "gone"
	a.refresh(ctx, true)
	if s = a.Snapshot(); s.Subscribed || s.Problem == "" {
		t.Fatalf("signed out: %+v", s)
	}
	status = "active"
	want(Command{Do: "subscribe", Link: p.URL + "/s/abc"}, "")
	status = "full"
	if a.refresh(ctx, true); a.Snapshot().Subscribed || a.Snapshot().Problem != "full" {
		t.Fatal("a removed device keeps its tunnels")
	}
	want(Command{Do: "subscribe", Link: p.URL + "/s/abc"}, "devices")
	status = "active"
	want(Command{Do: "subscribe", Link: p.URL + "/s/xyz?flag=clash&x=1"}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21003}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l3"}, "invalid")
	want(Command{Do: "landing", Tunnel: "1", Route: "l1"}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l2"}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l2", On: true}, "")
	want(Command{Do: "subscribe", Link: p.URL + "/s/abc"}, "")
	if s = a.Snapshot(); s.Tunnels[0].Entries[0].Port != 21003 || !s.Tunnels[0].Entries[0].Off || s.Tunnels[0].Entries[1].Off {
		t.Fatalf("another link of the same panel loses the settings: %+v", s)
	}
	if c, _ := a.tunnels(); len(a.running(c[0]).Landings.Entries) != 1 {
		t.Fatal("a landing that is off still runs")
	}
	want(Command{Do: "unsubscribe"}, "")
	if !strings.HasSuffix(asked, "2") {
		t.Fatal("the place of the device was not given back")
	}
	want(Command{Do: "subscribe", Link: p.URL + "/s/abc"}, "")
	p.Close()
	a.refresh(ctx, true)
	if s = a.Snapshot(); !s.Subscribed || s.Problem == "" || len(s.Tunnels) != 1 {
		t.Fatalf("panel away: %+v", s)
	}
	if strings.Contains(log.String(), "abc") || strings.Contains(log.String(), "xyz") || strings.Contains(s.Problem, "abc") {
		t.Fatal("a secret in the log")
	}
	want(Command{Do: "unsubscribe"}, "")
	if s = open().Snapshot(); s.Subscribed || len(s.Tunnels) != 0 {
		t.Fatalf("unsubscribed: %+v", s)
	}
}

func TestStateOfTheFirstVersion(t *testing.T) {
	dir := t.TempDir()
	os.WriteFile(dir+"/state.json", []byte(`{"link":"https://p.example.com/s/abc","connect":true,"ports":{"1/l1":3000},"config":{"api":1}}`), 0600)
	key := make([]byte, 32)
	s, err := loadState(dir, key)
	if err != nil || s.Link == "" || !s.Connect || s.Ports["1/l1"] != 3000 || s.Config != nil {
		t.Fatalf("%v %+v", err, s)
	}
	if _, err = os.Stat(dir + "/state.json"); err == nil {
		t.Fatal("the readable file is still there")
	}
	if again, err := loadState(dir, key); err != nil || again.Link != s.Link {
		t.Fatalf("%v %+v", err, again)
	}
	if other, err := loadState(dir, append([]byte{1}, key[1:]...)); err != nil || other.Link != "" {
		t.Fatalf("another key: %v %+v", err, other)
	}
}

func TestMessagesHideAddresses(t *testing.T) {
	for in, out := range map[string]string{
		"dial tcp 192.0.2.7:8849: refused":        "dial tcp ***:8849: refused",
		"read tcp [2001:db8::1]:1->10.0.0.2:3: x": "read tcp ***:1->***:3: x",
		"listen tcp 127.0.0.1:21001: in use":      "listen tcp 127.0.0.1:21001: in use",
	} {
		if got := hide(in); got != out {
			t.Errorf("%q: %q", in, got)
		}
	}
}

// The real place of the key on this system. On a Mac that is the keychain of
// whoever runs the test, so it has to be asked for there.
func TestDeviceKey(t *testing.T) {
	if runtime.GOOS == "darwin" && os.Getenv("MPX_TEST_KEYCHAIN") == "" {
		t.Skip("set MPX_TEST_KEYCHAIN")
	}
	dir := t.TempDir()
	a, err := deviceKey(dir)
	if err != nil {
		t.Fatal(err)
	}
	b, err := deviceKey(dir)
	if err != nil || len(a) != 32 || string(a) != string(b) {
		t.Fatalf("another key: %v", err)
	}
	if data, err := os.ReadFile(dir + "/key"); err == nil && strings.Contains(string(data), string(a)) {
		t.Fatal("the key lies there as it is")
	}
}

// Another port must not look as if every line were lost.
func TestLinesStayWhileLandingsChange(t *testing.T) {
	a := &Agent{log: func(string) {}, device: Device{}, state: state{Link: "https://p/s/x", Config: &Config{Tunnels: []json.RawMessage{json.RawMessage(tunnelText)}}}}
	r := &runner{}
	a.runners = map[string]*runner{"1": r}
	a.event(r, client.Event{Kind: "stats", Paths: 1, Entries: []client.EntryStatus{{Route: "l1"}}, PathStats: []multipath.PathStats{{ID: 1, Connected: true, RTTMS: 38, Connections: 3}}})
	a.event(r, client.Event{Kind: "config_applied", Entries: []client.EntryStatus{{Route: "l1", Sent: 5}}})
	v := a.Snapshot().Tunnels[0]
	if v.Paths != 1 || len(v.Lines) != 1 || !v.Lines[0].Connected || v.Lines[0].Reconnects != 2 || v.Entries[0].Sent != 5 {
		t.Fatalf("%+v", v)
	}
	a.event(r, client.Event{Kind: "reconnecting"})
	if v = a.Snapshot().Tunnels[0]; v.Paths != 0 || len(v.Lines) != 0 {
		t.Fatalf("reconnecting: %+v", v)
	}
}
