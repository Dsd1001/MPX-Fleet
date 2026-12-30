package fleet

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net"
	"os"
	"regexp"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/client"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

const (
	retryPanel  = 15 * time.Second
	keyThrottle = 5 * time.Second
)

// Device tells which download would update this client.
type Device struct {
	Platform string
	Version  string
}

type Agent struct {
	dir    string
	device Device
	secret []byte // what the state is encrypted with
	key    []byte // of this device, for the panel
	log    func(string)
	kick   chan struct{} // ask the panel now
	rekey  atomic.Int64  // when a tunnel last asked for another key

	asking sync.Mutex    // one request at a time
	clock  time.Duration // how far the panel is ahead of this device

	mu      sync.Mutex
	state   state
	problem string // why the panel could not be asked
	runners map[string]*runner
	broken  map[string]string
	parent  context.Context

	// Embed: local ports by "tunnel/route" that were free when they were chosen.
	embedded bool
	free     map[string]int
}

// Embed is for a program that has its own switch and its own ports, such as a
// proxy client. Call it before Run. Every landing gets a free local port, and
// nothing connects, or asks the panel, before the program says so.
func (a *Agent) Embed() {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.embedded, a.free, a.state.Connect = true, map[string]int{}, false
}

// New opens the folder where this device keeps its subscription. log gets one line
// for whatever a user may want to know later; it never holds a secret.
func New(dir string, device Device, log func(string)) (*Agent, error) {
	if err := os.MkdirAll(dir, 0700); err != nil {
		return nil, err
	}
	secret, err := storeKey(dir)
	if err != nil {
		return nil, err
	}
	s, err := loadState(dir, secret)
	if err != nil {
		return nil, err
	}
	return &Agent{dir: dir, device: device, secret: secret, key: s.Device, log: log, kick: make(chan struct{}, 1), state: s, runners: map[string]*runner{}, broken: map[string]string{}}, nil
}

