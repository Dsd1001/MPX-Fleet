package main

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"strconv"
	"sync"
	"time"
)

func idText(id int64) string         { return strconv.FormatInt(id, 10) }
func routeName(landing int64) string { return "l" + idText(landing) }

// live is what is only true now, and not worth keeping.
type live struct {
	mu     sync.Mutex
	exits  map[int64]*exitState
	relays map[string]relayState
}

type exitState struct {
	seen                      time.Time
	version, address, problem string
	users                     map[int64]online
}

type online struct{ devices, connections int }

type relayState struct {
	at time.Time
	ok bool
	ms int64
}

const exitTimeout = 45 * time.Second

func (e *exitState) online() bool { return e != nil && time.Since(e.seen) < exitTimeout }

type exitReport struct {
	Time                             int64
	Version, Boot, Revision, Problem string
	Users                            []struct {
		ID                   string
		Devices, Connections int
		Up, Down             int64
	}
}

type exitUser struct {
	ID      string `json:"id"`
	Key     string `json:"key"`
	Devices int64  `json:"devices"`
	Access  int    `json:"access"`
}

func (v *server) exitSync(r *http.Request, body []byte) (func([]byte) []byte, any, error) {
	var tunnel int64
	var secret string
	err := v.QueryRow("SELECT id,substr(token,?) FROM tunnels WHERE substr(token,1,?)=?", exitName+1, exitName, r.PathValue("id")).Scan(&tunnel, &secret)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil, nil
	}
	if err != nil {
		return nil, nil, err
	}
	plain, seal := readReport(body, secret)
	if seal == nil {
		return nil, nil, nil
	}
	out, err := v.exitAnswer(tunnel, plain, v.address(r))
	return seal, out, err
}

func (v *server) exitAnswer(tunnel int64, plain []byte, address string) (any, error) {
	var in exitReport
	err := json.Unmarshal(plain, &in)
	if err != nil {
		return nil, invalid("出口的报告不对")
	}
	if time.Since(time.Unix(in.Time, 0)).Abs() > clockWindow {
		return nil, &problem{400, "time", "出口服务器和面板的时间相差太多，请先校准时间"}
	}
	if in.Boot != "" {
		if err = v.record(tunnel, in, address); err != nil {
			return nil, err
		}
	}
	d, err := v.exitDocument(tunnel)
	if err != nil {
		return nil, err
	}
	if d["revision"] == in.Revision {
		return row{"api": apiVersion, "revision": in.Revision, "unchanged": true}, nil
	}
	return d, nil
}

func (v *server) record(tunnel int64, in exitReport, address string) error {
	state := &exitState{seen: time.Now(), version: shorten(in.Version, 32), address: address, problem: shorten(in.Problem, 300), users: map[int64]online{}}
	err := v.atomically(func(tx *sql.Tx) error {
		type counter struct {
			boot     string
			up, down int64
		}
		known := map[int64]counter{}
		rows, err := tx.Query("SELECT user_id,boot,up,down FROM counters WHERE tunnel_id=?", tunnel)
		if err != nil {
			return err
		}
		defer rows.Close()
		for rows.Next() {
			var id int64
			var c counter
			if err = rows.Scan(&id, &c.boot, &c.up, &c.down); err != nil {
				return err
			}
			known[id] = c
		}
		if err = rows.Err(); err != nil {
			return err
		}
		rows.Close()
		day := time.Now().Format(time.DateOnly)
		for _, u := range in.Users {
			id, err := strconv.ParseInt(u.ID, 10, 64)
			if err != nil {
				continue
			}
			if u.Devices > 0 {
				state.users[id] = online{u.Devices, u.Connections}
			}
			was := known[id]
			up, down := max(0, u.Up), max(0, u.Down)
			if was.boot == in.Boot {
				up, down = max(0, up-was.up), max(0, down-was.down)
			}
			if up+down == 0 {
				continue
			}
			done, err := tx.Exec("UPDATE users SET up=up+?, down=down+? WHERE id=?", up, down, id)
			if err != nil {
				return err
			}
			if n, _ := done.RowsAffected(); n == 0 {
				continue // deleted
			}
			if _, err = tx.Exec("INSERT OR REPLACE INTO counters VALUES(?,?,?,?,?)", tunnel, id, in.Boot, u.Up, u.Down); err != nil {
				return err
			}
			if _, err = tx.Exec("INSERT INTO traffic VALUES(?,?,?,?,?) ON CONFLICT DO UPDATE SET up=up+excluded.up, down=down+excluded.down", day, id, tunnel, up, down); err != nil {
				return err
			}
		}
		return nil
	})
	if err != nil {
		return err
	}
	v.live.mu.Lock()
	v.live.exits[tunnel] = state
	v.live.mu.Unlock()
	return nil
}

