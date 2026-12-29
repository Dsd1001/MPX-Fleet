package fleet

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net/url"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/client"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

const (
	retryPanel   = 15 * time.Second
	keyThrottle  = 5 * time.Second
	updatesEvery = 12 * time.Hour
)

// Device is how this device appears in the list of the user.
type Device struct {
	Name     string
	Platform string
	Version  string
}

type Agent struct {
	dir    string
	device Device
	log    func(string)
	kick   chan struct{} // ask the panel now
	key    atomic.Int64  // when a tunnel last asked for another key

	account sync.Mutex // one sign-in or refresh at a time

	mu      sync.Mutex
	state   state
	problem string // why the panel could not be asked
	update  *Download
	checked time.Time
	runners map[string]*runner
	broken  map[string]string
	parent  context.Context
}

// New opens the folder where this device keeps its account. log gets one line
// for whatever a user may want to know later; it never holds a secret.
func New(dir string, device Device, log func(string)) (*Agent, error) {
	s, err := loadState(dir)
	if err != nil {
		return nil, err
	}
	return &Agent{dir: dir, device: device, log: log, kick: make(chan struct{}, 1), state: s, runners: map[string]*runner{}, broken: map[string]string{}}, nil
}

// Run keeps the configuration fresh and the tunnels running until ctx ends.
func (a *Agent) Run(ctx context.Context) {
	a.mu.Lock()
	a.parent = ctx
	a.apply()
	a.mu.Unlock()
	for ctx.Err() == nil {
		wait := a.refresh(ctx)
		a.checkUpdate(ctx)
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

// refresh asks the panel once and returns when to ask again.
func (a *Agent) refresh(ctx context.Context) time.Duration {
	a.account.Lock()
	defer a.account.Unlock()
	a.mu.Lock()
	s := a.state
	a.mu.Unlock()
	if !s.signedIn() {
		return time.Hour
	}
	c, err := fetch(ctx, s)
	a.mu.Lock()
	defer a.mu.Unlock()
	switch code(err) {
	case "":
	case "unauthorized", "not_found":
		message := "登录已失效，请重新登录"
		if s.Link != "" {
			message = "个人链接已失效，请换成新的链接"
		}
		a.signOut(message)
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

func fetch(ctx context.Context, s state) (*Config, error) {
	address, token := s.Panel+apiPath+"config", s.Token
	if s.Link != "" {
		address, token = s.Link, ""
	}
	var c Config
	if _, err := call(ctx, address, token, nil, &c); err != nil {
		return nil, err
	}
	if c.API != apiVersion {
		return nil, errors.New("面板的版本和这个客户端不配套，请更新客户端")
	}
	return &c, nil
}

// setConfig takes over a configuration. The caller holds mu.
func (a *Agent) setConfig(c *Config) {
	old := a.state.Config
	a.state.Config = c
	if old != nil && old.Revision == c.Revision && old.Account == c.Account && len(old.Tunnels) == len(c.Tunnels) {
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
	if err := a.state.save(a.dir); err != nil {
		a.log("设置没有保存：" + err.Error())
	}
}

func (a *Agent) signOut(message string) {
	a.state = state{Device: a.state.Device, Panel: a.state.Panel, Info: a.state.Info}
	a.problem = message
	a.save()
	a.apply()
	a.log(message)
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
			broken[c.ID] = err.Error()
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
		}
	}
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
				want[c.ID] = a.withPorts(c)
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
				r.state, r.text = "error", err.Error()
				r.mu.Unlock()
				a.log(err.Error())
			}
		}()
	}
}

func equal(a, b client.TunnelConfig) bool {
	x, _ := json.Marshal(a)
	y, _ := json.Marshal(b)
	return string(x) == string(y)
}