// Run keeps the configuration fresh and the tunnels running until ctx ends.
func (a *Agent) Run(ctx context.Context) {
	a.mu.Lock()
	a.parent = ctx
	a.apply()
	a.mu.Unlock()
	for ctx.Err() == nil {
		wait := a.refresh(ctx, false)
		select {
		case <-ctx.Done():
		case <-a.kick:
		case <-time.After(wait):
		}
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.parent = nil
	a.stopAll()
}

func (a *Agent) ask() {
	select {
	case a.kick <- struct{}{}:
	default:
	}
}

// refresh asks the panel once and returns when to ask again. While an embedded
// agent is not connected it only does so when asked to.
func (a *Agent) refresh(ctx context.Context, asked bool) time.Duration {
	a.asking.Lock()
	defer a.asking.Unlock()
	a.mu.Lock()
	link, idle := a.state.Link, a.embedded && !a.state.Connect
	a.mu.Unlock()
	if link == "" || idle && !asked {
		return time.Hour
	}
	c, err := a.fetch(ctx, link, seal.Get)
	a.mu.Lock()
	defer a.mu.Unlock()
	if err == errGone || code(err) == "devices" { // or it was removed in the panel
		a.drop(err.Error())
		return time.Hour
	}
	if err != nil {
		if a.problem == "" && ctx.Err() == nil {
			a.log(err.Error() + "。正在使用上次的配置")
		}
		a.problem = err.Error()
		return retryPanel
	}
	if a.problem != "" {
		a.log("已重新连上面板")
	}
	a.problem = ""
	a.setConfig(c)
	return time.Duration(min(3600, max(10, c.Interval))) * time.Second
}

// setConfig takes over a configuration. The caller holds mu.
func (a *Agent) setConfig(c *Config) {
	old := a.state.Config
	a.state.Config = c
	if old != nil && old.Revision == c.Revision && old.Account == c.Account && old.Name == c.Name && slices.Equal(old.Downloads, c.Downloads) {
		return
	}
	a.save()
	if old == nil || old.Revision != c.Revision {
		a.log("已取到新的配置")
	}
	if old == nil || old.Account.Status != c.Account.Status {
		if message := StatusMessage(c.Account.Status); message != "" {
			a.log(message)
		}
	}
	a.apply()
}

func (a *Agent) save() {
	if err := a.state.save(a.dir, a.secret); err != nil {
		a.log("设置没有保存：" + err.Error())
	}
}

// drop forgets the subscription and says why. The caller holds mu.
func (a *Agent) drop(message string) {
	a.state, a.problem = state{Device: a.key}, message
	a.save()
	a.apply()
	if message != "" {
		a.log(message)
	}
}

// StatusMessage explains why an account gets no tunnels.
func StatusMessage(status string) string {
	switch status {
	case "active":
		return ""
	case "disabled":
		return "账号已停用，请联系管理员"
	case "expired":
		return "账号已到期"
	case "traffic":
		return "流量已用完"
	case "no_group":
		return "还没有可以使用的落地，请联系管理员"
	}
	return "账号暂时不能使用"
}

// --- the tunnels ---

type runner struct {
	cancel  context.CancelFunc
	done    chan struct{}
	updates chan client.TunnelConfig
	config  client.TunnelConfig

	mu    sync.Mutex
	last  client.Event
	state string
	text  string

	reason string // of the exit for refusing this device: key or devices
}

func (a *Agent) stopAll() {
	for id, r := range a.runners {
		r.cancel()
		<-r.done
		delete(a.runners, id)
	}
}

// tunnels reads the configuration with the ports of this device.
func (a *Agent) tunnels() ([]client.TunnelConfig, map[string]string) {
	var out []client.TunnelConfig
	broken := map[string]string{}
	if a.state.Config == nil {
		return nil, broken
	}
	for i, raw := range a.state.Config.Tunnels {
		c, err := client.ReadTunnel(raw)
		if c.ID == "" {
			c.ID = fmt.Sprint(i + 1)
		}
		if err != nil {
			broken[c.ID] = hide(err.Error())
		}
		out = append(out, c)
	}
	return out, broken
}

func (a *Agent) withPorts(c client.TunnelConfig) client.TunnelConfig {
	c.Landings.Entries = slices.Clone(c.Landings.Entries)
	for i, e := range c.Landings.Entries {
		if port := a.state.Ports[c.ID+"/"+e.Route]; port != 0 {
			c.Landings.Entries[i].ListenPort = port
		} else if a.embedded {
			c.Landings.Entries[i].ListenPort = a.freePort(c.ID + "/" + e.Route)
		}
	}
	return c
}

// freePort is the port chosen for a landing of an embedded agent.
func (a *Agent) freePort(key string) int {
	if port := a.free[key]; port != 0 {
		return port
	}
	for range 50 {
		l, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			break
		}
		port := l.Addr().(*net.TCPAddr).Port
		u, err := net.ListenPacket("udp", l.Addr().String()) // needed as well
		l.Close()
		if err != nil {
			continue
		}
		u.Close()
		taken := false
		for _, p := range a.free {
			taken = taken || p == port
		}
		if !taken {
			a.free[key] = port
			return port
		}
	}
	return 0
}

// movePorts chooses again for landings whose port another program took first.
func (a *Agent) movePorts(taken map[string]int) {
	a.mu.Lock()
	defer a.mu.Unlock()
	for key, port := range taken {
		if a.free[key] == port {
			delete(a.free, key)
		}
	}
	a.apply()
}

// running is what the engine gets: withPorts, less what is switched off here.
func (a *Agent) running(c client.TunnelConfig) client.TunnelConfig {
	c = a.withPorts(c)
	c.Landings.Entries = slices.DeleteFunc(c.Landings.Entries, func(e client.Entry) bool { return slices.Contains(a.state.Off, c.ID+"/"+e.Route) })
	return c
}

