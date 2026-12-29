package main

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/signal"
	"runtime"
	"sync"

	"github.com/Dsd1001/mpx-fleet/engine/client"
	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

var eventMu sync.Mutex

func emit(e client.Event) {
	e.CapabilityRevision = multipath.CapabilityRevision
	eventMu.Lock()
	defer eventMu.Unlock()
	json.NewEncoder(os.Stdout).Encode(e)
}

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), terminationSignals()...)
	defer stop()
	if err := run(ctx, os.Args[1:], os.Stdin); err != nil && !errors.Is(err, context.Canceled) {
		emit(client.Event{Kind: "error", Message: err.Error()})
		os.Exit(1)
	}
}

func run(ctx context.Context, args []string, in io.Reader) error {
	command := ""
	if len(args) > 0 {
		command, args = args[0], args[1:]
	}
	switch command {
	case "version":
		emit(client.Event{Kind: "ready", Version: multipath.Version, SourceID: multipath.SourceID, WireProtocol: multipath.WireProtocol, Message: "mpx-client " + multipath.Version + " MPX/4 Protocol Version 4 Stable (" + multipath.ProtocolRelease + ")"})
		return nil
	case "doctor":
		if err := client.EnsureFileLimit(); err != nil {
			return err
		}
		emit(client.Event{Kind: "ready", Message: client.EnvironmentMessage()})
		return nil
	}
	if len(args) > 1 && args[0] == "--config" {
		f, err := openConfig(args[1])
		if err != nil {
			return err
		}
		defer f.Close()
		in, args = f, args[2:]
	}
	d := json.NewDecoder(in)
	next := func() (json.RawMessage, error) {
		var raw json.RawMessage
		err := d.Decode(&raw)
		return raw, err
	}
	read := func() (client.TunnelConfig, error) {
		raw, err := next()
		if err != nil {
			return client.TunnelConfig{}, err
		}
		c, err := client.ReadTunnel(raw)
		if err != nil {
			return c, err
		}
		return c.SelectEntries(args)
	}
	switch command {
	case "validate":
		if _, err := read(); err != nil {
			return err
		}
		emit(client.Event{Kind: "valid", Message: "隧道配置有效"})
		return nil
	case "run":
		c, err := read()
		if err != nil {
			return err
		}
		updates := make(chan client.TunnelConfig)
		// Every further document on standard input replaces the configuration.
		go func() {
			for {
				c, err := read()
				if err == nil {
					updates <- c
					continue
				}
				if errors.Is(err, io.EOF) || errors.Is(err, os.ErrClosed) {
					return
				}
				emit(client.Event{Kind: "config_rejected", Message: err.Error()})
				var syntax *json.SyntaxError
				if errors.As(err, &syntax) || errors.Is(err, io.ErrUnexpectedEOF) {
					return // the stream can no longer be followed
				}
			}
		}()
		return client.Run(ctx, c, updates, emit)
	}
	return errors.New("usage: mpx-client version | doctor | run [--config FILE] [entry...] | validate [--config FILE] [entry...] (without --config: JSON on stdin)")
}

// openConfig opens a configuration file. It holds the tunnel key, so nobody
// else may read it. Windows has no such permission bits.
func openConfig(path string) (*os.File, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	info, err := f.Stat()
	if err == nil && runtime.GOOS != "windows" && info.Mode().Perm()&0077 != 0 {
		err = errors.New("配置包含隧道密钥，权限需要是 0600：" + path)
	}
	if err != nil {
		f.Close()
		return nil, err
	}
	return f, nil
}
