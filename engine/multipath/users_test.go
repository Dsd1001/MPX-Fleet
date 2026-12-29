package multipath

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net"
	"strings"
	"testing"
	"time"
)

func answering(t *testing.T, text string) string {
	t.Helper()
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
			go func() {
				defer c.Close()
				io.WriteString(c, text)
				io.Copy(io.Discard, c)
			}()
		}
	}()
	return l.Addr().String()
}

type userExit struct {
	t                  *testing.T
	srv                *Server
	address, a, b      string
	keyA, keyB, shared string
}

func newUserExit(t *testing.T, maxSessions int) *userExit {
	t.Helper()
	e := &userExit{t: t, a: answering(t, "A"), b: answering(t, "B")}
	for _, k := range []*string{&e.keyA, &e.keyB, &e.shared} {
		*k, _ = NewKey()
	}
	srv, err := NewTunnelServer(context.Background(), e.shared, []Route{{Name: "a", TCP: e.a}, {Name: "b", TCP: e.b}}, maxSessions, SchedulerAuto)
	if err != nil {
		t.Fatal(err)
	}
	l, err := PlainListen(context.Background(), "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	go srv.Serve(l)
	t.Cleanup(func() { srv.Close() })
	e.srv, e.address = srv, l.Addr().String()
	return e
}

func (e *userExit) set(users ...User) {
	e.t.Helper()
	if err := e.srv.SetUsers(users); err != nil {
		e.t.Fatal(err)
	}
}

func (e *userExit) dial(key string) (*Session, error) {
	s, err := DialTunnel(context.Background(), []string{e.address, e.address}, key, SchedulerAuto, nil)
	if s != nil {
		e.t.Cleanup(func() { s.Close() })
	}
	return s, err
}

func (e *userExit) must(key string) *Session {
	e.t.Helper()
	s, err := e.dial(key)
	if err != nil {
		e.t.Fatal(err)
	}
	return s
}

func reach(s *Session, route string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	st, err := s.OpenRoute(ctx, route)
	if err != nil {
		return "", err
	}
	defer st.Close()
	st.SetDeadline(time.Now().Add(5 * time.Second))
	b := make([]byte, 1)
	if _, err = io.ReadFull(st, b); err != nil {
		if st.RouteError() != nil {
			err = st.RouteError()
		}
		return "", err
	}
	return string(b), nil
}

func (e *userExit) want(s *Session, route, text string) {
	e.t.Helper()
	got, err := reach(s, route)
	if text == "" && !errors.Is(err, ErrRouteUnknown) || text != "" && (err != nil || got != text) {
		e.t.Fatalf("route %s: %q, %v; want %q", route, got, err, text)
	}
}

func ended(s *Session) bool {
	select {
	case <-s.Done():
		return true
	case <-time.After(3 * time.Second):
		return !s.Usable()
	}
}

func eventually(t *testing.T, what string, f func() bool) {
	t.Helper()
	for end := time.Now().Add(10 * time.Second); time.Now().Before(end); time.Sleep(50 * time.Millisecond) {
		if f() {
			return
		}
	}
	t.Fatal("not in time: " + what)
}

func TestUsersReachOnlyWhatTheyMay(t *testing.T) {
	e := newUserExit(t, 16)
	e.set(User{ID: "1", Key: e.keyA, Routes: []string{"a"}}, User{ID: "2", Key: e.keyB, Routes: nil, Custom: true})
	a, b := e.must(e.keyA), e.must(e.keyB)
	e.want(a, "a", "A")
	e.want(a, "b", "")
	e.want(a, e.b, "") // a destination of its own
	e.want(b, "a", "A")
	e.want(b, "b", "B")
	e.want(b, e.b, "B")
	if s, err := e.dial(e.shared); err == nil && s.Usable() {
		t.Fatal("the shared key still opens a session")
	}
	other, _ := NewKey()
	if s, err := e.dial(other); err == nil && s.Usable() {
		t.Fatal("an unknown key opens a session")
	}
	st := e.srv.UserSnapshots()
	if len(st) != 2 || st[0].ID != "1" || st[0].Devices != 1 {
		t.Fatalf("%+v", st)
	}
}

func TestUserChangesEndOnlyTheSessionsTheyConcern(t *testing.T) {
	e := newUserExit(t, 16)
	one := User{ID: "1", Key: e.keyA, Routes: []string{"a", "b"}}
	two := User{ID: "2", Key: e.keyB, Routes: []string{"a"}}
	e.set(one, two)
	a, b := e.must(e.keyA), e.must(e.keyB)
	e.want(a, "b", "B")

	two.Routes = []string{"a", "b"} // more than before: nothing is interrupted
	e.set(one, two)
	e.want(b, "b", "B")
	if !a.Usable() || !b.Usable() {
		t.Fatal("a session ended without need")
	}

	one.Routes = []string{"a"}
	e.set(one, two)
	if !ended(a) {
		t.Fatal("a session outlived its permission")
	}
	e.want(b, "a", "A")
	a = e.must(e.keyA)
	e.want(a, "a", "A")
	e.want(a, "b", "")

	e.set(two) // banned
	if !ended(a) {
		t.Fatal("a banned user stays connected")
	}
	if s, err := e.dial(e.keyA); err == nil && s.Usable() {
		t.Fatal("a banned user connects again")
	}
	e.want(b, "a", "A")

	two.Key = e.keyA // the key was replaced
	e.set(two)
	if !ended(b) {
		t.Fatal("the old key stays connected")
	}
	e.want(e.must(e.keyA), "a", "A")
}

func TestDeviceLimitCountsOnlyDevicesThatAnswer(t *testing.T) {
	e := newUserExit(t, 16)
	e.set(User{ID: "1", Key: e.keyA, Devices: 2}, User{ID: "2", Key: e.keyB, Devices: 2})
	first, second := e.must(e.keyA), e.must(e.keyA)
	e.want(first, "a", "A")
	e.want(second, "a", "A")
	if s, err := e.dial(e.keyA); err == nil && s.Usable() {
		t.Fatal("a third device was let in")
	}
	if !first.Usable() || !second.Usable() {
		t.Fatal("refusing a device disturbed another")
	}
	e.want(e.must(e.keyB), "a", "A") // users do not share the limit

	// A device that is gone makes room long before its Session expires.
	first.Close()
	eventually(t, "a new device in place of the one that left", func() bool {
		s, err := e.dial(e.keyA)
		return err == nil && s.Usable()
	})
	e.want(second, "a", "A")
}

func TestAJoinNeedsTheKeyOfTheSession(t *testing.T) {
	e := newUserExit(t, 16)
	e.set(User{ID: "1", Key: e.keyA}, User{ID: "2", Key: e.keyB})
	a := e.must(e.keyA)
	for _, try := range []struct {
		key string
		ok  bool
	}{{e.keyB, false}, {e.keyA, true}} {
		c, err := net.Dial("tcp", e.address)
		if err != nil {
			t.Fatal(err)
		}
		defer c.Close()
		io.WriteString(c, productCarrierPreface)
		raw, _ := ParseKey(try.key)
		_, err = clientHandshake(c, productServiceKey(raw), a.id, 7, false)
		if (err == nil) != try.ok {
			t.Fatalf("join with own key=%v: %v", try.ok, err)
		}
	}
}

func TestSetUsersRefusesBadTables(t *testing.T) {
	e := newUserExit(t, 4)
	for i, bad := range [][]User{
		{{ID: "", Key: e.keyA}},
		{{ID: "1", Key: "short"}},
		{{ID: "1", Key: e.keyA}, {ID: "1", Key: e.keyB}},
		{{ID: "1", Key: e.keyA}, {ID: "2", Key: e.keyA}},
	} {
		if e.srv.SetUsers(bad) == nil {
			t.Fatalf("table %d was accepted", i)
		}
	}
	e.want(e.must(e.shared), "b", "B") // still the shared key
}

func TestFindingAUserIsQuick(t *testing.T) {
	e := newUserExit(t, 4)
	users := make([]User, 5000)
	for i := range users {
		users[i] = User{ID: fmt.Sprint(i), Key: fmt.Sprintf("%064x", i+1)}
	}
	e.set(users...)
	h0 := make([]byte, 32)
	started := time.Now()
	if u, _ := e.srv.users.Load().identify(h0, make([]byte, 32)); u != nil {
		t.Fatal("found nobody's key")
	}
	t.Logf("5000 users: %v", time.Since(started))
	e.want(e.must(strings.Repeat("0", 60)+"1388"), "a", "A") // the last one
}