// apply makes what runs match the configuration. The caller holds mu; the
// events of a tunnel need only the lock of its runner.
func (a *Agent) apply() {
	tunnels, broken := a.tunnels()
	a.broken = broken
	want := map[string]client.TunnelConfig{}
	if a.parent != nil && a.state.Connect {
		for _, c := range tunnels {
			if broken[c.ID] == "" {
				want[c.ID] = a.running(c)
			}
		}
	}
	for id, r := range a.runners { // first, so that their ports are free
		if _, ok := want[id]; !ok {
			r.cancel()
			<-r.done
			delete(a.runners, id)
		}
	}
	for id, c := range want {
		if r := a.runners[id]; r != nil {
			if !equal(r.config, c) {
				r.mu.Lock()
				r.config = c
				r.mu.Unlock()
				select {
				case r.updates <- c:
				case <-r.done:
				}
			}
			continue
		}
		ctx, cancel := context.WithCancel(a.parent)
		r := &runner{cancel: cancel, done: make(chan struct{}), updates: make(chan client.TunnelConfig), config: c, state: "connecting"}
		a.runners[id] = r
		go func() {
			defer close(r.done)
			if err := client.Run(ctx, c, r.updates, func(e client.Event) { a.event(r, e) }); err != nil {
				r.mu.Lock()
				r.state, r.text = "error", hide(err.Error())
				r.mu.Unlock()
				a.log(hide(err.Error()))
			}
		}()
	}
}

func equal(a, b client.TunnelConfig) bool {
	x, _ := json.Marshal(a)
	y, _ := json.Marshal(b)
	return string(x) == string(y)
}

var addresses = regexp.MustCompile(`\b\d{1,3}(\.\d{1,3}){3}\b|\[[0-9a-fA-F:.]+(%\w+)?\]`)

// hide takes the addresses of others out of a message. The ones of this device
// may help whoever reads it.
func hide(text string) string {
	return addresses.ReplaceAllStringFunc(text, func(s string) string {
		if ip := net.ParseIP(strings.Trim(s, "[]")); ip != nil && (ip.IsLoopback() || ip.IsUnspecified()) {
			return s
		}
		return "***"
	})
}

func (a *Agent) event(r *runner, e client.Event) {
	e.Message = hide(e.Message)
	r.mu.Lock()
	before, name := r.state, r.config.Name
	line := ""
	switch e.Kind {
	case "listening", "stats":
		r.state, r.text, r.reason = "connected", "", ""
		if before != "connected" {
			line = name + "：已连接"
		}
	case "connecting":
		r.state, r.text = "connecting", ""
	case "reconnecting":
		r.state = "reconnecting"
		text := e.Message
		r.reason = e.Reason
		switch e.Reason {
		case "key":
			text = "密钥已更换，正在取新的配置"
			if now := time.Now().UnixNano(); now-a.rekey.Load() > int64(keyThrottle) {
				a.rekey.Store(now)
				a.ask()
			}
		case "devices":
			text = "同时在线的设备太多"
		}
		if before == "connected" || r.text != text {
			line = name + "：" + text
		}
		r.text = text
	case "warning", "config_applied":
		line = name + "：" + e.Message
	}
	switch {
	case e.Kind == "listening" || e.Kind == "stats":
		r.last = e
	case e.Entries != nil: // the lines go on as they were
		r.last.Entries = e.Entries
	}
	taken := map[string]int{}
	if a.embedded {
		for _, s := range e.Entries {
			for _, c := range r.config.Landings.Entries {
				if s.PortError != "" && s.Route == c.Route {
					taken[r.config.ID+"/"+c.Route] = c.ListenPort
				}
			}
		}
	}
	r.mu.Unlock()
	if len(taken) > 0 {
		go a.movePorts(taken)
	}
	if line != "" {
		a.log(line)
	}
}

// --- what the user does ---

