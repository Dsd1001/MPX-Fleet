// Package fleet is a device of MPX Fleet: it signs in to a panel, keeps its
// configuration up to date and runs one tunnel for each item in it. The panel
// may be MPX Provision or Xboard; both have the interface in api/README.md.
package fleet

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
	"strings"
	"time"
)

const (
	apiPath     = "/api/v1/mpx/"
	apiVersion  = 1
	maxResponse = 4 << 20
)

type Info struct {
	API      int      `json:"api"`
	Name     string   `json:"name"`
	Edition  string   `json:"edition"`
	Features []string `json:"features"`
}

type Account struct {
	Name      string `json:"name"`
	Group     string `json:"group"`
	Status    string `json:"status"`
	ExpiresAt int64  `json:"expires_at"`
	Traffic   struct {
		Used  int64 `json:"used"`
		Limit int64 `json:"limit"`
	} `json:"traffic"`
	DeviceLimit int `json:"device_limit"`
}

type Config struct {
	API      int               `json:"api"`
	Revision string            `json:"revision"`
	Interval int               `json:"interval"`
	Account  Account           `json:"account"`
	Tunnels  []json.RawMessage `json:"tunnels"`
}

type Download struct {
	Platform string `json:"platform"`
	Version  string `json:"version"`
	URL      string `json:"url"`
	SHA256   string `json:"sha256"`
	Notes    string `json:"notes"`
}

// Error is an answer of the panel, or a mistake in what was entered.
type Error struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

func (e *Error) Error() string { return e.Message }

func invalid(message string) error { return &Error{"invalid", message} }

// code is the code in err, or "" if the panel did not answer.
func code(err error) string {
	var e *Error
	if errors.As(err, &e) {
		return e.Code
	}
	return ""
}

var httpClient = &http.Client{Timeout: 20 * time.Second}

// call sends in (nothing: GET) and reads the answer into out. It returns the
// address the answer came from, which differs after a redirect.
func call(ctx context.Context, address, token string, in, out any) (*url.URL, error) {
	method, body := http.MethodGet, io.Reader(nil)
	if in != nil {
		data, err := json.Marshal(in)
		if err != nil {
			return nil, err
		}
		method, body = http.MethodPost, bytes.NewReader(data)
	}
	r, err := http.NewRequestWithContext(ctx, method, address, body)
	if err != nil {
		return nil, invalid("面板地址不对")
	}
	r.Header.Set("Accept", "application/json")
	r.Header.Set("User-Agent", "mpx-fleet")
	if in != nil {
		r.Header.Set("Content-Type", "application/json")
	}
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	resp, err := httpClient.Do(r)
	if err != nil {
		return nil, errors.New("连不上面板：" + reason(err))
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(io.LimitReader(resp.Body, maxResponse+1))
	if err != nil || len(data) > maxResponse {
		return nil, errors.New("面板的回复不完整")
	}
	if resp.StatusCode != http.StatusOK {
		var answer struct {
			Error Error `json:"error"`
		}
		if json.Unmarshal(data, &answer) == nil && answer.Error.Code != "" {
			return nil, &answer.Error
		}
		return nil, fmt.Errorf("面板返回 HTTP %d", resp.StatusCode)
	}
	if json.Unmarshal(data, out) != nil {
		return nil, errors.New("这个地址不是 MPX 面板")
	}
	return resp.Request.URL, nil
}

// reason leaves the address out: it may be a personal link.
func reason(err error) string {
	var u *url.Error
	if errors.As(err, &u) {
		err = u.Err
	}
	var dns *net.DNSError
	switch {
	case errors.As(err, &dns):
		return "找不到这个域名"
	case errors.Is(err, context.DeadlineExceeded):
		return "超时"
	}
	return err.Error()
}

// findPanel asks the address someone typed for its /info, and returns the
// address to use from now on.
func findPanel(ctx context.Context, typed string) (string, Info, error) {
	typed = strings.TrimSpace(typed)
	bare := !strings.Contains(typed, "://")
	if bare {
		typed = "https://" + typed
	}
	u, err := url.Parse(typed)
	if err != nil || u.Host == "" || u.Scheme != "https" && u.Scheme != "http" {
		return "", Info{}, invalid("面板地址不对，例如 https://panel.example.com")
	}
	path, _, _ := strings.Cut(u.Path+"/", apiPath)
	u = &url.URL{Scheme: u.Scheme, Host: u.Host, Path: strings.TrimSuffix(strings.TrimRight(path, "/"), "/admin")}
	var info Info
	at, err := call(ctx, u.String()+apiPath+"info", "", nil, &info)
	if err != nil && bare && net.ParseIP(u.Hostname()) != nil {
		// No certificate exists for most plain addresses. A name must not
		// fall back like this: someone in between could ask for it.
		u.Scheme = "http"
		if again, e := call(ctx, u.String()+apiPath+"info", "", nil, &info); e == nil {
			at, err = again, nil
		}
	}
	if err != nil {
		if code(err) == "not_found" {
			err = errors.New("这个地址不是 MPX 面板")
		}
		return "", info, err
	}
	if info.API == 0 {
		return "", info, errors.New("这个地址不是 MPX 面板")
	}
	if info.API != apiVersion {
		return "", info, errors.New("面板的版本和这个客户端不配套，请更新客户端")
	}
	return strings.TrimSuffix(at.String(), apiPath+"info"), info, nil
}
