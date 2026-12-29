package main

import (
	"database/sql"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"
)

const adminPrefix = "/api/admin/"

type adminHandler func(r *http.Request, a *account) (any, error)

func (v *server) admin(pattern string, h adminHandler) {
	method, path, _ := strings.Cut(pattern, " ")
	v.handle(method+" "+adminPrefix+path, func(r *http.Request) (any, error) {
		a, err := v.signedIn(r)
		if err != nil {
			return nil, err
		}
		if !a.admin || a.disabled || a.device != "" {
			return nil, &problem{403, "forbidden", "需要用管理员账号登录网页"}
		}
		return h(r, a)
	})
}

// change is an admin handler that writes, and is kept in the log.
func change[T any](v *server, path string, f func(tx *sql.Tx, in T) (string, error)) {
	v.admin("POST "+path, func(r *http.Request, a *account) (any, error) {
		var in T
		if err := body(r, &in); err != nil {
			return nil, err
		}
		return row{"ok": true}, v.atomically(func(tx *sql.Tx) error {
			action, err := f(tx, in)
			if err != nil {
				return friendly(err)
			}
			return writeLog(tx, a.name, action)
		})
	})
}

func writeLog(tx *sql.Tx, admin, action string) error {
	if _, err := tx.Exec("INSERT INTO logs(at,admin,action) VALUES(?,?,?)", time.Now().Unix(), admin, action); err != nil {
		return err
	}
	_, err := tx.Exec("DELETE FROM logs WHERE id<=(SELECT MAX(id)-2000 FROM logs)")
	return err
}

func friendly(err error) error {
	switch text := err.Error(); {
	case strings.Contains(text, "landings.local_port"):
		return invalid("这个本地端口已被其他落地使用")
	case strings.Contains(text, "relays."):
		return invalid("这台中转机已经添加过了")
	case strings.Contains(text, "users.name"):
		return invalid("这个账号已经存在")
	case strings.Contains(text, "groups.name"):
		return invalid("这个权限组名称已经存在")
	case strings.Contains(text, "FOREIGN KEY"):
		return invalid("选择的隧道或权限组已经不存在，请刷新页面")
	}
	return err
}

type identified struct{ ID int64 }

func remove(v *server, table, what string) {
	change(v, table+"/delete", func(tx *sql.Tx, in identified) (string, error) {
		column := "name"
		if table == "invites" {
			column = "code"
		}
		var name string
		if err := tx.QueryRow("SELECT "+column+" FROM "+table+" WHERE id=?", in.ID).Scan(&name); err != nil {
			return "", errNotFound
		}
		if table == "users" {
			if err := keepAdmin(tx, in.ID); err != nil {
				return "", err
			}
		}
		_, err := tx.Exec("DELETE FROM "+table+" WHERE id=?", in.ID)
		return "删除" + what + " " + name, err
	})
}

// keepAdmin refuses what would lock everyone out.
func keepAdmin(tx *sql.Tx, without int64) error {
	var others int
	if err := tx.QueryRow("SELECT COUNT(*) FROM users WHERE admin AND NOT disabled AND id<>?", without).Scan(&others); err != nil {
		return err
	}
	if others == 0 {
		return invalid("至少要保留一个能登录的管理员")
	}
	return nil
}

func written(result sql.Result, err error) error {
	if err != nil {
		return err
	}
	if n, _ := result.RowsAffected(); n == 0 {
		return errNotFound
	}
	return nil
}

var hostName = regexp.MustCompile(`^(?i:[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)(\.(?i:[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?))+$`)

func checkDestination(address string) error {
	host, port, err := net.SplitHostPort(address)
	n, e := strconv.Atoi(port)
	if err != nil || e != nil || n < 1 || n > 65535 || net.ParseIP(host) == nil && host != "localhost" && !hostName.MatchString(host) {
		return invalid("地址「" + address + "」不对，需要「IP:端口」或「域名:端口」")
	}
	return nil
}

func needName(name string) (string, error) {
	if name = strings.TrimSpace(name); name == "" || len([]rune(name)) > 64 {
		return "", invalid("请填写名称（最多 64 个字）")
	}
	return name, nil
}

