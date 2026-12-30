package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

const (
	defaultInterval = 10 * time.Second
	maxInterval     = 5 * time.Minute
)

// exit runs one tunnel server and keeps it as the panel describes it.
type exit struct {
	settings
	boot       string
	cache      string // the last good answer, for a start without the panel
	statusFile string
	out        io.Writer

	current  document
	problem  string
	srv      *multipath.Server
	listener net.Listener
	stopped  chan error
	earlier  map[string]multipath.UserTraffic // of servers that were replaced
}

func (e *exit) logf(format string, a ...any) { fmt.Fprintf(e.out, format+"\n", a...) }

func (e *exit) secret() seal.Exit {
	_, secret, _ := strings.Cut(e.Sync, "#")
	return seal.NewExit(secret)
}

func run(ctx context.Context, s settings, directory, statusFile string, out io.Writer) error {
	var random [8]byte
	if _, err := rand.Read(random[:]); err != nil {
		return err
	}
	e := &exit{settings: s, boot: hex.EncodeToString(random[:]), statusFile: statusFile, out: out, earlier: map[string]multipath.UserTraffic{}}
	if directory != "" {
		e.cache = filepath.Join(directory, "last.bin")
		os.Remove(filepath.Join(directory, "last.json")) // readable, from version 1.0.0
		data, err := os.ReadFile(e.cache)
		if err == nil {
			data, err = e.secret().Kept(data)
		}
		if err == nil {
			// Stay on the last answer until the panel can be asked.
			if d, err := decode(data); err == nil && !d.Unchanged {
				if err = e.apply(ctx, d); err != nil {
					e.logf("上次的配置没有启用：%v", err)
				}
				e.current.Revision = "" // so that the panel sends it again
			}
		}
	}
	defer e.close()
	e.sync(ctx)
	if err := notifyReady(); err != nil {
		return err
	}
	timer := time.NewTimer(e.interval())
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			// Tell the panel what was used since the last report.
			last, cancel := context.WithTimeout(context.Background(), 5*time.Second)
			exchange(last, e.Sync, e.report())
			cancel()
			return nil
		case err := <-e.stopped:
			e.logf("隧道停止：%v", err)
			e.close()
			e.current.Revision = ""
		case <-timer.C:
		}
		e.sync(ctx)
		timer.Reset(e.interval())
	}
}

func (e *exit) interval() time.Duration {
	if d := time.Duration(e.current.Interval) * time.Second; d > 0 {
		return min(d, maxInterval)
	}
	return defaultInterval
}

func (e *exit) sync(ctx context.Context) {
	d, data, err := exchange(ctx, e.Sync, e.report())
	if ctx.Err() != nil {
		return
	}
	if err == nil && !d.Unchanged && (d.Revision != e.current.Revision || e.srv == nil) {
		if err = e.apply(ctx, d); err == nil {
			e.logf("已应用配置 %s：端口 %d，%d 个落地，%d 个用户。", d.Revision, d.Listen, len(d.Routes), len(d.Users))
			if e.cache != "" {
				if err := writeFile(e.cache, e.secret().Keep(data)); err != nil {
					e.logf("配置没有保存：%v", err)
				}
			}
		}
	}
	problem := ""
	if err != nil {
		problem = err.Error()
	}
	if problem != e.problem {
		if problem != "" {
			e.logf("%s。会自动重试。", problem)
		} else {
			e.logf("面板同步恢复正常。")
		}
		e.problem = problem
	}
	if e.statusFile != "" {
		if err := e.writeStatus(); err != nil {
			e.logf("状态没有写入：%v", err)
		}
	}
}

// apply changes the running server, or starts one if the port or the scheduler
// is another. A new server is ready before the old one ends, unless it wants
// the same port.
func (e *exit) apply(ctx context.Context, d document) error {
	if e.srv != nil && e.current.Listen == d.Listen && e.current.Scheduler == d.Scheduler {
		if err := e.srv.SetRoutes(d.table()); err != nil {
			return err
		}
		if err := configure(e.srv, d); err != nil {
			return err
		}
		e.current = d
		return nil
	}
	key, err := multipath.NewKey() // nobody has this one; users have their own
	if err != nil {
		return err
	}
	srv, err := multipath.NewTunnelServer(ctx, key, d.table(), d.MaxSessions, multipath.SchedulerMode(d.Scheduler))
	if err != nil {
		return err
	}
	if err = configure(srv, d); err != nil {
		srv.Close()
		return err
	}
	if e.srv != nil && e.current.Listen == d.Listen {
		e.close()
	}
	listener, err := multipath.PlainListen(ctx, fmt.Sprintf("0.0.0.0:%d", d.Listen))
	if err != nil {
		srv.Close()
		return fmt.Errorf("端口 %d 不能使用：%w", d.Listen, err)
	}
	multipath.UseBBR(listener)
	e.close()
	e.srv, e.listener, e.stopped, e.current = srv, listener, make(chan error, 1), d
	stopped := e.stopped
	go func() { stopped <- srv.Serve(listener) }()
	return nil
}

func configure(srv *multipath.Server, d document) error {
	return errors.Join(srv.SetMaxSessions(d.MaxSessions), srv.SetUsers(d.users()))
}

func (e *exit) close() {
	if e.srv == nil {
		return
	}
	e.srv.Close()
	e.listener.Close()
	for _, t := range e.srv.TrafficSnapshot() {
		sum := e.earlier[t.ID]
		e.earlier[t.ID] = multipath.UserTraffic{ID: t.ID, Up: sum.Up + t.Up, Down: sum.Down + t.Down}
	}
	e.srv, e.listener, e.stopped = nil, nil, nil
}

func (e *exit) report() report {
	r := report{Version: multipath.Version, Boot: e.boot, Revision: e.current.Revision, Problem: e.problem, Users: []reportUser{}}
	at := map[string]int{}
	entry := func(id string) *reportUser {
		i, ok := at[id]
		if !ok {
			i = len(r.Users)
			at[id] = i
			r.Users = append(r.Users, reportUser{ID: id})
		}
		return &r.Users[i]
	}
	for id, t := range e.earlier {
		u := entry(id)
		u.Up, u.Down = t.Up, t.Down
	}
	if e.srv != nil {
		for _, t := range e.srv.TrafficSnapshot() {
			u := entry(t.ID)
			u.Up += t.Up
			u.Down += t.Down
		}
		for _, s := range e.srv.UserSnapshots() {
			u := entry(s.ID)
			u.Devices, u.Connections = s.Devices, s.Connections
		}
	}
	return r
}

func (e *exit) writeStatus() error {
	devices := 0
	for _, u := range e.report().Users {
		devices += u.Devices
	}
	b, err := json.Marshal(map[string]any{"version": multipath.Version, "updated": time.Now().Unix(), "running": e.srv != nil, "listen": e.current.Listen,
		"routes": len(e.current.Routes), "users": len(e.current.Users), "devices": devices, "problem": e.problem})
	if err != nil {
		return err
	}
	return writeFile(e.statusFile, append(b, '\n'))
}

func writeFile(path string, data []byte) error {
	next := path + ".new"
	if err := os.WriteFile(next, data, 0600); err != nil {
		return err
	}
	return os.Rename(next, path)
}
