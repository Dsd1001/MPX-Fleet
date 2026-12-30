package fleet

import (
	"encoding/hex"
	"errors"
	"fmt"
	"os/exec"
	"path/filepath"
	"strings"
)

// The key is in the keychain of the user. The tool of the system keeps it, so
// that an update of the app does not make macOS ask for permission again.

const (
	keychainService = "MPX Fleet"
	notInKeychain   = 44
)

func deviceKey(dir string) ([]byte, error) {
	account, err := filepath.Abs(dir)
	if err != nil {
		return nil, err
	}
	out, err := exec.Command("/usr/bin/security", "find-generic-password", "-s", keychainService, "-a", account, "-w").Output()
	if err == nil {
		if key, bad := hex.DecodeString(strings.TrimSpace(string(out))); bad == nil && len(key) == 32 {
			return key, nil
		}
	} else if e := (*exec.ExitError)(nil); !errors.As(err, &e) || e.ExitCode() != notInKeychain {
		return nil, errors.New("打不开钥匙串，请解锁后重试")
	}
	return newKey(func(key []byte) error {
		// Over standard input, because everyone can see the arguments.
		c := exec.Command("/usr/bin/security", "-i")
		c.Stdin = strings.NewReader(fmt.Sprintf("add-generic-password -U -s %q -a %q -w %x\n", keychainService, account, key))
		if err := c.Run(); err != nil {
			return errors.New("没有存进钥匙串，请解锁后重试")
		}
		return nil
	})
}