func (v *server) adminRoutes() {
	v.admin("GET overview", v.overview)
	v.admin("GET groups", func(*http.Request, *account) (any, error) {
		return list(v, `SELECT g.id,g.name,g.note,(SELECT COUNT(*) FROM users WHERE group_id=g.id) users,(SELECT COUNT(*) FROM landing_groups WHERE group_id=g.id) landings FROM groups g ORDER BY g.id`)
	})
	change(v, "groups/save", func(tx *sql.Tx, in struct {
		ID         int64
		Name, Note string
	}) (string, error) {
		name, err := needName(in.Name)
		if err != nil {
			return "", err
		}
		if in.ID == 0 {
			_, err = tx.Exec("INSERT INTO groups(name,note) VALUES(?,?)", name, in.Note)
		} else {
			err = written(tx.Exec("UPDATE groups SET name=?,note=? WHERE id=?", name, in.Note, in.ID))
		}
		return "保存权限组 " + name, err
	})
	remove(v, "groups", "权限组")
	v.userRoutes()
	v.tunnelRoutes()

	v.admin("GET invites", func(*http.Request, *account) (any, error) {
		return list(v, "SELECT i.*,g.name group_name FROM invites i LEFT JOIN groups g ON g.id=i.group_id ORDER BY i.id DESC")
	})
	change(v, "invites/save", func(tx *sql.Tx, in struct {
		Group                     *int64 `json:"group_id"`
		Uses, Days, Count         int64
		Traffic, Devices, Expires int64
		Note                      string
	}) (string, error) {
		if in.Count == 0 {
			in.Count = 1
		}
		if in.Uses < 1 || in.Days < 0 || in.Traffic < 0 || in.Devices < 0 || in.Count < 1 || in.Count > 200 {
			return "", invalid("请检查填写的数字")
		}
		for range in.Count {
			if _, err := tx.Exec("INSERT INTO invites(code,group_id,uses,days,traffic_limit,device_limit,expires_at,note) VALUES(?,?,?,?,?,?,?,?)",
				randomHex(8), in.Group, in.Uses, in.Days, in.Traffic, in.Devices, in.Expires, in.Note); err != nil {
				return "", err
			}
		}
		return fmt.Sprintf("生成 %d 个邀请码", in.Count), nil
	})
	remove(v, "invites", "邀请码")

	v.admin("GET settings", func(r *http.Request, _ *account) (any, error) {
		return row{"name": v.setting("name", "MPX Provision"), "public_url": v.setting("public_url", ""), "detected_url": v.publicURL(r), "version": version}, nil
	})
	change(v, "settings/save", func(tx *sql.Tx, in struct {
		Name   string
		Public string `json:"public_url"`
	}) (string, error) {
		name, err := needName(in.Name)
		if err != nil {
			return "", err
		}
		in.Public = strings.TrimRight(strings.TrimSpace(in.Public), "/")
		if u, err := url.Parse(in.Public); in.Public != "" && (err != nil || u.Scheme != "http" && u.Scheme != "https" || u.Host == "" || u.Path != "" || u.RawQuery != "") {
			return "", invalid("面板地址需要是 https://域名 或 http://IP:端口")
		}
		for key, value := range map[string]string{"name": name, "public_url": in.Public} {
			if _, err := tx.Exec("INSERT OR REPLACE INTO settings VALUES(?,?)", key, value); err != nil {
				return "", err
			}
		}
		return "修改系统设置", nil
	})
	change(v, "downloads/save", func(tx *sql.Tx, in struct{ Platform, Version, URL, Sha256, Notes string }) (string, error) {
		if !slices.Contains(platforms, in.Platform) {
			return "", invalid("平台无效")
		}
		if in.URL == "" {
			_, err := tx.Exec("DELETE FROM downloads WHERE platform=?", in.Platform)
			return "取消 " + in.Platform + " 的下载", err
		}
		if u, err := url.Parse(in.URL); err != nil || u.Scheme != "https" && u.Scheme != "http" || u.Host == "" {
			return "", invalid("下载地址无效")
		}
		if in.Version = strings.TrimSpace(in.Version); in.Version == "" {
			return "", invalid("请填写版本号")
		}
		_, err := tx.Exec("INSERT OR REPLACE INTO downloads VALUES(?,?,?,?,?)", in.Platform, in.Version, in.URL, strings.TrimSpace(in.Sha256), in.Notes)
		return "设置 " + in.Platform + " 的下载", err
	})
	v.admin("GET logs", func(*http.Request, *account) (any, error) {
		return list(v, "SELECT at,admin,action FROM logs ORDER BY id DESC LIMIT 300")
	})
}

