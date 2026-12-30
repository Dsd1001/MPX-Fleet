//go:build !windows && !darwin

package fleet

import (
	"crypto/hmac"
	"crypto/sha256"
	"errors"
	"os"
	"path/filepath"
	"strings"
)

// A server has no safe place for a key. It lies next to the state, only for the
// owner, and is worth nothing on another machine.
func deviceKey(dir string) ([]byte, error) {
	path := filepath.Join(dir, "key")
	kept, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) || err == nil && len(kept) != 32 {
		kept, err = newKey(func(key []byte) error { return writeFile(path, key) })
	}
	if err != nil {
		return nil, err
	}
	machine, _ := os.ReadFile("/etc/machine-id")
	m := hmac.New(sha256.New, kept)
	m.Write([]byte("machine|" + strings.TrimSpace(string(machine))))
	return m.Sum(nil), nil
}
