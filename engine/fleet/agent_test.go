package fleet

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/Dsd1001/mpx-fleet/engine/client"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

const tunnelText = `{"schema_version":4,"kind":"tunnel","id":"1","name":"T","tunnel":{"transport_key":"0000000000000000000000000000000000000000000000000000000000000001","scheduler_mode":"auto","relays":[{"host":"127.0.0.1","port":9}]},"landings":{"entries":[{"route":"l1","name":"A","listen_port":21001},{"route":"l2","name":"B","listen_port":21002}]}}`

func panel(t *testing.T, status *string) *httptest.Server {
	answer := func(w http.ResponseWriter, code int, body string) {
		w.WriteHeader(code)
		w.Write([]byte(body))
	}
	config := func(w http.ResponseWriter) {
		tunnels := "[" + tunnelText + "]"
		if *status != "active" {
			tunnels = "[]"
		}
		answer(w, 200, `{"api":1,"name":"P","downloads":[{"platform":"linux","version":"1.10.0","url":"https://example.com/x"}],"revision":"`+*status+`","interval":60,"account":{"name":"a","status":"`+*status+`"},"tunnels":`+tunnels+`}`)
	}
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/api/v1/mpx/sub/abc", "/s/xyz":
			if r.URL.Query().Get("flag") != "mpx" {
				answer(w, 200, "dm1lc3M6Ly8=")
			} else if *status == "gone" {
				answer(w, 404, `{"error":{"code":"not_found","message":"no"}}`)
			} else {
				config(w)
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
	p := panel(t, &status)
	log := &strings.Builder{}
	open := func() *Agent {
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
	want(Command{Do: "subscribe", Link: " " + p.URL + "/api/v1/mpx/sub/abc\n"}, "")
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
	status = "expired"
	a.refresh(ctx)
	if s = a.Snapshot(); s.Notice != "账号已到期" || len(s.Tunnels) != 0 || !s.Subscribed {
		t.Fatalf("expired: %+v", s)
	}
	status = "gone"
	a.refresh(ctx)
	if s = a.Snapshot(); s.Subscribed || s.Problem == "" {
		t.Fatalf("signed out: %+v", s)
	}
	status = "active"
	want(Command{Do: "subscribe", Link: p.URL + "/s/xyz?flag=clash&x=1"}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21003}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l3"}, "invalid")
	want(Command{Do: "landing", Tunnel: "1", Route: "l1"}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l2"}, "")
	want(Command{Do: "landing", Tunnel: "1", Route: "l2", On: true}, "")
	want(Command{Do: "subscribe", Link: p.URL + "/api/v1/mpx/sub/abc"}, "")
	if s = a.Snapshot(); s.Tunnels[0].Entries[0].Port != 21003 || !s.Tunnels[0].Entries[0].Off || s.Tunnels[0].Entries[1].Off {
		t.Fatalf("another link of the same panel loses the settings: %+v", s)
	}
	if c, _ := a.tunnels(); len(a.running(c[0]).Landings.Entries) != 1 {
		t.Fatal("a landing that is off still runs")
	}
	p.Close()
	a.refresh(ctx)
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
