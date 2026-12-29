// Command mpx-provision manages tunnels, relays, landings, groups and users,
// and serves their configuration to devices (api/README.md) and exits.
package main

import (
	"context"
	"database/sql"
	"errors"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
	"time"

	"golang.org/x/crypto/acme/autocert"
)

var version = "development"

const usage = `mpx-provision version
mpx-provision serve  [--data 目录] [--listen 地址:端口] [--domain 域名] [--trust-proxy]
mpx-provision admin  [--data 目录] 账号     新建管理员，或重置他的密码
mpx-provision backup [--data 目录] 文件     备份数据库，不需要停止服务`

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		return errors.New(usage)
	}
	flags := flag.NewFlagSet(args[0], flag.ContinueOnError)
	flags.Usage = func() { fmt.Fprintln(os.Stderr, usage) }
	data := flags.String("data", "/var/lib/mpx-provision", "")
	listen := flags.String("listen", "0.0.0.0:8080", "")
	domain := flags.String("domain", "", "")
	trust := flags.Bool("trust-proxy", false, "")
	if err := flags.Parse(args[1:]); err != nil {
		return err
	}
	switch args[0] {
	case "version":
		fmt.Println("mpx-provision", version)
		return nil
	case "serve":
		ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
		defer stop()
		return serve(ctx, *data, *listen, *domain, *trust)
	case "admin":
		if flags.NArg() != 1 {
			return errors.New(usage)
		}
		return resetAdmin(*data, flags.Arg(0))
	case "backup":
		if flags.NArg() != 1 {
			return errors.New(usage)
		}
		s, err := openStore(*data)
		if err != nil {
			return err
		}
		defer s.Close()
		_, err = s.Exec("VACUUM INTO ?", flags.Arg(0))
		return err
	}
	return errors.New(usage)
}

func resetAdmin(data, name string) error {
	if !accountName.MatchString(name) {
		return errors.New("账号需要 2 到 64 个字符，不能有空格和特殊符号")
	}
	s, err := openStore(data)
	if err != nil {
		return err
	}
	defer s.Close()
	password := randomHex(8)
	hash, err := hashPassword(password)
	if err != nil {
		return err
	}
	if err = s.atomically(func(tx *sql.Tx) error {
		if _, err := tx.Exec(`INSERT INTO users(name,password,group_id,admin,link,created_at) VALUES(?,?,(SELECT MIN(id) FROM groups),1,?,?)
			ON CONFLICT(name) DO UPDATE SET password=excluded.password, admin=1, disabled=0`, name, hash, randomHex(24), time.Now().Unix()); err != nil {
			return err
		}
		_, err := tx.Exec("DELETE FROM sessions WHERE device='' AND user_id=(SELECT id FROM users WHERE name=?)", name)
		return err
	}); err != nil {
		return err
	}
	fmt.Printf("account=%s\npassword=%s\n", name, password)
	return nil
}

func serve(ctx context.Context, data, listen, domain string, trust bool) error {
	log.SetFlags(0) // journald has the time
	s, err := openStore(data)
	if err != nil {
		return err
	}
	defer s.Close()
	v := newServer(s, trust)
	go v.watchRelays(ctx)
	newHTTP := func(address string, h http.Handler) *http.Server {
		return &http.Server{Addr: address, Handler: h, ReadHeaderTimeout: 10 * time.Second, ReadTimeout: time.Minute, WriteTimeout: 2 * time.Minute, IdleTimeout: 2 * time.Minute}
	}
	var servers []*http.Server
	failed := make(chan error, 2)
	if domain != "" {
		m := &autocert.Manager{Prompt: autocert.AcceptTOS, HostPolicy: autocert.HostWhitelist(domain), Cache: autocert.DirCache(filepath.Join(data, "certificates"))}
		secure, plain := newHTTP(":443", v), newHTTP(":80", m.HTTPHandler(nil))
		secure.TLSConfig = m.TLSConfig()
		servers = []*http.Server{secure, plain}
		go func() { failed <- secure.ListenAndServeTLS("", "") }()
		go func() { failed <- plain.ListenAndServe() }()
		log.Printf("MPX Provision %s：https://%s", version, domain)
	} else {
		plain := newHTTP(listen, v)
		servers = []*http.Server{plain}
		go func() { failed <- plain.ListenAndServe() }()
		log.Printf("MPX Provision %s：http://%s", version, listen)
	}
	select {
	case err = <-failed:
	case <-ctx.Done():
	}
	stop, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	for _, one := range servers {
		one.Shutdown(stop)
	}
	return err
}