func (v *server) overview(*http.Request, *account) (any, error) {
	day := time.Now().Format(time.DateOnly)
	counts, err := list(v, `SELECT (SELECT COUNT(*) FROM users) users, (SELECT COUNT(*) FROM tunnels) tunnels, (SELECT COUNT(*) FROM landings) landings,
		(SELECT COALESCE(SUM(up+down),0) FROM traffic WHERE day=?) today`, day)
	if err != nil {
		return nil, err
	}
	days, err := list(v, "SELECT day,SUM(up) up,SUM(down) down FROM traffic WHERE day>? GROUP BY day ORDER BY day", time.Now().AddDate(0, 0, -30).Format(time.DateOnly))
	if err != nil {
		return nil, err
	}
	top, err := list(v, "SELECT u.name,SUM(t.up+t.down) used FROM traffic t JOIN users u ON u.id=t.user_id WHERE t.day=? GROUP BY u.id ORDER BY used DESC LIMIT 10", day)
	if err != nil {
		return nil, err
	}
	out := counts[0]
	out["days"], out["top"] = days, top
	users, devices, exits := map[int64]bool{}, 0, 0
	v.live.mu.Lock()
	defer v.live.mu.Unlock()
	for _, e := range v.live.exits {
		if e.online() {
			exits++
			for id, u := range e.users {
				users[id] = true
				devices += u.devices
			}
		}
	}
	out["online_users"], out["online_devices"], out["online_exits"] = len(users), devices, exits
	return out, nil
}

type userInput struct {
	ID              int64
	Name, Password  string
	Group           *int64 `json:"group_id"`
	Admin, Disabled bool
	Expires         int64 `json:"expires_at"`
	Traffic         int64 `json:"traffic_limit"`
	Devices         int64 `json:"device_limit"`
	Note            string
}

func (u *userInput) check() error {
	if u.Group != nil && *u.Group == 0 {
		u.Group = nil
	}
	if u.Name = strings.TrimSpace(u.Name); !accountName.MatchString(u.Name) {
		return invalid("账号需要 2 到 64 个字符，不能有空格和特殊符号")
	}
	if u.Expires < 0 || u.Traffic < 0 || u.Devices < 0 || u.Devices > 1000 {
		return invalid("到期时间、流量或设备数不对")
	}
	return nil
}

func (u *userInput) insert(tx *sql.Tx, hash string) error {
	_, err := tx.Exec("INSERT INTO users(name,password,group_id,admin,disabled,expires_at,traffic_limit,device_limit,note,link,created_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
		u.Name, hash, u.Group, u.Admin, u.Disabled, u.Expires, u.Traffic, u.Devices, u.Note, randomHex(24), time.Now().Unix())
	return err
}

