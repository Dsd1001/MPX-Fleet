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
	"path"
	"strings"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

const (
	apiVersion  = 2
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

var errNoTunnels = errors.New("这个链接里没有隧道。请确认链接是从面板里直接复制的，并且管理员已启用 MPX Fleet")

// fetch asks for the subscription once. Only a signed question gets the
// configuration, and only this device can read the answer; a panel gives
// everything else what it always did. The caller holds asking.
func (a *Agent) fetch(ctx context.Context, link string, op byte) (*Config, error) {
	for again := false; ; again = true {
		now := time.Now().Add(a.clock)
		q, err := seal.NewRequest(a.key, Token(link), op, a.device.Platform, a.device.Version, now)
		if err == seal.ErrNoKey {
			return nil, errors.New("这个程序没有客户端签名，不能读取订阅。请安装官方发布的版本")
		}
		if err != nil {
			return nil, err
		}
		r, err := http.NewRequestWithContext(ctx, http.MethodGet, link, nil)
		if err != nil {
			return nil, invalid("订阅链接不对")
		}
		r.Header.Set("Authorization", q.Header)
		resp, err := httpClient.Do(r)
		if err != nil {
			return nil, errors.New("连不上面板：" + reason(err))
		}
		data, err := io.ReadAll(io.LimitReader(resp.Body, maxResponse+1))
		resp.Body.Close()
		if err != nil || len(data) > maxResponse {
			return nil, errors.New("面板的回复不完整")
		}
		if plain, err := q.Open(data); err == nil {
			return read(plain)
		}
		// The panel takes no questions from another time. Go by its clock.
		if theirs, err := http.ParseTime(resp.Header.Get("Date")); err == nil && !again && theirs.Sub(now).Abs() > time.Minute {
			a.clock = time.Until(theirs)
			continue
		}
		var answer struct {
			Message string `json:"message"`
		}
		json.Unmarshal(data, &answer)
		switch {
		case resp.StatusCode == http.StatusForbidden && answer.Message == "token is error":
			return nil, errGone // the words of Xboard for a link that nobody has
		case resp.StatusCode != http.StatusOK:
			return nil, fmt.Errorf("面板返回 HTTP %d", resp.StatusCode)
		}
		return nil, errNoTunnels
	}
}

func read(plain []byte) (*Config, error) {
	var c struct {
		Config
		Error *Error `json:"error"`
	}
	if json.Unmarshal(plain, &c) != nil {
		return nil, errors.New("面板的回复不完整")
	}
	if c.Error != nil {
		if c.Error.Code == errGone.Code {
			return nil, errGone
		}
		return nil, c.Error
	}
	if c.API != apiVersion {
		return nil, errors.New("面板的版本和这个客户端不配套，请更新客户端")
	}
	return &c.Config, nil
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

// readLink makes the address to ask from what someone pasted.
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
	q.Del("flag") // which other client the link was copied for
	u.RawQuery, u.Fragment = q.Encode(), ""
	return u.String(), nil
}

// Token is the part of a link that names the user. Xboard has it at the end or
// in the query.
func Token(link string) string {
	u, err := url.Parse(link)
	if err != nil {
		return ""
	}
	if t := u.Query().Get("token"); t != "" {
		return t
	}
	return path.Base(u.Path)
}

// site is the part of a link that may be shown.
func site(link string) string {
	u, err := url.Parse(link)
	if err != nil {
		return ""
	}
	return u.Host
}
