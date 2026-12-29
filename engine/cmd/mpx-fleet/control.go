package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/fleet"
)

func socketPath(dir string) string { return filepath.Join(dir, "agent.sock") }

// serve runs the agent in the foreground or as a service. The other commands
// reach it through a socket that only its owner and root can open.
func serve(ctx context.Context, dir string, device fleet.Device) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	a, err := fleet.New(dir, device, func(line string) { fmt.Println(line) })
	if err != nil {
		return err
	}
	path := socketPath(dir)
	if c, err := net.Dial("unix", path); err == nil {
		c.Close()
		return errors.New("已经在运行了")
	}
	os.Remove(path)
	l, err := net.Listen("unix", path)
	if err == nil {
		err = os.Chmod(path, 0600)
	}
	if err != nil {
		return err
	}
	defer os.Remove(path)
	context.AfterFunc(ctx, func() { l.Close() })
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func() {
				defer c.Close()
				var command fleet.Command
				if json.NewDecoder(c).Decode(&command) == nil {
					json.NewEncoder(c).Encode(a.Do(ctx, command))
				}
			}()
		}
	}()
	if a.Snapshot().SignedIn == "" {
		fmt.Println("还没有登录，请运行 mpx-fleet login")
	}
	a.Run(ctx)
	return nil
}

func send(dir string, c fleet.Command, out any) error {
	conn, err := net.DialTimeout("unix", socketPath(dir), 5*time.Second)
	if errors.Is(err, fs.ErrPermission) || err != nil && installed() && os.Geteuid() != 0 {
		return errors.New("请在命令前面加上 sudo")
	}
	if err != nil {
		if installed() {
			return errors.New("服务没有运行。请运行 systemctl restart mpx-fleet")
		}
		return errors.New("还没有运行。请先运行 sudo mpx-fleet install，或在另一个窗口运行 mpx-fleet run")
	}
	defer conn.Close()
	conn.SetDeadline(time.Now().Add(90 * time.Second))
	if err := json.NewEncoder(conn).Encode(c); err != nil {
		return err
	}
	reply := fleet.Reply{Data: out}
	if err := json.NewDecoder(conn).Decode(&reply); err != nil {
		return err
	}
	if !reply.OK {
		return reply.Error
	}
	return nil
}

func control(dir, command string, args []string) error {
	arg := func(i int, prompt string) string {
		if len(args) > i {
			return args[i]
		}
		return ask(prompt)
	}
	do := func(c fleet.Command) error { return send(dir, c, nil) }
	switch command {
	case "status":
		return status(dir)
	case "login", "link":
		if err := do(fleet.Command{Do: "state"}); err != nil {
			return err // before asking for a password
		}
		c := fleet.Command{Do: command}
		if command == "link" {
			c.Link = arg(0, "个人链接：")
		} else {
			c.Panel, c.Account = arg(0, "面板地址："), arg(1, "账号：")
			c.Password = askPassword()
		}
		if err := do(c); err != nil {
			return err
		}
		return connected(dir)
	case "connect":
		if err := do(fleet.Command{Do: "connect"}); err != nil {
			return err
		}
		return connected(dir)
	case "disconnect", "logout", "refresh":
		if err := do(fleet.Command{Do: command}); err != nil {
			return err
		}
		fmt.Println("好了。")
		return nil
	case "port":
		if len(args) != 2 {
			return errors.New("用法：mpx-fleet port 落地名称 端口")
		}
		port, err := strconv.Atoi(args[1])
		if err != nil {
			return errors.New("端口要是数字")
		}
		var s fleet.Snapshot
		if err := send(dir, fleet.Command{Do: "state"}, &s); err != nil {
			return err
		}
		c := fleet.Command{Do: "port", Port: port}
		for _, t := range s.Tunnels {
			for _, e := range t.Entries {
				if e.Name == args[0] || strconv.Itoa(e.Port) == args[0] {
					if c.Route != "" {
						return errors.New("有同名的落地，请改用它现在的端口，例如 mpx-fleet port 21001 1080")
					}
					c.Tunnel, c.Route = t.ID, e.Route
				}
			}
		}
		if c.Route == "" {
			return errors.New("没有叫“" + args[0] + "”的落地")
		}
		if err := do(c); err != nil {
			return err
		}
		return status(dir)
	}
	return errors.New("不认识的命令：" + command + "。运行 mpx-fleet help 查看用法")
}