func (v *server) userRoutes() {
	v.admin("GET users", func(r *http.Request, _ *account) (any, error) {
		q := r.URL.Query()
		page, _ := strconv.Atoi(q.Get("page"))
		where, args := "1=1", []any{}
		if s := strings.TrimSpace(q.Get("q")); s != "" {
			where += " AND (instr(lower(u.name),lower(?)) OR instr(lower(u.note),lower(?)))"
			args = append(args, s, s)
		}
		if g := q.Get("group"); g != "" {
			where += " AND u.group_id=?"
			args = append(args, g)
		}
		var total int64
		if err := v.QueryRow("SELECT COUNT(*) FROM users u WHERE "+where, args...).Scan(&total); err != nil {
			return nil, err
		}
		items, err := list(v, `SELECT u.id,u.name,u.group_id,g.name group_name,u.admin,u.disabled,u.expires_at,u.traffic_limit,u.device_limit,u.up,u.down,u.note,u.created_at,
			(SELECT COUNT(*) FROM sessions WHERE user_id=u.id AND device<>'') devices FROM users u LEFT JOIN groups g ON g.id=u.group_id WHERE `+where+
			" ORDER BY u.id DESC LIMIT 50 OFFSET ?", append(args, max(0, page)*50)...)
		if err != nil {
			return nil, err
		}
		online := map[int64]int{}
		v.live.mu.Lock()
		for _, e := range v.live.exits {
			if e.online() {
				for id, u := range e.users {
					online[id] = max(online[id], u.devices) // a device is on every tunnel
				}
			}
		}
		v.live.mu.Unlock()
		for _, i := range items {
			i["online"] = online[i["id"].(int64)]
		}
		return row{"total": total, "items": items}, nil
	})
	change(v, "users/save", func(tx *sql.Tx, in userInput) (string, error) {
		if err := in.check(); err != nil {
			return "", err
		}
		hash, err := "", error(nil)
		if in.Password != "" || in.ID == 0 {
			if hash, err = hashPassword(in.Password); err != nil {
				return "", err
			}
		}
		if in.ID == 0 {
			return "新建用户 " + in.Name, in.insert(tx, hash)
		}
		if !in.Admin || in.Disabled {
			var was bool
			if err = tx.QueryRow("SELECT admin AND NOT disabled FROM users WHERE id=?", in.ID).Scan(&was); err != nil {
				return "", errNotFound
			}
			if was {
				if err = keepAdmin(tx, in.ID); err != nil {
					return "", err
				}
			}
		}
		if err = written(tx.Exec("UPDATE users SET name=?,group_id=?,admin=?,disabled=?,expires_at=?,traffic_limit=?,device_limit=?,note=? WHERE id=?",
			in.Name, in.Group, in.Admin, in.Disabled, in.Expires, in.Traffic, in.Devices, in.Note, in.ID)); err != nil {
			return "", err
		}
		if hash != "" {
			if _, err = tx.Exec("UPDATE users SET password=? WHERE id=?", hash, in.ID); err == nil {
				_, err = tx.Exec("DELETE FROM sessions WHERE user_id=? AND device=''", in.ID)
			}
		}
		return "修改用户 " + in.Name, err
	})
	remove(v, "users", "用户")
	v.admin("POST users/batch", func(r *http.Request, a *account) (any, error) {
		var in struct {
			userInput
			Count int
		}
		if err := body(r, &in); err != nil {
			return nil, err
		}
		if in.Count < 1 || in.Count > 500 {
			return nil, invalid("一次可以新建 1 到 500 个用户")
		}
		type made struct{ Name, Password, hash string }
		users := make([]made, in.Count)
		work := make(chan int)
		failed := make(chan error, 8)
		for range 8 { // bcrypt is slow on purpose
			go func() {
				var last error
				for i := range work {
					users[i].Name, users[i].Password = fmt.Sprintf("%s%03d", strings.TrimSpace(in.Name), i+1), randomHex(6)
					hash, err := hashPassword(users[i].Password)
					if users[i].hash = hash; err != nil {
						last = err
					}
				}
				failed <- last
			}()
		}
		for i := range users {
			work <- i
		}
		close(work)
		for range 8 {
			if err := <-failed; err != nil {
				return nil, err
			}
		}
		out := []row{}
		err := v.atomically(func(tx *sql.Tx) error {
			for _, u := range users {
				one := in.userInput
				one.Name, one.Admin = u.Name, false
				if err := one.check(); err != nil {
					return err
				}
				if err := one.insert(tx, u.hash); err != nil {
					return friendly(err)
				}
				out = append(out, row{"name": u.Name, "password": u.Password})
			}
			return writeLog(tx, a.name, fmt.Sprintf("批量新建 %d 个用户 %s…", in.Count, in.Name))
		})
		return row{"items": out}, err
	})
	change(v, "users/reset-traffic", func(tx *sql.Tx, in identified) (string, error) {
		return "清零用户 " + idText(in.ID) + " 的流量", written(tx.Exec("UPDATE users SET up=0,down=0 WHERE id=?", in.ID))
	})
	v.admin("GET users/{id}/detail", func(r *http.Request, _ *account) (any, error) {
		id, _ := strconv.ParseInt(r.PathValue("id"), 10, 64)
		var link string
		if err := v.QueryRow("SELECT link FROM users WHERE id=?", id).Scan(&link); errors.Is(err, sql.ErrNoRows) {
			return nil, errNotFound
		} else if err != nil {
			return nil, err
		}
		devices, err := list(v, "SELECT device id,name,platform,version,last_seen FROM sessions WHERE user_id=? AND device<>'' ORDER BY last_seen DESC", id)
		if err != nil {
			return nil, err
		}
		days, err := list(v, "SELECT day,SUM(up) up,SUM(down) down FROM traffic WHERE user_id=? GROUP BY day ORDER BY day DESC LIMIT 30", id)
		return row{"link": v.link(r, link)["url"], "devices": devices, "days": days}, err
	})
	v.admin("POST users/remove-device", func(r *http.Request, a *account) (any, error) {
		var in struct {
			ID     int64
			Device string
		}
		if err := body(r, &in); err != nil {
			return nil, err
		}
		if err := v.removeDevice(in.ID, in.Device); err != nil {
			return nil, err
		}
		return row{"ok": true}, v.atomically(func(tx *sql.Tx) error { return writeLog(tx, a.name, "移除用户 "+idText(in.ID)+" 的一台设备") })
	})
	v.admin("POST users/reset-link", func(r *http.Request, a *account) (any, error) {
		var in identified
		if err := body(r, &in); err != nil {
			return nil, err
		}
		link, err := v.resetLink(in.ID)
		if err != nil {
			return nil, err
		}
		return v.link(r, link), v.atomically(func(tx *sql.Tx) error {
			return writeLog(tx, a.name, "重置用户 "+idText(in.ID)+" 的个人链接和密钥")
		})
	})
}