// Command is one request to the agent. See docs/INTEGRATION.zh-CN.md.
type Command struct {
	ID     json.RawMessage `json:"id,omitempty"`
	Do     string          `json:"do"`
	Link   string          `json:"link,omitempty"`
	Tunnel string          `json:"tunnel,omitempty"`
	Route  string          `json:"route,omitempty"`
	Port   int             `json:"port,omitempty"`
	On     bool            `json:"on,omitempty"`
	Direct bool            `json:"direct,omitempty"`
}

type Reply struct {
	ID    json.RawMessage `json:"id,omitempty"`
	OK    bool            `json:"ok"`
	Data  any             `json:"data,omitempty"`
	Error *Error          `json:"error,omitempty"`
}

// Do carries out one command.
func (a *Agent) Do(ctx context.Context, c Command) Reply {
	data, err := a.do(ctx, c)
	r := Reply{ID: c.ID, OK: err == nil, Data: data}
	if err != nil {
		r.Data = nil
		if !errors.As(err, &r.Error) {
			r.Error = &Error{"failed", err.Error()}
		}
	}
	return r
}

func (a *Agent) do(ctx context.Context, c Command) (any, error) {
	switch c.Do {
	case "state":
		return a.Snapshot(), nil
	case "subscribe":
		return nil, a.subscribe(ctx, c.Link)
	case "unsubscribe":
		a.asking.Lock()
		defer a.asking.Unlock()
		a.mu.Lock()
		link := a.state.Link
		a.drop("")
		a.mu.Unlock()
		a.release(ctx, link)
		return nil, nil
	case "connect", "disconnect":
		goAround(c.Direct)
		return nil, a.connect(c.Do == "connect")
	case "refresh":
		a.refresh(ctx, true)
		return a.Snapshot(), nil
	case "port":
		return nil, a.setPort(c.Tunnel, c.Route, c.Port)
	case "landing":
		return nil, a.setLanding(c.Tunnel, c.Route, c.On)
	}
	return nil, invalid("不认识的命令：" + c.Do)
}

// release gives the place of this device back. If the panel does not hear it,
// the place is free after some weeks. The caller holds asking.
func (a *Agent) release(ctx context.Context, link string) {
	if link != "" {
		ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
		defer cancel()
		a.fetch(ctx, link, seal.Release)
	}
}

// subscribe takes over a subscription once it has arrived.
func (a *Agent) subscribe(ctx context.Context, pasted string) error {
	link, err := readLink(pasted)
	if err != nil {
		return err
	}
	a.asking.Lock()
	defer a.asking.Unlock()
	c, err := a.fetch(ctx, link, seal.Get)
	if err == errGone {
		return invalid("订阅链接无效或已重置，请重新复制")
	}
	if err != nil {
		return err
	}
	a.mu.Lock()
	old := a.state.Link
	if old != "" && site(old) != site(link) && Token(old) != Token(link) { // else the same place, under another name of the panel
		defer a.release(ctx, old)
	}
	defer a.mu.Unlock()
	next := state{Device: a.key, Link: link, Connect: a.state.Connect}
	if site(link) == site(a.state.Link) {
		next.Ports, next.Off = a.state.Ports, a.state.Off // the same panel, with another link
	}
	a.state, a.problem = next, ""
	a.log("已添加订阅 " + c.Name)
	a.setConfig(c)
	a.ask()
	return nil
}

func (a *Agent) connect(on bool) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	if on && a.state.Link == "" {
		return invalid("请先添加订阅")
	}
	if a.state.Connect != on {
		a.state.Connect = on
		a.save()
		a.log(map[bool]string{true: "开始连接", false: "已断开"}[on])
		if a.embedded && on {
			a.ask()
		}
	}
	a.apply()
	return nil
}

