package main

import (
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net/http"
	"regexp"
	"strings"
	"time"
	"unicode/utf8"

	"golang.org/x/crypto/bcrypt"
)

const portalPrefix = "/api/portal" // for the web pages

var accountName = regexp.MustCompile(`^[^\s\x00-\x1f<>"'&/\\]{2,64}$`)

var platforms = []string{"windows", "macos", "android", "linux", "ios", "other"}

func (v *server) clientRoutes() {
	v.sealed("GET /s/{token}", v.subscribe)
	v.sealed("POST /api/v1/sync/{id}", v.exitSync)

	v.handle("GET "+portalPrefix+"/info", func(*http.Request) (any, error) {
		items, err := v.downloads()
		return row{"name": v.name(), "downloads": items}, err
	})
	v.handle("POST "+portalPrefix+"/login", v.login)
	v.handle("POST "+portalPrefix+"/register", v.register)
	for pattern, h := range map[string]func(*http.Request, *account) (any, error){
		"POST /logout": func(_ *http.Request, a *account) (any, error) {
			_, err := v.Exec("DELETE FROM sessions WHERE id=?", a.session)
			return row{"ok": true}, err
		},
		"GET /me": func(r *http.Request, a *account) (any, error) {
			c, err := v.config(a)
			if err != nil {
				return nil, err
			}
			// The page shows where the landings are on a device, and nothing that
			// belongs to the client alone.
			landings := []row{}
			for _, t := range c["tunnels"].([]tunnelDocument) {
				for _, e := range t.Landings.Entries {
					landings = append(landings, row{"name": e.Name, "tunnel": t.Name, "listen_port": e.ListenPort})
				}
			}
			devices, err := v.devices(a.id)
			return row{"account": c["account"], "landings": landings, "devices": devices, "subscription": v.subscription(r, a.link)}, err
		},
		"POST /reset": func(r *http.Request, a *account) (any, error) {
			link, err := v.resetLink(a.id)
			return row{"subscription": v.subscription(r, link)}, err
		},
		"POST /device": func(r *http.Request, a *account) (any, error) {
			var in identified
			if err := body(r, &in); err != nil {
				return nil, err
			}
			return row{"ok": true}, v.atomically(func(tx *sql.Tx) error { return removeDevice(tx, a.id, in.ID) })
		},
		"POST /password": v.changePassword,
	} {
		method, path, _ := strings.Cut(pattern, " ")
		v.handle(method+" "+portalPrefix+path, func(r *http.Request) (any, error) {
			a, err := v.signedIn(r)
			if err != nil {
				return nil, err
			}
			return h(r, a)
		})
	}
}

func (v *server) name() string { return v.setting("name", "MPX Provision") }

func (v *server) downloads() ([]row, error) {
	return list(v, "SELECT platform,version,url,sha256,notes FROM downloads ORDER BY platform")
}

func shorten(s string, limit int) string {
	if s = strings.TrimSpace(s); utf8.RuneCountInString(s) > limit {
		s = string([]rune(s)[:limit])
	}
	return s
}

func (v *server) login(r *http.Request) (any, error) {
	var in struct{ Account, Password string }
	if err := body(r, &in); err != nil {
		return nil, err
	}
	keys := []string{"name:" + strings.ToLower(in.Account), "address:" + v.address(r)}
	if !v.tries.allowed(keys...) {
		return nil, &problem{429, "rate_limited", "尝试次数太多，请十分钟后再试"}
	}
	var id int64
	var disabled, admin bool
	hash := string(nobody)
	err := v.QueryRow("SELECT id,password,disabled,admin FROM users WHERE name=?", in.Account).Scan(&id, &hash, &disabled, &admin)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return nil, err
	}
	if bcrypt.CompareHashAndPassword([]byte(hash), []byte(in.Password)) != nil || id == 0 {
		v.tries.failed(keys...)
		return nil, &problem{401, "login_failed", "账号或密码不对"}
	}
	if disabled {
		return nil, &problem{403, "account_disabled", "账号已停用，请联系管理员"}
	}
	token, now := randomHex(32), time.Now().Unix()
	err = v.atomically(func(tx *sql.Tx) error {
		if _, err := tx.Exec("DELETE FROM sessions WHERE last_seen<?", now-webSession); err != nil {
			return err
		}
		_, err := tx.Exec("INSERT INTO sessions(token,user_id,last_seen) VALUES(?,?,?)", hashToken(token), id, now)
		return err
	})
	if err != nil {
		return nil, err
	}
	// admin only tells the web pages which one to open.
	return row{"token": token, "admin": admin}, nil
}