func (v *server) tunnelRoutes() {
	v.admin("GET tunnels", func(r *http.Request, _ *account) (any, error) {
		items, err := list(v, `SELECT t.*,(SELECT COUNT(*) FROM relays WHERE tunnel_id=t.id AND enabled) relays,(SELECT COUNT(*) FROM landings WHERE tunnel_id=t.id AND enabled) landings FROM tunnels t ORDER BY t.sort,t.id`)
		if err != nil {
			return nil, err
		}
		base := v.publicURL(r) + prefix + "/exit/"
		v.live.mu.Lock()
		defer v.live.mu.Unlock()
		for _, i := range items {
			i["sync"] = base + i["token"].(string)
			delete(i, "token")
			e := v.live.exits[i["id"].(int64)]
			i["online"] = e.online()
			if e != nil {
				devices := 0
				for _, u := range e.users {
					devices += u.devices
				}
				i["seen"], i["exit_version"], i["exit_address"], i["problem"], i["devices"] = e.seen.Unix(), e.version, e.address, e.problem, devices
			}
		}
		return items, nil
	})
	change(v, "tunnels/save", func(tx *sql.Tx, in struct {
		ID, Port, Sort        int64
		Name, Note, Scheduler string
		Sessions              int64 `json:"max_sessions"`
		Enabled               bool
	}) (string, error) {
		name, err := needName(in.Name)
		if err != nil {
			return "", err
		}
		if in.Port < 1024 || in.Port > 65535 {
			return "", invalid("出口端口需要在 1024 到 65535 之间")
		}
		if in.Sessions < 1 || in.Sessions > 1024 {
			return "", invalid("最多在线设备数需要在 1 到 1024 之间")
		}
		if !slices.Contains([]string{"auto", "aggregate", "protect", "weighted"}, in.Scheduler) {
			return "", invalid("调度方式无效")
		}
		if in.ID == 0 {
			_, err = tx.Exec("INSERT INTO tunnels(name,port,scheduler,max_sessions,enabled,sort,note,token) VALUES(?,?,?,?,?,?,?,?)", name, in.Port, in.Scheduler, in.Sessions, in.Enabled, in.Sort, in.Note, randomHex(24))
		} else {
			err = written(tx.Exec("UPDATE tunnels SET name=?,port=?,scheduler=?,max_sessions=?,enabled=?,sort=?,note=? WHERE id=?", name, in.Port, in.Scheduler, in.Sessions, in.Enabled, in.Sort, in.Note, in.ID))
			if err == nil {
				err = checkWeighted(tx, in.ID)
			}
		}
		return "保存隧道 " + name, err
	})
	change(v, "tunnels/reset", func(tx *sql.Tx, in identified) (string, error) {
		return "重置隧道 " + idText(in.ID) + " 的同步地址", written(tx.Exec("UPDATE tunnels SET token=? WHERE id=?", randomHex(24), in.ID))
	})
	remove(v, "tunnels", "隧道")

	v.admin("GET relays", func(*http.Request, *account) (any, error) {
		items, err := list(v, "SELECT r.*,t.name tunnel_name FROM relays r JOIN tunnels t ON t.id=r.tunnel_id ORDER BY t.sort,t.id,r.sort,r.id")
		v.live.mu.Lock()
		defer v.live.mu.Unlock()
		for _, i := range items {
			if s, ok := v.live.relays[net.JoinHostPort(i["host"].(string), idText(i["port"].(int64)))]; ok {
				i["checked"], i["ok"], i["ms"] = s.at.Unix(), s.ok, s.ms
			}
		}
		return items, err
	})
	v.admin("POST relays/check", func(r *http.Request, _ *account) (any, error) {
		v.checkRelays(r.Context())
		return row{"ok": true}, nil
	})
	change(v, "relays/save", func(tx *sql.Tx, in struct {
		ID, Port, Sort int64
		Tunnel         int64 `json:"tunnel_id"`
		Name, Host     string
		Down           float64 `json:"download_mbps"`
		Up             float64 `json:"upload_mbps"`
		Enabled        bool
	}) (string, error) {
		in.Host = strings.TrimSpace(in.Host)
		if ip := net.ParseIP(in.Host); ip == nil || ip.To4() == nil || ip.IsUnspecified() || ip.IsMulticast() {
			return "", invalid("中转机需要填 IPv4 地址")
		}
		if in.Port < 1 || in.Port > 65535 || in.Down < 0 || in.Up < 0 || in.Down > 100000 || in.Up > 100000 {
			return "", invalid("端口或带宽不对")
		}
		if in.Name = strings.TrimSpace(in.Name); in.Name == "" {
			in.Name = in.Host
		}
		name, err := needName(in.Name)
		if err != nil {
			return "", err
		}
		if in.ID == 0 {
			_, err = tx.Exec("INSERT INTO relays(tunnel_id,name,host,port,download_mbps,upload_mbps,enabled,sort) VALUES(?,?,?,?,?,?,?,?)", in.Tunnel, name, in.Host, in.Port, in.Down, in.Up, in.Enabled, in.Sort)
		} else {
			err = written(tx.Exec("UPDATE relays SET tunnel_id=?,name=?,host=?,port=?,download_mbps=?,upload_mbps=?,enabled=?,sort=? WHERE id=?", in.Tunnel, name, in.Host, in.Port, in.Down, in.Up, in.Enabled, in.Sort, in.ID))
		}
		if err == nil {
			var count int
			if err = tx.QueryRow("SELECT COUNT(*) FROM relays WHERE tunnel_id=? AND enabled", in.Tunnel).Scan(&count); err == nil && count > 8 {
				err = invalid("一条隧道最多启用 8 台中转机")
			}
		}
		if err == nil {
			err = checkWeighted(tx, in.Tunnel)
		}
		return "保存中转机 " + name, err
	})
	remove(v, "relays", "中转机")

	v.admin("GET landings", func(*http.Request, *account) (any, error) {
		items, err := list(v, "SELECT l.*,t.name tunnel_name FROM landings l JOIN tunnels t ON t.id=l.tunnel_id ORDER BY t.sort,t.id,l.sort,l.id")
		if err != nil {
			return nil, err
		}
		permits, err := list(v, "SELECT landing_id,group_id FROM landing_groups ORDER BY group_id")
		groups := map[any][]any{}
		for _, p := range permits {
			groups[p["landing_id"]] = append(groups[p["landing_id"]], p["group_id"])
		}
		next := int64(21001)
		for _, i := range items {
			i["groups"] = append([]any{}, groups[i["id"]]...)
			next = max(next, i["local_port"].(int64)+1)
		}
		return row{"items": items, "next_port": next}, err
	})
	change(v, "landings/save", func(tx *sql.Tx, in struct {
		ID, Sort           int64
		Tunnel             int64 `json:"tunnel_id"`
		Name, Address, UDP string
		Port               int64 `json:"local_port"`
		Enabled            bool
		Groups             []int64
	}) (string, error) {
		name, err := needName(in.Name)
		if err != nil {
			return "", err
		}
		in.Address, in.UDP = strings.TrimSpace(in.Address), strings.TrimSpace(in.UDP)
		if err = checkDestination(in.Address); err == nil && in.UDP != "" {
			err = checkDestination(in.UDP)
		}
		if err != nil {
			return "", err
		}
		if in.Port < 1024 || in.Port > 65535 {
			return "", invalid("本地端口需要在 1024 到 65535 之间")
		}
		id := in.ID
		if id == 0 {
			done, e := tx.Exec("INSERT INTO landings(tunnel_id,name,address,udp,local_port,enabled,sort) VALUES(?,?,?,?,?,?,?)", in.Tunnel, name, in.Address, in.UDP, in.Port, in.Enabled, in.Sort)
			if e != nil {
				return "", e
			}
			id, err = done.LastInsertId()
		} else {
			err = written(tx.Exec("UPDATE landings SET tunnel_id=?,name=?,address=?,udp=?,local_port=?,enabled=?,sort=? WHERE id=?", in.Tunnel, name, in.Address, in.UDP, in.Port, in.Enabled, in.Sort, id))
		}
		if err != nil {
			return "", err
		}
		var port int64
		var count int
		if err = tx.QueryRow("SELECT port,(SELECT COUNT(*) FROM landings WHERE tunnel_id=t.id AND enabled) FROM tunnels t WHERE id=?", in.Tunnel).Scan(&port, &count); err != nil {
			return "", err
		}
		if count > 32 {
			return "", invalid("一条隧道最多启用 32 个落地")
		}
		if host, p, _ := net.SplitHostPort(in.Address); p == idText(port) && (host == "localhost" || net.ParseIP(host).IsLoopback()) {
			return "", invalid("落地不能指向隧道自己的端口")
		}
		if _, err = tx.Exec("DELETE FROM landing_groups WHERE landing_id=?", id); err != nil {
			return "", err
		}
		for _, g := range in.Groups {
			if _, err = tx.Exec("INSERT OR IGNORE INTO landing_groups VALUES(?,?)", id, g); err != nil {
				return "", err
			}
		}
		return "保存落地 " + name, nil
	})
	remove(v, "landings", "落地")
}

// checkWeighted: devices refuse a weighted tunnel with a relay of unknown speed.
func checkWeighted(tx *sql.Tx, tunnel int64) error {
	var missing bool
	err := tx.QueryRow("SELECT EXISTS(SELECT 1 FROM relays r JOIN tunnels t ON t.id=r.tunnel_id WHERE t.id=? AND t.scheduler='weighted' AND r.enabled AND r.download_mbps<=0)", tunnel).Scan(&missing)
	if err == nil && missing {
		return invalid("「按带宽分配」需要每台启用的中转机都填写下行带宽")
	}
	return err
}
