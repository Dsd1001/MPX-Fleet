package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"os"
	"path/filepath"
	"strconv"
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
	if !a.Snapshot().Subscribed {
		fmt.Println("还没有订阅，请运行 mpx-fleet sub 订阅链接")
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
	case "sub":
		if err := do(fleet.Command{Do: "state"}); err != nil {
			return err // before asking for the link
		}
		if err := do(fleet.Command{Do: "subscribe", Link: arg(0, "订阅链接：")}); err != nil {
			return err
		}
		return connected(dir)
	case "update":
		if err := do(fleet.Command{Do: "refresh"}); err != nil {
			return err
		}
		return status(dir)
	case "connect":
		if err := do(fleet.Command{Do: "connect"}); err != nil {
			return err
		}
		return connected(dir)
	case "disconnect", "remove":
		if command == "remove" {
			command = "unsubscribe"
		}
		if err := do(fleet.Command{Do: command}); err != nil {
			return err
		}
		fmt.Println("好了。")
		return nil
	case "port", "on", "off":
		c := fleet.Command{Do: "landing", On: command == "on"}
		if command == "port" {
			if len(args) != 2 {
				return errors.New("用法：mpx-fleet port 落地名称 端口")
			}
			port, err := strconv.Atoi(args[1])
			if err != nil {
				return errors.New("端口要是数字")
			}
			c = fleet.Command{Do: "port", Port: port}
		} else if len(args) != 1 {
			return errors.New("用法：mpx-fleet " + command + " 落地名称")
		}
		var s fleet.Snapshot
		if err := send(dir, fleet.Command{Do: "state"}, &s); err != nil {
			return err
		}
		for _, t := range s.Tunnels {
			for _, e := range t.Entries {
				if e.Name == args[0] || strconv.Itoa(e.Port) == args[0] {
					if c.Route != "" {
						return errors.New("有同名的落地，请用它现在的端口代替名称，例如 21001")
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
	if !s.Subscribed {
		if s.Problem != "" {
			fmt.Println(s.Problem)
		}
		fmt.Println("还没有订阅。请运行 mpx-fleet sub 订阅链接")
		return nil
	}
	fmt.Printf("面板：%s（%s）\n", s.Name, s.Site)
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
			fmt.Printf("，%d/%d 条线路在线", t.Paths, t.Relays)
		}
		if t.Message != "" {
			fmt.Print("，" + t.Message)
		}
		fmt.Println()
		for i, l := range t.Lines {
			if i%4 == 0 {
				fmt.Print("  ")
			}
			if l.Connected {
				fmt.Printf("线路 %d  %.0f ms", i+1, l.RTT)
			} else if l.Connecting {
				fmt.Printf("线路 %d  连接中", i+1)
			} else {
				fmt.Printf("线路 %d  离线", i+1)
			}
			if i%4 == 3 || i == len(t.Lines)-1 {
				fmt.Println()
			} else {
				fmt.Print("    ")
			}
		}
		for _, e := range t.Entries {
			fmt.Printf("  127.0.0.1:%-5d  %s", e.Port, e.Name)
			if e.Off {
				fmt.Print("    已停用")
			}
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
		fmt.Printf("\n有新版本 %s：%s\n下载后运行 sudo ./文件名 install 就会更新，订阅不变。\n", s.Update.Version, s.Update.URL)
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
