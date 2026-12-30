package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

const (
	apiVersion  = 2
	maxDocument = 16 << 20
)

// document is the answer of the panel, see api/README.md. New panels may add
// fields, so unknown ones are ignored.
type document struct {
	API         int           `json:"api"`
	Revision    string        `json:"revision"`
	Unchanged   bool          `json:"unchanged,omitempty"`
	Interval    int           `json:"interval,omitempty"`
	Listen      int           `json:"listen"`
	Scheduler   string        `json:"scheduler,omitempty"`
	MaxSessions int           `json:"max_sessions,omitempty"`
	Routes      []route       `json:"routes"`
	Access      []accessEntry `json:"access"`
	Users       []user        `json:"users"`
	Error       *struct {
		Message string `json:"message"`
	} `json:"error,omitempty"`
}

type route struct {
	Name string `json:"name"`
	TCP  string `json:"tcp"`
	UDP  string `json:"udp,omitempty"`
}

// accessEntry is a set of routes that many users share.
type accessEntry struct {
	Routes []string `json:"routes"`
}

type user struct {
	ID      string `json:"id"`
	Key     string `json:"key"`
	Devices int    `json:"devices,omitempty"`
	Access  int    `json:"access"`
}

func (d document) table() []multipath.Route {
	out := make([]multipath.Route, len(d.Routes))
	for i, r := range d.Routes {
		out[i] = multipath.Route{Name: r.Name, TCP: r.TCP, UDP: r.UDP}
		if r.UDP == "" {
			out[i].UDP = r.TCP
		}
	}
	return out
}

func (d document) users() []multipath.User {
	out := make([]multipath.User, len(d.Users))
	for i, u := range d.Users {
		out[i] = multipath.User{ID: u.ID, Key: u.Key, Devices: u.Devices, Routes: append([]string{}, d.Access[u.Access].Routes...)}
	}
	return out
}

func decode(data []byte) (document, error) {
	var d document
	if err := json.Unmarshal(data, &d); err != nil {
		return d, fmt.Errorf("面板返回的内容不是有效的 JSON：%w", err)
	}
	if d.Error != nil {
		return d, errors.New(d.Error.Message)
	}
	if d.API != apiVersion {
		return d, fmt.Errorf("面板使用的接口版本是 %d，这个出口程序只支持 %d", d.API, apiVersion)
	}
	if d.Unchanged {
		return d, nil
	}
	if d.Listen < 1024 || d.Listen > 65535 {
		return d, errors.New("监听端口需要在 1024..65535 之间")
	}
	if _, err := multipath.ParseSchedulerMode(d.Scheduler); err != nil {
		return d, err
	}
	if d.MaxSessions < 0 || d.MaxSessions > multipath.MaxServerSessions {
		return d, fmt.Errorf("最多在线设备数需要在 1..%d 之间", multipath.MaxServerSessions)
	}
	if d.MaxSessions == 0 {
		d.MaxSessions = multipath.MaxServerSessions
	}
	if len(d.Routes) > 32 {
		return d, errors.New("一条隧道最多 32 个落地")
	}
	seen := map[string]bool{}
	for _, r := range d.Routes {
		if !multipath.ValidRouteName(r.Name) || seen[r.Name] {
			return d, fmt.Errorf("落地标识 %q 无效或重复", r.Name)
		}
		seen[r.Name] = true
		for _, address := range []string{r.TCP, r.UDP} {
			if address == "" && r.TCP != "" {
				continue
			}
			if err := multipath.ValidDestination(address); err != nil {
				return d, fmt.Errorf("落地 %s 的地址无效：%w", r.Name, err)
			}
		}
		host, port, _ := net.SplitHostPort(r.TCP)
		if port == strconv.Itoa(d.Listen) && (host == "localhost" || net.ParseIP(host).IsLoopback()) {
			return d, fmt.Errorf("落地 %s 指向隧道自己的端口", r.Name)
		}
	}
	for _, u := range d.Users {
		if u.Access < 0 || u.Access >= len(d.Access) {
			return d, fmt.Errorf("用户 %s 的权限无效", u.ID)
		}
	}
	return d, nil
}

// report is sent with every request. Up and Down count since the start of this
// process, which Boot names, so a lost answer never counts anything twice.
type report struct {
	Time     int64        `json:"time"`
	Version  string       `json:"version"`
	Boot     string       `json:"boot"`
	Revision string       `json:"revision"`
	Problem  string       `json:"problem,omitempty"`
	Users    []reportUser `json:"users"`
}

type reportUser struct {
	ID          string `json:"id"`
	Devices     int    `json:"devices"`
	Connections int    `json:"connections"`
	Up          uint64 `json:"up"`
	Down        uint64 `json:"down"`
}

func checkAddress(address string) error {
	u, err := url.Parse(address)
	if err != nil || u.Scheme != "https" && u.Scheme != "http" || u.Host == "" || strings.Trim(u.Path, "/") == "" || len(u.Fragment) < 32 {
		return errors.New("同步地址无效，请在后台的隧道页面重新复制")
	}
	return nil
}

var client = &http.Client{
	Timeout: 20 * time.Second,
	// The address carries a token, which must not travel anywhere else.
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
}

func exchange(ctx context.Context, address string, r report) (document, []byte, error) {
	r.Time = time.Now().Unix()
	plain, err := json.Marshal(r)
	if err != nil {
		return document{}, nil, err
	}
	address, secret, _ := strings.Cut(address, "#")
	body, open := seal.NewExit(secret).Seal(plain)
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, address, bytes.NewReader(body))
	if err != nil {
		return document{}, nil, errors.New("同步地址无效")
	}
	request.Header.Set("Content-Type", "application/octet-stream")
	response, err := client.Do(request)
	if err != nil {
		var failed *url.Error
		if errors.As(err, &failed) {
			err = failed.Err // without the address
		}
		return document{}, nil, fmt.Errorf("连不上面板：%w", err)
	}
	defer response.Body.Close()
	data, err := io.ReadAll(io.LimitReader(response.Body, maxDocument+1))
	if err != nil {
		return document{}, nil, fmt.Errorf("读取面板的回复失败：%w", err)
	}
	switch {
	case response.StatusCode == http.StatusNotFound:
		return document{}, nil, errors.New("面板不认识这个同步地址，隧道可能已删除或重置了地址")
	case response.StatusCode != http.StatusOK:
		return document{}, nil, fmt.Errorf("面板返回了 HTTP %d", response.StatusCode)
	case len(data) > maxDocument:
		return document{}, nil, errors.New("面板返回的内容过大")
	}
	if data, err = open(data); err != nil {
		return document{}, nil, errors.New("面板的回复打不开。请在后台重新复制完整的同步地址，包括 # 后面的部分")
	}
	d, err := decode(data)
	return d, data, err
}