func (v *server) exitDocument(tunnel int64) (row, error) {
	var port, sessions int64
	var scheduler string
	var enabled bool
	if err := v.QueryRow("SELECT port,scheduler,max_sessions,enabled FROM tunnels WHERE id=?", tunnel).Scan(&port, &scheduler, &sessions, &enabled); err != nil {
		return nil, err
	}
	if scheduler == "weighted" {
		scheduler = "auto" // the speeds are known to the devices only
	}
	landings, err := list(v, "SELECT id,address,udp FROM landings WHERE tunnel_id=? AND enabled ORDER BY id", tunnel)
	if err != nil {
		return nil, err
	}
	routes := []row{}
	for _, l := range landings {
		one := row{"name": routeName(l["id"].(int64)), "tcp": l["address"]}
		if l["udp"] != "" {
			one["udp"] = l["udp"]
		}
		routes = append(routes, one)
	}
	permits, err := list(v, "SELECT p.group_id g,p.landing_id l FROM landing_groups p JOIN landings l ON l.id=p.landing_id WHERE l.tunnel_id=? AND l.enabled ORDER BY g,l.id", tunnel)
	if err != nil {
		return nil, err
	}
	access, byGroup := []map[string][]string{}, map[int64]int{}
	for _, p := range permits {
		g := p["g"].(int64)
		i, ok := byGroup[g]
		if !ok {
			i = len(access)
			byGroup[g] = i
			access = append(access, map[string][]string{"routes": {}})
		}
		access[i]["routes"] = append(access[i]["routes"], routeName(p["l"].(int64)))
	}
	users := []exitUser{}
	if enabled {
		rows, err := v.Query(`SELECT id,group_id,key_rotation,device_limit FROM users WHERE NOT disabled AND group_id IS NOT NULL
			AND (expires_at=0 OR expires_at>?) AND (traffic_limit=0 OR up+down<traffic_limit) ORDER BY id`, time.Now().Unix())
		if err != nil {
			return nil, err
		}
		defer rows.Close()
		for rows.Next() {
			var id, group, rotation, devices int64
			if err = rows.Scan(&id, &group, &rotation, &devices); err != nil {
				return nil, err
			}
			if i, ok := byGroup[group]; ok {
				users = append(users, exitUser{idText(id), v.userKey(id, rotation, tunnel), devices, i})
			}
		}
		if err = rows.Err(); err != nil {
			return nil, err
		}
	}
	d := row{"api": apiVersion, "interval": 10, "listen": port, "scheduler": scheduler, "max_sessions": sessions, "routes": routes, "access": access, "users": users}
	data, err := json.Marshal(d)
	if err != nil {
		return nil, err
	}
	sum := sha256.Sum256(data)
	d["revision"] = hex.EncodeToString(sum[:8])
	return d, nil
}

// watchRelays connects to every relay once a minute.
func (v *server) watchRelays(ctx context.Context) {
	for {
		v.checkRelays(ctx)
		select {
		case <-ctx.Done():
			return
		case <-time.After(time.Minute):
		}
	}
}

func (v *server) checkRelays(ctx context.Context) {
	relays, err := list(v, "SELECT DISTINCT host,port FROM relays WHERE enabled")
	if err != nil {
		return
	}
	var wait sync.WaitGroup
	slots := make(chan struct{}, 32)
	for _, r := range relays {
		address := net.JoinHostPort(r["host"].(string), idText(r["port"].(int64)))
		wait.Add(1)
		go func() {
			defer wait.Done()
			slots <- struct{}{}
			defer func() { <-slots }()
			started := time.Now()
			dialer := net.Dialer{Timeout: 5 * time.Second}
			c, err := dialer.DialContext(ctx, "tcp", address)
			if err == nil {
				c.Close()
			}
			v.live.mu.Lock()
			v.live.relays[address] = relayState{time.Now(), err == nil, time.Since(started).Milliseconds()}
			v.live.mu.Unlock()
		}()
	}
	wait.Wait()
}
