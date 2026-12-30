// Package fleet is a device of MPX Fleet: it has a subscription, asks for it
// again and again, and runs one tunnel for each item in it. The panel behind
// it may be MPX Provision or Xboard; both answer as in api/README.md.
package fleet

import (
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
	apiVersion  = 1
	maxResponse = 4 << 20
)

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
	Name     string            `json:"name"` // of the panel
	Revision string            `json:"revision"`
	Interval int               `json:"interval"`
	Account  Account           `json:"account"`
	Tunnels  []json.RawMessage `json:"tunnels"`

	Downloads []Download `json:"downloads,omitempty"`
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

var errGone = &Error{"not_found", "订阅链接已失效，请换成新的链接"}

// fetch asks for the subscription once.
func fetch(ctx context.Context, link string) (*Config, error) {
	r, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
	if err != nil {
		return nil, invalid("订阅链接不对")
	}
	r.Header.Set("Accept", "application/json")
	r.Header.Set("User-Agent", "mpx-fleet")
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
			Error   json.RawMessage `json:"error"`
			Message string          `json:"message"`
		}
		var e Error
		json.Unmarshal(data, &answer)
		json.Unmarshal(answer.Error, &e)
		// Xboard has its own words for a link that nobody has.
		if e.Code == "not_found" || resp.StatusCode == http.StatusForbidden && answer.Message == "token is error" {
			return nil, errGone
		}
		if e.Code != "" {
			return nil, &e
		}
		return nil, fmt.Errorf("面板返回 HTTP %d", resp.StatusCode)
	}
	var c Config
	if json.Unmarshal(data, &c) != nil || c.API == 0 {
		return nil, errors.New("这个链接里没有 MPX 隧道。如果是 Xboard 的订阅，请管理员先启用 MPX Fleet 插件")
	}
	if c.API != apiVersion {
		return nil, errors.New("面板的版本和这个客户端不配套，请更新客户端")
	}
	return &c, nil
}

// reason leaves the address out: whoever has the link can use it.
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

// readLink makes the address to ask from what someone pasted. The flag tells
// Xboard, whose subscription serves other clients too, what is wanted.
func readLink(pasted string) (string, error) {
	pasted = strings.TrimSpace(pasted)
	if !strings.Contains(pasted, "://") {
		pasted = "https://" + pasted
	}
	u, err := url.Parse(pasted)
	if err != nil || u.Host == "" || u.Scheme != "https" && u.Scheme != "http" || strings.Trim(u.Path, "/") == "" {
		return "", invalid("这不是订阅链接。请在面板里复制完整的链接，以 https:// 开头")
	}
	q := u.Query()
	q.Set("flag", "mpx")
	u.RawQuery, u.Fragment = q.Encode(), ""
	return u.String(), nil
}

// site is the part of a link that may be shown.
func site(link string) string {
	u, err := url.Parse(link)
	if err != nil {
		return ""
	}
	return u.Host
}