// setPort chooses the local port of a landing on this device; 0 is the one of
// the panel.
func (a *Agent) setPort(tunnel, route string, port int) error {
	if port != 0 && (port < 1024 || port > 65535) {
		return invalid("端口要在 1024-65535 之间")
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	tunnels, _ := a.tunnels()
	found, wanted := false, port
	for _, c := range tunnels {
		for _, e := range c.Landings.Entries {
			if c.ID == tunnel && e.Route == route {
				found = true
				if port == 0 {
					wanted = e.ListenPort
				}
			}
		}
	}
	if !found {
		return invalid("没有这个落地")
	}
	for _, c := range tunnels {
		for _, e := range a.withPorts(c).Landings.Entries {
			if e.ListenPort == wanted && (c.ID != tunnel || e.Route != route) {
				return invalid(fmt.Sprintf("端口 %d 已经给“%s”用了", wanted, e.Name))
			}
		}
	}
	ports := maps.Clone(a.state.Ports)
	if ports == nil {
		ports = map[string]int{}
	}
	if port == 0 {
		delete(ports, tunnel+"/"+route)
	} else {
		ports[tunnel+"/"+route] = port
	}
	a.state.Ports = ports
	a.save()
	a.apply()
	return nil
}

// setLanding switches a landing on or off on this device.
func (a *Agent) setLanding(tunnel, route string, on bool) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	tunnels, _ := a.tunnels()
	if !slices.ContainsFunc(tunnels, func(c client.TunnelConfig) bool {
		return c.ID == tunnel && slices.ContainsFunc(c.Landings.Entries, func(e client.Entry) bool { return e.Route == route })
	}) {
		return invalid("没有这个落地")
	}
	key := tunnel + "/" + route
	a.state.Off = slices.DeleteFunc(slices.Clone(a.state.Off), func(k string) bool { return k == key })
	if !on {
		a.state.Off = append(a.state.Off, key)
	}
	a.save()
	a.apply()
	return nil
}

// update is the newer client in the subscription, if there is one.
func (a *Agent) update() *Download {
	if a.state.Config == nil {
		return nil
	}
	for _, d := range a.state.Config.Downloads {
		if d.Platform == a.device.Platform && newer(d.Version, a.device.Version) && (strings.HasPrefix(d.URL, "https://") || strings.HasPrefix(d.URL, "http://")) {
			return &d
		}
	}
	return nil
}

// newer compares versions such as 1.2.10.
func newer(a, b string) bool {
	read := func(s string) (out [3]int) {
		fmt.Sscanf(strings.TrimPrefix(s, "v"), "%d.%d.%d", &out[0], &out[1], &out[2])
		return
	}
	x, y := read(a), read(b)
	return slices.Compare(x[:], y[:]) > 0
}

// --- what is shown ---

type Entry struct {
	Route       string `json:"route"`
	Name        string `json:"name"`
	Port        int    `json:"port"`
	PanelPort   int    `json:"panel_port"`
	Connections int64  `json:"connections"`
	Sent        uint64 `json:"sent"`
	Received    uint64 `json:"received"`
	Off         bool   `json:"off,omitempty"` // switched off on this device
	Problem     string `json:"problem,omitempty"`
}

// Line is the connection over one relay. Its address stays out of sight.
type Line struct {
	Connecting bool    `json:"connecting,omitempty"` // for the first time; otherwise it is offline
	Connected  bool    `json:"connected"`
	RTT        float64 `json:"rtt_ms"`
	Sent       uint64  `json:"sent"`
	Received   uint64  `json:"received"`
	Reconnects uint64  `json:"reconnects"`
}

// Details are for whoever looks into the speed of a tunnel.
type Details struct {
	Scheduler   string `json:"scheduler"`
	Connections int64  `json:"connections"`
	Retransmits uint64 `json:"retransmits"`
	Pending     int    `json:"pending_bytes"`
	Reorder     int    `json:"reorder_bytes"`
	ReorderPeak int    `json:"reorder_peak"`
}

type TunnelView struct {
	ID      string   `json:"id"`
	Name    string   `json:"name"`
	State   string   `json:"state"` // off, connecting, connected, reconnecting, error
	Message string   `json:"message,omitempty"`
	Reason  string   `json:"reason,omitempty"` // why the exit refuses this device: key, devices
	Paths   int      `json:"paths"`            // relays in use
	Relays  int      `json:"relays"`           // relays configured
	RTT     float64  `json:"rtt_ms,omitempty"`
	Lines   []Line   `json:"lines"` // one for every relay, while there is a tunnel
	Details *Details `json:"details,omitempty"`
	Entries []Entry  `json:"entries"`
}