func (v *server) register(r *http.Request) (any, error) {
	var in struct{ Account, Password, Invite string }
	if err := body(r, &in); err != nil {
		return nil, err
	}
	keys := []string{"address:" + v.address(r)}
	if !v.tries.allowed(keys...) {
		return nil, &problem{429, "rate_limited", "尝试次数太多，请十分钟后再试"}
	}
	if !accountName.MatchString(in.Account) {
		return nil, invalid("账号需要 2 到 64 个字符，不能有空格和特殊符号")
	}
	hash, err := hashPassword(in.Password)
	if err != nil {
		return nil, err
	}
	now := time.Now().Unix()
	err = v.atomically(func(tx *sql.Tx) error {
		var id, days, traffic, devices int64
		var group sql.NullInt64
		err := tx.QueryRow("SELECT id,group_id,days,traffic_limit,device_limit FROM invites WHERE code=? AND uses>0 AND (expires_at=0 OR expires_at>?)",
			strings.TrimSpace(in.Invite), now).Scan(&id, &group, &days, &traffic, &devices)
		if errors.Is(err, sql.ErrNoRows) {
			v.tries.failed(keys...)
			return invalid("邀请码无效或已用完")
		}
		if err != nil {
			return err
		}
		var taken bool
		if err = tx.QueryRow("SELECT EXISTS(SELECT 1 FROM users WHERE name=?)", in.Account).Scan(&taken); err != nil {
			return err
		}
		if taken {
			return invalid("这个账号已经有人用了")
		}
		var expires int64
		if days > 0 {
			expires = now + days*24*3600
		}
		if _, err = tx.Exec("INSERT INTO users(name,password,group_id,expires_at,traffic_limit,device_limit,link,created_at) VALUES(?,?,?,?,?,?,?,?)",
			in.Account, hash, group, expires, traffic, devices, randomHex(24), now); err != nil {
			return err
		}
		_, err = tx.Exec("UPDATE invites SET uses=uses-1 WHERE id=?", id)
		return err
	})
	return row{"ok": true}, err
}

func (v *server) changePassword(r *http.Request, a *account) (any, error) {
	var in struct{ Old, New string }
	if err := body(r, &in); err != nil {
		return nil, err
	}
	key := "name:" + strings.ToLower(a.name)
	if !v.tries.allowed(key) {
		return nil, &problem{429, "rate_limited", "尝试次数太多，请十分钟后再试"}
	}
	var hash string
	if err := v.QueryRow("SELECT password FROM users WHERE id=?", a.id).Scan(&hash); err != nil {
		return nil, err
	}
	if bcrypt.CompareHashAndPassword([]byte(hash), []byte(in.Old)) != nil {
		v.tries.failed(key)
		return nil, invalid("现在的密码不对")
	}
	next, err := hashPassword(in.New)
	if err != nil {
		return nil, err
	}
	// Whoever knew the old password is out of the web pages. The subscription stays.
	return row{"ok": true}, v.atomically(func(tx *sql.Tx) error {
		if _, err := tx.Exec("UPDATE users SET password=? WHERE id=?", next, a.id); err != nil {
			return err
		}
		_, err := tx.Exec("DELETE FROM sessions WHERE user_id=? AND id<>?", a.id, a.session)
		return err
	})
}

func (v *server) subscription(r *http.Request, token string) string {
	return v.publicURL(r) + "/s/" + token
}

func (v *server) resetLink(user int64) (string, error) {
	link := randomHex(24)
	return link, v.atomically(func(tx *sql.Tx) error {
		if _, err := tx.Exec("DELETE FROM devices WHERE user_id=?", user); err != nil {
			return err
		}
		_, err := tx.Exec("UPDATE users SET link=?, key_rotation=key_rotation+1 WHERE id=?", link, user)
		return err
	})
}

