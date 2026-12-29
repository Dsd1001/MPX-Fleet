package main

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

func TestConfigFile(t *testing.T) {
	raw := `{"schema_version":4,"kind":"tunnel","tunnel":{"transport_key":"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff","scheduler_mode":"auto",
	"relays":[{"host":"192.0.2.1","port":8849}]},"landings":{"entries":[{"route":"home","listen_port":11001},{"route":"office","listen_port":11002}]}}`
	path := filepath.Join(t.TempDir(), "client.json")
	if err := os.WriteFile(path, []byte(raw), 0600); err != nil {
		t.Fatal(err)
	}
	if err := run(context.Background(), []string{"validate", "--config", path, "office"}, nil); err != nil {
		t.Fatal(err)
	}
	if runtime.GOOS != "windows" {
		os.Chmod(path, 0644)
		if run(context.Background(), []string{"validate", "--config", path}, nil) == nil {
			t.Fatal("a file others can read was accepted")
		}
	}
}