type Snapshot struct {
	Version    string       `json:"version"`
	Engine     string       `json:"engine"`
	Subscribed bool         `json:"subscribed"`
	Name       string       `json:"name"` // of the panel
	Site       string       `json:"site"` // its host, never the whole link
	Account    *Account     `json:"account,omitempty"`
	Notice     string       `json:"notice,omitempty"`  // why the account gets no tunnels
	Problem    string       `json:"problem,omitempty"` // the panel cannot be reached, or the link has ended
	Connect    bool         `json:"connect"`
	Tunnels    []TunnelView `json:"tunnels"`
	Update     *Download    `json:"update,omitempty"`
}

func (a *Agent) Snapshot() Snapshot {
	a.mu.Lock()
	defer a.mu.Unlock()
	s := Snapshot{Version: a.device.Version, Engine: multipath.Version, Subscribed: a.state.Link != "", Site: site(a.state.Link), Problem: a.problem, Connect: a.state.Connect, Tunnels: []TunnelView{}, Update: a.update()}
	if c := a.state.Config; c != nil {
		account := c.Account
		s.Name, s.Account, s.Notice = c.Name, &account, StatusMessage(account.Status)
	}
	tunnels, _ := a.tunnels()
	for _, c := range tunnels {
		view := TunnelView{ID: c.ID, Name: c.Name, State: "off", Relays: len(c.Tunnel.Relays), Lines: []Line{}, Entries: []Entry{}}
		status := map[string]client.EntryStatus{}
		if r := a.runners[c.ID]; r != nil {
			r.mu.Lock()
			view.State, view.Message, view.Reason, view.Paths = r.state, r.text, r.reason, r.last.Paths
			for _, e := range r.last.Entries {
				status[e.Route] = e
			}
			for range c.Tunnel.Relays {
				view.Lines = append(view.Lines, Line{Connecting: true})
			}
			for _, p := range r.last.PathStats {
				if p.RTTMS > 0 && (view.RTT == 0 || p.RTTMS < view.RTT) {
					view.RTT = p.RTTMS
				}
				if p.ID >= 1 && p.ID <= len(view.Lines) {
					view.Lines[p.ID-1] = Line{Connected: p.Connected, Connecting: p.Connections == 0 && p.DialAttempts < 2, RTT: p.RTTMS, Sent: p.Sent, Received: p.Received, Reconnects: max(p.Connections, 1) - 1}
				}
			}
			l := r.last
			view.Details = &Details{Scheduler: string(l.EffectiveSchedulerMode), Connections: l.Connections, Retransmits: l.Retransmits, Pending: l.PendingBytes, Reorder: l.ReorderBytes, ReorderPeak: l.ReorderPeak}
			r.mu.Unlock()
			if view.State != "connected" {
				view.Paths, view.RTT, view.Lines, view.Details = 0, 0, []Line{}, nil
			}
		}
		if message := a.broken[c.ID]; message != "" {
			view.State, view.Message = "error", message
		}
		own := a.withPorts(c).Landings.Entries
		for i, e := range c.Landings.Entries {
			now := status[e.Route]
			problem := now.PortError
			if problem != "" {
				problem = fmt.Sprintf("端口 %d 被其他程序占用，请换一个", own[i].ListenPort)
			}
			view.Entries = append(view.Entries, Entry{Route: e.Route, Name: e.Name, Port: own[i].ListenPort, PanelPort: e.ListenPort, Connections: now.Connections + now.UDPFlows, Sent: now.Sent, Received: now.Received, Off: slices.Contains(a.state.Off, c.ID+"/"+e.Route), Problem: problem})
		}
		s.Tunnels = append(s.Tunnels, view)
	}
	return s
}