// connected connects and waits a moment, so that what is shown is the result.
func connected(dir string) error {
	if err := send(dir, fleet.Command{Do: "connect"}, nil); err != nil {
		return err
	}
	for range 20 {
		var s fleet.Snapshot
		if err := send(dir, fleet.Command{Do: "state"}, &s); err != nil {
			return err
		}
		waiting := false
		for _, t := range s.Tunnels {
			waiting = waiting || t.State == "connecting"
		}
		if !waiting {
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	return status(dir)
}

func status(dir string) error {
	var s fleet.Snapshot
	if err := send(dir, fleet.Command{Do: "state"}, &s); err != nil {
		return err
	}
	if s.SignedIn == "" {
		if s.Problem != "" {
			fmt.Println(s.Problem)
		}
		fmt.Println("还没有登录。请运行 mpx-fleet login 或 mpx-fleet link")
		return nil
	}
	fmt.Printf("面板：%s（%s）\n", s.Info.Name, s.Panel)
	if a := s.Account; a != nil {
		line := "账号：" + a.Name
		if a.Traffic.Limit > 0 {
			line += fmt.Sprintf("    流量：%s / %s", size(a.Traffic.Used), size(a.Traffic.Limit))
		} else {
			line += "    流量：已用 " + size(a.Traffic.Used)
		}
		if a.ExpiresAt > 0 {
			line += "    到期：" + time.Unix(a.ExpiresAt, 0).Format("2006-01-02")
		}
		fmt.Println(line)
	}
	for _, text := range []string{s.Notice, s.Problem} {
		if text != "" {
			fmt.Println("注意：" + text)
		}
	}
	names := map[string]string{"off": "未连接", "connecting": "正在连接", "connected": "已连接", "reconnecting": "正在重连", "error": "出错"}
	for _, t := range s.Tunnels {
		fmt.Printf("\n%s：%s", t.Name, names[t.State])
		if t.State == "connected" {
			fmt.Printf("，中转机 %d/%d，延迟 %.0f ms", t.Paths, t.Relays, t.RTT)
		}
		if t.Message != "" {
			fmt.Print("，" + t.Message)
		}
		fmt.Println()
		for _, e := range t.Entries {
			fmt.Printf("  127.0.0.1:%-5d  %s", e.Port, e.Name)
			if e.Sent+e.Received > 0 {
				fmt.Printf("    ↑ %s  ↓ %s", size(int64(e.Sent)), size(int64(e.Received)))
			}
			if e.Problem != "" {
				fmt.Print("    " + e.Problem)
			}
			fmt.Println()
		}
	}
	if s.Update != nil {
		fmt.Printf("\n有新版本 %s：%s\n下载后运行 sudo ./文件名 install 就会更新，登录不变。\n", s.Update.Version, s.Update.URL)
	}
	return nil
}

func size(n int64) string {
	v, unit := float64(n), "B"
	for _, next := range []string{"KB", "MB", "GB", "TB"} {
		if v < 1024 {
			break
		}
		v, unit = v/1024, next
	}
	if unit == "B" {
		return fmt.Sprintf("%d B", n)
	}
	return fmt.Sprintf("%.1f %s", v, unit)
}

func askPassword() string {
	stty := func(mode string) bool {
		c := exec.Command("stty", mode)
		c.Stdin = os.Stdin
		return c.Run() == nil
	}
	if stty("-echo") {
		defer func() { stty("echo"); fmt.Println() }()
	}
	fmt.Print("密码：")
	line, _ := stdin.ReadString('\n')
	return strings.TrimRight(line, "\r\n")
}
