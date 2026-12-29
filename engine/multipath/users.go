package multipath

import (
	"crypto/hmac"
	"errors"
	"fmt"
	"slices"
	"sort"
	"time"
)

// A tunnel Landing can give every user a key of their own. Nothing changes on
// the wire: a client proves its key in CLIENT_FINISHED, before the Landing has
// shown any use of one, so the Landing finds out whose key it is by trying them.

// User may open Sessions with Key. Routes are the names it may use, nil means
// all of them. Custom allows destinations the client gives itself. Devices
// bounds its Sessions, 0 means no limit of its own.
type User struct {
	ID      string
	Key     string
	Devices int
	Routes  []string
	Custom  bool
}

// MaxUsers bounds the keys tried for one handshake, a few microseconds each.
const MaxUsers = 20000

// A Session is taken for a device that is gone when no Carrier is left, or none
// has answered for a while. It then makes room for a new one of the same user.
const (
	quietSession   = 3 * time.Second
	closedCarriers = 200 * time.Millisecond
)

type serverUser struct {
	User
	key    []byte
	routes map[string]bool
}

type userTable struct {
	list []*serverUser
	byID map[string]*serverUser
}

type UserStats struct {
	ID          string `json:"id"`
	Devices     int    `json:"devices"`
	Connections int    `json:"connections"`
}

func (u *serverUser) mayUse(route string, custom bool) bool {
	if custom {
		return u.Custom
	}
	return u.Routes == nil || u.routes[route]
}

// SetUsers replaces the keys that are accepted; from then on the key given to
// NewTunnelServer is not. Sessions of users that are gone, have another key or
// lost a permission end at once; a client that is still allowed comes back by
// itself. Everyone else is not touched.
func (srv *Server) SetUsers(users []User) error {
	if !srv.tunnel {
		return errors.New("only a tunnel Landing has users")
	}
	if len(users) > MaxUsers {
		return fmt.Errorf("more than %d users", MaxUsers)
	}
	table := &userTable{byID: make(map[string]*serverUser, len(users))}
	keys := make(map[string]bool, len(users))
	srv.routeUpdate.Lock()
	defer srv.routeUpdate.Unlock()
	old := srv.users.Load()
	for _, u := range users {
		if u.ID == "" || table.byID[u.ID] != nil || u.Devices < 0 {
			return fmt.Errorf("user %q is invalid or repeated", u.ID)
		}
		if keys[u.Key] {
			return fmt.Errorf("user %q has the key of another user", u.ID)
		}
		keys[u.Key] = true
		one := &serverUser{User: u}
		if old != nil && old.byID[u.ID] != nil && old.byID[u.ID].Key == u.Key {
			one.key = old.byID[u.ID].key
		} else {
			key, err := ParseKey(u.Key)
			if err != nil {
				return fmt.Errorf("user %q: %w", u.ID, err)
			}
			one.key = productServiceKey(key)
		}
		if u.Routes != nil {
			one.routes = make(map[string]bool, len(u.Routes))
			for _, r := range u.Routes {
				one.routes[r] = true
			}
		}
		table.byID[u.ID] = one
		table.list = append(table.list, one)
	}

	// Under mu, so that no Session can be registered for the old table later.
	srv.mu.Lock()
	srv.users.Store(table)
	var end []*Session
	for _, s := range srv.sessions {
		if s.user == nil || !table.covers(s.user) {
			end = append(end, s)
		} else {
			s.user = table.byID[s.user.ID]
		}
	}
	srv.mu.Unlock()
	for _, s := range end {
		s.Close()
	}
	return nil
}

// SetMaxSessions changes how many devices all users may connect together.
func (srv *Server) SetMaxSessions(n int) error {
	if n < 1 || n > MaxServerSessions {
		return fmt.Errorf("max_sessions must be 1-%d", MaxServerSessions)
	}
	srv.mu.Lock()
	defer srv.mu.Unlock()
	srv.maxSessions = n
	return nil
}

// covers reports whether u still exists with its key and every permission.
func (t *userTable) covers(u *serverUser) bool {
	now := t.byID[u.ID]
	if now == nil || !hmac.Equal(now.key, u.key) || u.Custom && !now.Custom {
		return false
	}
	if now.Routes == nil {
		return true
	}
	return u.Routes != nil && !slices.ContainsFunc(u.Routes, func(r string) bool { return !now.routes[r] })
}

// permitted reports whether the owner of s may use a destination.
func (srv *Server) permitted(s *Session, name string, custom bool) bool {
	if srv.users.Load() == nil {
		return true
	}
	srv.mu.Lock()
	u := s.user
	srv.mu.Unlock()
	return u != nil && u.mayUse(name, custom)
}

// identify returns whose key made a CLIENT_FINISHED, or nil.
func (t *userTable) identify(h0, clientFinished []byte) (*serverUser, []byte) {
	for _, u := range t.list {
		hs, err := handshakeSecretFor(u.key, h0)
		if err != nil {
			continue
		}
		cfk, err := finishedKey(hs, true)
		if err == nil && hmac.Equal(clientFinished, finishedVerify(cfk, h0)) {
			return u, hs
		}
	}
	return nil, nil
}

// admitUserLocked makes sure one more Session fits u. It returns a Session to
// close in its place, if there is one that no longer answers.
func (srv *Server) admitUserLocked(u *serverUser, now time.Time) (*Session, bool) {
	if u.Devices == 0 {
		return nil, true
	}
	count := 0
	var quiet *Session
	for _, s := range srv.sessions {
		select {
		case <-s.Done():
			continue
		default:
		}
		if s.user == nil || s.user.ID != u.ID {
			continue
		}
		count++
		if quiet == nil && s.deviceGone(now) {
			quiet = s
		}
	}
	if count < u.Devices {
		return nil, true
	}
	return quiet, quiet != nil && count == u.Devices
}

func (s *Session) deviceGone(now time.Time) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.noPathsSince.IsZero() {
		return now.Sub(s.noPathsSince) >= closedCarriers
	}
	for _, c := range s.paths {
		if c.active && (c.silentSince.IsZero() || now.Sub(c.silentSince) < quietSession) {
			return false
		}
	}
	return true
}

// UserSnapshots lists the users that are connected now.
func (srv *Server) UserSnapshots() []UserStats {
	now := time.Now()
	found := map[string]*UserStats{}
	srv.mu.Lock()
	type item struct {
		id string
		s  *Session
	}
	var items []item
	for _, s := range srv.sessions {
		if s.user != nil {
			items = append(items, item{s.user.ID, s})
		}
	}
	srv.mu.Unlock()
	for _, i := range items {
		select {
		case <-i.s.Done():
			continue
		default:
		}
		if i.s.deviceGone(now) {
			continue
		}
		u := found[i.id]
		if u == nil {
			u = &UserStats{ID: i.id}
			found[i.id] = u
		}
		u.Devices++
		u.Connections += int(i.s.serving.Load())
	}
	out := make([]UserStats, 0, len(found))
	for _, u := range found {
		out = append(out, *u)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	return out
}
