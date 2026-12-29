//go:build windows

package client

import (
	"strings"
	"testing"
)

func TestUserspaceFileLimitWindowsNoop(t *testing.T) {
	if err := EnsureFileLimit(); err != nil {
		t.Fatal(err)
	}
	message := EnvironmentMessage()
	if !strings.Contains(message, "Windows Userspace") || strings.Contains(message, "RLIMIT_NOFILE") {
		t.Fatalf("unexpected Windows userspace environment message: %q", message)
	}
}
