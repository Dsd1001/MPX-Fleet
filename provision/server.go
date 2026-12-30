package main

import (
	"database/sql"
	"embed"
	"encoding/json"
	"errors"
	"io/fs"
	"log"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"golang.org/x/crypto/bcrypt"
)

const apiVersion = 2

//go:embed web
var webFiles embed.FS

// problem is an error the caller may see.
type problem struct {
	status        int
	code, message string
}

func (p *problem) Error() string { return p.message }

func invalid(message string) error { return &problem{400, "invalid", message} }

var (
	errUnauthorized = &problem{401, "unauthorized", "登录已失效，请重新登录"}
	errNotFound     = &problem{404, "not_found", "没有找到"}
)

type server struct {
	*store
	trustProxy bool
	live       live
	tries      limiter
	mux        *http.ServeMux
}

type handler func(r *http.Request) (any, error)

func newServer(s *store, trustProxy bool) *server {
	v := &server{store: s, trustProxy: trustProxy, mux: http.NewServeMux()}
	v.live.exits, v.live.relays = map[int64]*exitState{}, map[string]relayState{}
	v.tries.seen = map[string][]time.Time{}
	v.clientRoutes()
	v.adminRoutes()
	files, _ := fs.Sub(webFiles, "web")
	static := http.FileServerFS(files)
	v.mux.HandleFunc("GET /", func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/admin":
			http.Redirect(w, r, "/admin/", http.StatusFound)
			return
		case "/admin/":
			http.ServeFileFS(w, r, files, "admin.html")
			return
		}
		static.ServeHTTP(w, r)
	})
	v.mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) { w.Write([]byte("ok\n")) })
	return v
}

func (v *server) handle(pattern string, h handler) {
	v.mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
		r.Body = http.MaxBytesReader(w, r.Body, 8<<20)
		out, err := h(r)
		status := http.StatusOK
		if err != nil {
			p := failure(pattern, err)
			status, out = p.status, row{"error": row{"code": p.code, "message": p.message}}
		}
		w.Header().Set("Content-Type", "application/json; charset=utf-8")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		json.NewEncoder(w).Encode(out)
	})
}

// failure is what the caller may know of an error.
func failure(pattern string, err error) *problem {
	var p *problem
	if !errors.As(err, &p) {
		log.Printf("%s: %v", pattern, err)
		p = &problem{500, "internal", "服务器出错了，请查看日志"}
	}
	return p
}

func (v *server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	h := w.Header()
	h.Set("X-Content-Type-Options", "nosniff")
	h.Set("Referrer-Policy", "no-referrer")
	h.Set("X-Frame-Options", "DENY")
	h.Set("Content-Security-Policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'")
	v.mux.ServeHTTP(w, r)
}

func body(r *http.Request, into any) error {
	if err := json.NewDecoder(r.Body).Decode(into); err != nil {
		return invalid("请求内容不对：" + err.Error())
	}
	return nil
}

func (v *server) address(r *http.Request) string {
	if v.trustProxy {
		// The proxy next to us appends the address it saw itself.
		if all := strings.Split(r.Header.Get("X-Forwarded-For"), ","); all[len(all)-1] != "" {
			return strings.TrimSpace(all[len(all)-1])
		}
	}
	host, _, _ := net.SplitHostPort(r.RemoteAddr)
	return host
}

// publicURL is how clients and exits reach this panel.
func (v *server) publicURL(r *http.Request) string {
	if u := v.setting("public_url", ""); u != "" {
		return u
	}
	scheme := "http"
	if r.TLS != nil || v.trustProxy && r.Header.Get("X-Forwarded-Proto") == "https" {
		scheme = "https"
	}
	return scheme + "://" + r.Host
}

// limiter slows down guessing: ten failures in ten minutes for one name or one
// address.
type limiter struct {
	mu   sync.Mutex
	seen map[string][]time.Time
}

const (
	maxTries = 10
	tryTime  = 10 * time.Minute
)

func (l *limiter) allowed(keys ...string) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	for _, k := range keys {
		recent := l.seen[k][:0]
		for _, t := range l.seen[k] {
			if time.Since(t) < tryTime {
				recent = append(recent, t)
			}
		}
		if len(recent) == 0 {
			delete(l.seen, k)
		} else {
			l.seen[k] = recent
		}
		if len(recent) >= maxTries {
			return false
		}
	}
	return true
}

func (l *limiter) failed(keys ...string) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if len(l.seen) > 50000 {
		l.seen = map[string][]time.Time{}
	}
	for _, k := range keys {
		l.seen[k] = append(l.seen[k], time.Now())
	}
}

type account struct {
	id, group, expires, traffic, devices, up, down, rotation int64
	name, link, groupName                                    string
	admin, disabled                                          bool
	session                                                  int64 // the one of the web page
}

const accountColumns = `u.id, COALESCE(u.group_id,0), u.expires_at, u.traffic_limit, u.device_limit, u.up, u.down, u.key_rotation, u.name, u.link, COALESCE(g.name,''), u.admin, u.disabled`

func (a *account) fields() []any {
	return []any{&a.id, &a.group, &a.expires, &a.traffic, &a.devices, &a.up, &a.down, &a.rotation, &a.name, &a.link, &a.groupName, &a.admin, &a.disabled}
}

func (a *account) status(now time.Time) string {
	switch {
	case a.disabled:
		return "disabled"
	case a.expires > 0 && a.expires <= now.Unix():
		return "expired"
	case a.traffic > 0 && a.up+a.down >= a.traffic:
		return "traffic"
	case a.group == 0:
		return "no_group"
	}
	return "active"
}

const webSession = 7 * 24 * 3600

func (v *server) signedIn(r *http.Request) (*account, error) {
	token, ok := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
	if !ok {
		return nil, errUnauthorized
	}
	a := &account{}
	var seen int64
	err := v.QueryRow(`SELECT `+accountColumns+`, s.id, s.last_seen FROM sessions s JOIN users u ON u.id=s.user_id LEFT JOIN groups g ON g.id=u.group_id WHERE s.token=?`,
		hashToken(token)).Scan(append(a.fields(), &a.session, &seen)...)
	now := time.Now().Unix()
	if errors.Is(err, sql.ErrNoRows) || err == nil && now-seen > webSession {
		return nil, errUnauthorized
	}
	if err != nil {
		return nil, err
	}
	if now-seen > 30 {
		_, err = v.Exec("UPDATE sessions SET last_seen=? WHERE id=?", now, a.session)
	}
	return a, err
}

func hashPassword(password string) (string, error) {
	if len(password) < 8 || len(password) > 72 {
		return "", invalid("密码需要 8 到 72 个字符")
	}
	h, err := bcrypt.GenerateFromPassword([]byte(password), bcrypt.DefaultCost)
	return string(h), err
}

// nobody is compared with when an account does not exist, so that both take
// the same time.
var nobody, _ = bcrypt.GenerateFromPassword([]byte("mpx-nobody"), bcrypt.DefaultCost)
