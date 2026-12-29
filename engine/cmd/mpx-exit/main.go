// Command mpx-exit is the exit of a tunnel. It takes everything, from the port
// to the users, from the panel behind its sync address: MPX Provision or an
// Xboard with the MPX Fleet plugin.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/signal"
	"runtime"
	"strings"
	"syscall"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

const usage = `mpx-exit version
mpx-exit check           检查同步地址（从标准输入读取配置），不启动
mpx-exit run [--status FILE]
                         运行出口，从标准输入读取配置 {"sync":"https://…"}`

type settings struct {
	Sync string `json:"sync"`
}

func readSettings(in io.Reader) (settings, error) {
	var s settings
	data, err := io.ReadAll(io.LimitReader(in, 64<<10))
	if err != nil {
		return s, err
	}
	if err = json.Unmarshal(data, &s); err != nil {
		return s, fmt.Errorf("配置不是有效的 JSON：%w", err)
	}
	return s, checkAddress(s.Sync)
}

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	if err := execute(ctx, os.Args[1:], os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func execute(ctx context.Context, args []string, in io.Reader, out io.Writer) error {
	command := ""
	if len(args) > 0 {
		command, args = args[0], args[1:]
	}
	switch command {
	case "version":
		fmt.Fprintf(out, "mpx-exit %s %s/%s MPX/4 source=%s\n", multipath.Version, runtime.GOOS, runtime.GOARCH, multipath.SourceID)
		return nil
	case "check":
		s, err := readSettings(in)
		if err != nil {
			return err
		}
		// An empty Boot asks without being taken for a running exit.
		d, _, err := exchange(ctx, s.Sync, report{Version: multipath.Version, Users: []reportUser{}})
		if err != nil {
			return err
		}
		fmt.Fprintf(out, "listen=%d\nroutes=%d\nusers=%d\n", d.Listen, len(d.Routes), len(d.Users))
		return nil
	case "run":
		status := ""
		if len(args) == 2 && args[0] == "--status" {
			status = args[1]
		} else if len(args) != 0 {
			return errors.New(usage)
		}
		s, err := readSettings(in)
		if err != nil {
			return err
		}
		directory, _, _ := strings.Cut(os.Getenv("STATE_DIRECTORY"), ":")
		return run(ctx, s, directory, status, out)
	}
	return errors.New(usage)
}
