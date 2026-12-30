// mpx-fleet is a device of MPX Fleet: on Linux a command and a service, and
// everywhere the core that a graphical client runs as "mpx-fleet agent".
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/fleet"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

const usage = `MPX Fleet 客户端

  sudo mpx-fleet install      装成开机自动运行的服务，并添加订阅
  mpx-fleet status            查看账号、线路延迟、落地和本地端口
  mpx-fleet sub [订阅链接]    添加或更换订阅
  mpx-fleet update            马上同步一次（平时会自动同步）
  mpx-fleet connect           连接
  mpx-fleet disconnect        断开
  mpx-fleet port 落地 端口    换一个本地端口，端口填 0 恢复面板设置的
  mpx-fleet off 落地          在这台设备上停用一个落地，on 启用
  mpx-fleet logs              查看日志
  mpx-fleet remove            删除订阅
  sudo mpx-fleet uninstall    卸载
  mpx-fleet version

不装成服务：mpx-fleet run 在前台运行，另开一个窗口使用上面的命令。
选项 --state 文件夹：换一个地方保存订阅，写在命令后面。
`

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	if err := run(ctx, os.Args[1:]); err != nil && !errors.Is(err, context.Canceled) {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run(ctx context.Context, args []string) error {
	command := "help"
	if len(args) > 0 {
		command, args = args[0], args[1:]
	} else if installed() {
		command = "status"
	}
	f := flag.NewFlagSet(command, flag.ContinueOnError)
	f.SetOutput(io.Discard)
	platform := runtime.GOOS
	if platform == "darwin" {
		platform = "macos"
	}
	dir := f.String("state", defaultState(), "")
	device := fleet.Device{}
	embedded := f.Bool("embedded", false, "")
	f.StringVar(&device.Platform, "platform", platform, "")
	f.StringVar(&device.Version, "app-version", multipath.Version, "")
	if err := f.Parse(args); err != nil {
		return errors.New("参数不对。运行 mpx-fleet help 查看用法")
	}
	rest := f.Args()
	switch command {
	case "agent":
		return agent(ctx, *dir, device, *embedded)
	case "run":
		return serve(ctx, *dir, device)
	case "version", "--version":
		fmt.Printf("mpx-fleet %s（MPX/4）\n", multipath.Version)
		return nil
	case "help", "-h", "--help":
		fmt.Print(usage)
		return nil
	case "install":
		return install(*dir)
	case "uninstall":
		return uninstall()
	case "logs":
		return logs()
	}
	return control(*dir, command, rest)
}

// agent serves one graphical client over standard input and output, one JSON
// document a line, and ends with it.
func agent(ctx context.Context, dir string, device fleet.Device, embedded bool) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	var mu sync.Mutex
	out := json.NewEncoder(os.Stdout)
	out.SetEscapeHTML(false)
	send := func(v any) {
		mu.Lock()
		defer mu.Unlock()
		if out.Encode(v) != nil {
			cancel()
		}
	}
	shown := make(chan struct{}, 1)
	show := func() {
		select {
		case shown <- struct{}{}:
		default:
		}
	}
	a, err := fleet.New(dir, device, func(line string) {
		send(map[string]any{"log": map[string]any{"at": time.Now().Unix(), "text": line}})
		show() // something has changed
	})
	if err != nil {
		return err
	}
	if embedded {
		a.Embed()
	}
	go func() {
		in := bufio.NewScanner(os.Stdin)
		in.Buffer(nil, 64<<10)
		for in.Scan() {
			var c fleet.Command
			if json.Unmarshal(in.Bytes(), &c) != nil {
				continue
			}
			go func() {
				send(a.Do(ctx, c))
				show()
			}()
		}
		cancel()
	}()
	go func() {
		last := ""
		for ctx.Err() == nil {
			data, _ := json.Marshal(a.Snapshot())
			if string(data) != last {
				last = string(data)
				send(map[string]json.RawMessage{"state": data})
			}
			select {
			case <-ctx.Done():
			case <-shown:
			case <-time.After(time.Second):
			}
		}
	}()
	a.Run(ctx)
	return nil
}

func defaultState() string {
	if runtime.GOOS == "linux" && os.Geteuid() == 0 {
		return serviceState
	}
	dir, err := os.UserConfigDir()
	if err != nil {
		dir = "."
	}
	return filepath.Join(dir, "mpx-fleet")
}

func ask(prompt string) string {
	fmt.Print(prompt)
	line, err := stdin.ReadString('\n')
	if err != nil && line == "" {
		fmt.Println()
		os.Exit(1)
	}
	return strings.TrimSpace(line)
}

var stdin = bufio.NewReader(os.Stdin)
