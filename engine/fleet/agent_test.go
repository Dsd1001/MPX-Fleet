package fleet

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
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
		answer(w, 200, `{"api":1,"revision":"`+*status+`","interval":60,"account":{"name":"a","status":"`+*status+`"},"tunnels":`+tunnels+`}`)
	}
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/sub/api/v1/mpx/info":
			answer(w, 200, `{"api":1,"name":"P","edition":"provision","features":["downloads"]}`)
		case "/sub/api/v1/mpx/login":
			var in struct{ Password string }
			json.NewDecoder(r.Body).Decode(&in)
			if in.Password != "right" {
				answer(w, 401, `{"error":{"code":"login_failed","message":"no"}}`)
				return
			}
			answer(w, 200, `{"token":"tok"}`)
		case "/sub/api/v1/mpx/config":
			if *status == "gone" || r.Header.Get("Authorization") != "Bearer tok" {
				answer(w, 401, `{"error":{"code":"unauthorized","message":"no"}}`)
				return
			}
			config(w)
		case "/sub/api/v1/mpx/link/abc":
			config(w)
		case "/sub/api/v1/mpx/link/old":
			answer(w, 404, `{"error":{"code":"not_found","message":"no"}}`)
		case "/sub/api/v1/mpx/downloads":
			answer(w, 200, `{"items":[{"platform":"linux","version":"1.10.0","url":"https://example.com/x"}]}`)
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
	base := p.URL + "/sub"
	log := &strings.Builder{}
	open := func() *Agent {
		a, err := New(dir, Device{Name: "d", Platform: "linux", Version: "1.9.0"}, func(s string) { log.WriteString(s + "\n") })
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
	want(Command{Do: "login", Panel: p.URL, Account: "a", Password: "right"}, "failed")
	want(Command{Do: "login", Panel: base, Account: "a", Password: "wrong"}, "login_failed")
	want(Command{Do: "login", Panel: base + "/admin/", Account: "a", Password: "right"}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21002}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l3", Port: 3000}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 80}, "invalid")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 21003}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l2", Port: 21001}, "")
	want(Command{Do: "port", Tunnel: "1", Route: "l1", Port: 0}, "invalid") // l2 has it now
	a = open()
	s := a.Snapshot()
	if s.SignedIn != "account" || s.Panel != base || len(s.Tunnels) != 1 || s.Tunnels[0].Entries[0].Port != 21003 || s.Tunnels[0].Entries[0].PanelPort != 21001 || s.Tunnels[0].State != "off" {
		t.Fatalf("after a restart: %+v", s)
	}
	a.checkUpdate(ctx)
	if u := a.Snapshot().Update; u == nil || u.Version != "1.10.0" {
		t.Fatalf("update: %+v", u)
	}
	status = "expired"
	a.refresh(ctx)
	if s = a.Snapshot(); s.Notice != "账号已到期" || len(s.Tunnels) != 0 || s.SignedIn == "" {
		t.Fatalf("expired: %+v", s)
	}
	status = "gone"
	a.refresh(ctx)
	if s = a.Snapshot(); s.SignedIn != "" || s.Problem == "" || s.Panel != base {
		t.Fatalf("signed out: %+v", s)
	}
	status = "active"
	want(Command{Do: "link", Link: base + "/api/v1/mpx/link/old"}, "invalid")
	want(Command{Do: "link", Link: base}, "invalid")
	want(Command{Do: "link", Link: base + "/api/v1/mpx/link/abc"}, "")
	want(Command{Do: "devices"}, "invalid")
	p.Close()
	a.refresh(ctx)
	if s = a.Snapshot(); s.SignedIn != "link" || s.Problem == "" || len(s.Tunnels) != 1 {
		t.Fatalf("panel away: %+v", s)
	}
	if strings.Contains(log.String(), "abc") || strings.Contains(log.String(), "tok") || strings.Contains(s.Problem, "abc") {
		t.Fatal("a secret in the log")
	}
}