type tunnelDocument struct {
	SchemaVersion int    `json:"schema_version"`
	Kind          string `json:"kind"`
	ID            string `json:"id"`
	Name          string `json:"name"`
	Tunnel        struct {
		TransportKey  string          `json:"transport_key"`
		SchedulerMode string          `json:"scheduler_mode"`
		Relays        []relayDocument `json:"relays"`
	} `json:"tunnel"`
	Landings struct {
		Entries []entryDocument `json:"entries"`
	} `json:"landings"`
}

type relayDocument struct {
	Host         string  `json:"host"`
	Port         int     `json:"port"`
	DownloadMbps float64 `json:"download_mbps,omitempty"`
	UploadMbps   float64 `json:"upload_mbps,omitempty"`
}

type entryDocument struct {
	Route      string `json:"route"`
	Name       string `json:"name"`
	ListenPort int    `json:"listen_port"`
}

func (v *server) config(a *account) (row, error) {
	status := a.status(time.Now())
	tunnels := []tunnelDocument{}
	if status == "active" {
		var err error
		if tunnels, err = v.tunnelsFor(a); err != nil {
			return nil, err
		}
		if len(tunnels) == 0 {
			status = "no_group"
		}
	}
	data, err := json.Marshal(tunnels)
	if err != nil {
		return nil, err
	}
	downloads, err := v.downloads()
	if err != nil {
		return nil, err
	}
	sum := sha256.Sum256(data)
	return row{"api": apiVersion, "name": v.name(), "downloads": downloads, "revision": hex.EncodeToString(sum[:8]), "interval": 60, "tunnels": tunnels,
		"account": row{"name": a.name, "group": a.groupName, "status": status, "expires_at": a.expires, "device_limit": a.devices,
			"traffic": row{"used": a.up + a.down, "limit": a.traffic}}}, nil
}

func (v *server) tunnelsFor(a *account) ([]tunnelDocument, error) {
	entries, err := v.Query(`SELECT t.id,t.name,t.scheduler,l.id,l.name,l.local_port FROM landings l JOIN tunnels t ON t.id=l.tunnel_id
		JOIN landing_groups p ON p.landing_id=l.id WHERE p.group_id=? AND l.enabled AND t.enabled ORDER BY t.sort,t.id,l.sort,l.id`, a.group)
	if err != nil {
		return nil, err
	}
	defer entries.Close()
	var all []*tunnelDocument
	byID := map[int64]*tunnelDocument{}
	for entries.Next() {
		var tunnel, landing int64
		var name, scheduler, label string
		var port int
		if err = entries.Scan(&tunnel, &name, &scheduler, &landing, &label, &port); err != nil {
			return nil, err
		}
		d := byID[tunnel]
		if d == nil {
			d = &tunnelDocument{SchemaVersion: 4, Kind: "tunnel", ID: idText(tunnel), Name: name}
			d.Tunnel.TransportKey = v.userKey(a.id, a.rotation, tunnel)
			d.Tunnel.SchedulerMode = scheduler
			byID[tunnel] = d
			all = append(all, d)
		}
		d.Landings.Entries = append(d.Landings.Entries, entryDocument{routeName(landing), label, port})
	}
	if err = entries.Err(); err != nil {
		return nil, err
	}
	entries.Close()
	relays, err := v.Query("SELECT tunnel_id,host,port,download_mbps,upload_mbps FROM relays WHERE enabled ORDER BY sort,id")
	if err != nil {
		return nil, err
	}
	defer relays.Close()
	for relays.Next() {
		var tunnel int64
		var r relayDocument
		if err = relays.Scan(&tunnel, &r.Host, &r.Port, &r.DownloadMbps, &r.UploadMbps); err != nil {
			return nil, err
		}
		if d := byID[tunnel]; d != nil {
			if d.Tunnel.SchedulerMode != "weighted" {
				r.DownloadMbps, r.UploadMbps = 0, 0
			}
			d.Tunnel.Relays = append(d.Tunnel.Relays, r)
		}
	}
	out := []tunnelDocument{}
	for _, d := range all {
		if len(d.Tunnel.Relays) > 0 {
			out = append(out, *d)
		}
	}
	return out, relays.Err()
}