func (a *Agent) event(r *runner, e client.Event) {
	r.mu.Lock()
	before, name := r.state, r.config.Name
	line := ""
	switch e.Kind {
	case "listening", "stats":
		r.state, r.text = "connected", ""
		if before != "connected" {
			line = name + "：已连接"
		}
	case "connecting":
		r.state, r.text = "connecting", ""
	case "reconnecting":
		r.state = "reconnecting"
		text := e.Message
		switch e.Reason {
		case "key":
			text = "密钥已更换，正在取新的配置"
			if now := time.Now().UnixNano(); now-a.key.Load() > int64(keyThrottle) {
				a.key.Store(now)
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
	if e.Entries != nil {
		r.last = e
	}
	r.mu.Unlock()
	if line != "" {
		a.log(line)
	}
}

// --- what the user does ---

// Command is one request to the agent. See docs/INTEGRATION.zh-CN.md.
type Command struct {
	ID       json.RawMessage `json:"id,omitempty"`
	Do       string          `json:"do"`
	Panel    string          `json:"panel,omitempty"`
	Account  string          `json:"account,omitempty"`
	Password string          `json:"password,omitempty"`
	New      string          `json:"new,omitempty"`
	Invite   string          `json:"invite,omitempty"`
	Link     string          `json:"link,omitempty"`
	Device   string          `json:"device,omitempty"`
	Tunnel   string          `json:"tunnel,omitempty"`
	Route    string          `json:"route,omitempty"`
	Port     int             `json:"port,omitempty"`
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
	case "info":
		_, info, err := findPanel(ctx, c.Panel)
		return info, err
	case "login":
		return nil, a.login(ctx, c)
	case "link":
		return nil, a.useLink(ctx, c.Link)
	case "register":
		panel, _, err := findPanel(ctx, c.Panel)
		if err == nil {
			var ok struct{}
			_, err = call(ctx, panel+apiPath+"register", "", map[string]string{"account": c.Account, "password": c.Password, "invite": c.Invite}, &ok)
		}
		if err != nil {
			return nil, err
		}
		return nil, a.login(ctx, c)
	case "logout":
		a.logout(ctx)
		return nil, nil
	case "connect", "disconnect":
		return nil, a.connect(c.Do == "connect")
	case "refresh":
		a.refresh(ctx)
		return a.Snapshot(), nil
	case "port":
		return nil, a.setPort(c.Tunnel, c.Route, c.Port)
	case "devices":
		return a.panel(ctx, "devices", nil)
	case "remove_device":
		out, err := a.panel(ctx, "devices/remove", map[string]string{"id": c.Device})
		a.ask()
		return out, err
	case "my_link":
		return a.panel(ctx, "link", nil)
	case "reset_link":
		out, err := a.panel(ctx, "link/reset", struct{}{})
		a.ask()
		return out, err
	case "password":
		return a.panel(ctx, "password", map[string]string{"old": c.Password, "new": c.New})
	}
	return nil, invalid("不认识的命令：" + c.Do)
}

// panel asks for something that needs an account.
func (a *Agent) panel(ctx context.Context, path string, in any) (json.RawMessage, error) {
	a.mu.Lock()
	base, token := a.state.Panel, a.state.Token
	a.mu.Unlock()
	if token == "" {
		return nil, invalid("用账号登录后才能使用")
	}
	var out json.RawMessage
	_, err := call(ctx, base+apiPath+path, token, in, &out)
	return out, err
}

func (a *Agent) login(ctx context.Context, c Command) error {
	if c.Account = strings.TrimSpace(c.Account); c.Account == "" || c.Password == "" {
		return invalid("请填写账号和密码")
	}
	panel, info, err := findPanel(ctx, c.Panel)
	if err != nil {
		return err
	}
	a.account.Lock()
	defer a.account.Unlock()
	a.mu.Lock()
	id := a.state.Device
	a.mu.Unlock()
	var out struct {
		Token string `json:"token"`
	}
	_, err = call(ctx, panel+apiPath+"login", "", map[string]any{"account": c.Account, "password": c.Password, "device": map[string]string{
		"id": id, "name": a.device.Name, "platform": a.device.Platform, "version": a.device.Version,
	}}, &out)
	if err != nil {
		return err
	}
	if out.Token == "" {
		return errors.New("面板的回复不完整")
	}
	return a.signIn(ctx, state{Panel: panel, Info: info, Token: out.Token})
}

func (a *Agent) useLink(ctx context.Context, link string) error {
	link = strings.TrimSpace(link)
	u, err := url.Parse(link)
	if err != nil || u.Host == "" || !strings.Contains(u.Path, apiPath+"link/") {
		return invalid("这不是个人链接，它的样子是 https://面板地址/api/v1/mpx/link/…")
	}
	panel, info, err := findPanel(ctx, link)
	if err != nil {
		return err
	}
	_, token, _ := strings.Cut(u.Path, apiPath+"link/")
	a.account.Lock()
	defer a.account.Unlock()
	return a.signIn(ctx, state{Panel: panel, Info: info, Link: panel + apiPath + "link/" + url.PathEscape(token)})
}

// signIn takes over an account once its configuration has arrived. The caller
// holds account.
func (a *Agent) signIn(ctx context.Context, next state) error {
	c, err := fetch(ctx, next)
	if code(err) == "not_found" {
		return invalid("个人链接无效或已重置")
	}
	if err != nil {
		return err
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	next.Device = a.state.Device
	if next.Panel == a.state.Panel {
		next.Ports = a.state.Ports
	}
	a.state, a.problem = next, ""
	a.update, a.checked = nil, time.Time{}
	a.log("已登录 " + next.Info.Name)
	a.setConfig(c)
	a.ask()
	return nil
}

func (a *Agent) logout(ctx context.Context) {
	a.account.Lock()
	defer a.account.Unlock()
	a.mu.Lock()
	s := a.state
	a.state = state{Device: s.Device, Panel: s.Panel, Info: s.Info}
	a.problem = ""
	a.save()
	a.apply()
	a.mu.Unlock()
	if s.Token != "" {
		var ok struct{}
		if _, err := call(ctx, s.Panel+apiPath+"logout", s.Token, struct{}{}, &ok); err != nil {
			a.log("已退出，但没有通知到面板：" + err.Error())
		}
	}
}

func (a *Agent) connect(on bool) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	if on && !a.state.signedIn() {
		return invalid("请先登录")
	}
	if a.state.Connect != on {
		a.state.Connect = on
		a.save()
		a.log(map[bool]string{true: "开始连接", false: "已断开"}[on])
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

func (a *Agent) checkUpdate(ctx context.Context) {
	a.mu.Lock()
	panel, due := a.state.Panel, a.state.signedIn() && time.Since(a.checked) > updatesEvery && slices.Contains(a.state.Info.Features, "downloads")
	a.mu.Unlock()
	if !due {
		return
	}
	var list struct {
		Items []Download `json:"items"`
	}
	if _, err := call(ctx, panel+apiPath+"downloads", "", nil, &list); err != nil {
		return
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.checked, a.update = time.Now(), nil
	for _, d := range list.Items {
		if d.Platform == a.device.Platform && newer(d.Version, a.device.Version) && (strings.HasPrefix(d.URL, "https://") || strings.HasPrefix(d.URL, "http://")) {
			a.update = &d
		}
	}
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
	Problem     string `json:"problem,omitempty"`
}

type TunnelView struct {
	ID      string  `json:"id"`
	Name    string  `json:"name"`
	State   string  `json:"state"` // off, connecting, connected, reconnecting, error
	Message string  `json:"message,omitempty"`
	Paths   int     `json:"paths"`  // relays in use
	Relays  int     `json:"relays"` // relays configured
	RTT     float64 `json:"rtt_ms,omitempty"`
	Entries []Entry `json:"entries"`
}

type Snapshot struct {
	Version  string       `json:"version"`
	Engine   string       `json:"engine"`
	SignedIn string       `json:"signed_in"` // "", "account" or "link"
	Panel    string       `json:"panel"`
	Info     Info         `json:"info"`
	Account  *Account     `json:"account,omitempty"`
	Notice   string       `json:"notice,omitempty"`  // why the account gets no tunnels
	Problem  string       `json:"problem,omitempty"` // the panel cannot be reached, or the sign-in ended
	Connect  bool         `json:"connect"`
	Tunnels  []TunnelView `json:"tunnels"`
	Update   *Download    `json:"update,omitempty"`
}

func (a *Agent) Snapshot() Snapshot {
	a.mu.Lock()
	defer a.mu.Unlock()
	s := Snapshot{Version: a.device.Version, Engine: multipath.Version, Panel: a.state.Panel, Info: a.state.Info, Problem: a.problem, Connect: a.state.Connect, Tunnels: []TunnelView{}, Update: a.update}
	switch {
	case a.state.Token != "":
		s.SignedIn = "account"
	case a.state.Link != "":
		s.SignedIn = "link"
	}
	if a.state.Config != nil {
		account := a.state.Config.Account
		s.Account, s.Notice = &account, StatusMessage(account.Status)
	}
	tunnels, _ := a.tunnels()
	for _, c := range tunnels {
		view := TunnelView{ID: c.ID, Name: c.Name, State: "off", Relays: len(c.Tunnel.Relays), Entries: []Entry{}}
		status := map[string]client.EntryStatus{}
		if r := a.runners[c.ID]; r != nil {
			r.mu.Lock()
			view.State, view.Message, view.Paths = r.state, r.text, r.last.Paths
			for _, e := range r.last.Entries {
				status[e.Route] = e
			}
			for _, p := range r.last.PathStats {
				if p.RTTMS > 0 && (view.RTT == 0 || p.RTTMS < view.RTT) {
					view.RTT = p.RTTMS
				}
			}
			r.mu.Unlock()
			if view.State != "connected" {
				view.Paths, view.RTT = 0, 0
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
			view.Entries = append(view.Entries, Entry{Route: e.Route, Name: e.Name, Port: own[i].ListenPort, PanelPort: e.ListenPort, Connections: now.Connections + now.UDPFlows, Sent: now.Sent, Received: now.Received, Problem: problem})
		}
		s.Tunnels = append(s.Tunnels, view)
	}
	return s
}
