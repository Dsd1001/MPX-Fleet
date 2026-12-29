package multipath

import (
	"sort"
	"sync/atomic"
)

// userTraffic counts what a user sent and received, seen from the client. It
// outlives the Sessions and the user table, and only ever grows.
type userTraffic struct{ up, down atomic.Uint64 }

func (t *userTraffic) add(up, down int) {
	if t != nil {
		t.up.Add(uint64(max(0, up)))
		t.down.Add(uint64(max(0, down)))
	}
}

// UserTraffic is the payload of one user since the Server was made.
type UserTraffic struct {
	ID   string
	Up   uint64
	Down uint64
}

func (srv *Server) trafficOf(s *Session) *userTraffic {
	srv.mu.Lock()
	u := s.user
	srv.mu.Unlock()
	if u == nil {
		return nil
	}
	t, _ := srv.traffic.LoadOrStore(u.ID, new(userTraffic))
	return t.(*userTraffic)
}

// TrafficSnapshot lists every user that has moved data, connected or not.
func (srv *Server) TrafficSnapshot() []UserTraffic {
	var out []UserTraffic
	srv.traffic.Range(func(id, value any) bool {
		t := value.(*userTraffic)
		if u := (UserTraffic{id.(string), t.up.Load(), t.down.Load()}); u.Up+u.Down > 0 {
			out = append(out, u)
		}
		return true
	})
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	return out
}
