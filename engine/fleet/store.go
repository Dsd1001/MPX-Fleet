package fleet

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"

	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

// The subscription and the keys are only ever written encrypted. deviceKey, one
// for each system, says where the key for that is kept.

// StoreKeyVariable lets the app that starts the agent bring the key, from a
// safe place only it can reach.
const StoreKeyVariable = "MPX_STORE_KEY"

func storeKey(dir string) ([]byte, error) {
	if text := os.Getenv(StoreKeyVariable); text != "" {
		os.Unsetenv(StoreKeyVariable)
		if key, err := hex.DecodeString(text); err == nil && len(key) == 32 {
			return key, nil
		}
		return nil, errors.New("本机的加密密钥不对")
	}
	return deviceKey(dir)
}

// newKey makes a key and has it kept.
func newKey(keep func([]byte) error) ([]byte, error) {
	key := make([]byte, 32)
	if _, err := rand.Read(key); err != nil {
		return nil, err
	}
	return key, keep(key)
}

var stateFormat = []byte("state-1")

// loadState returns an empty state for a file that cannot be read any more:
// then the subscription has to be added again.
func loadState(dir string, key []byte) (state, error) {
	var s state
	data, err := os.ReadFile(filepath.Join(dir, "state.bin"))
	switch {
	case err == nil:
		if plain, bad := seal.Unlock(key, data, stateFormat); bad != nil || json.Unmarshal(plain, &s) != nil {
			s = state{}
		}
	case !errors.Is(err, os.ErrNotExist):
		return s, err
	}
	// Version 1.0.0 kept everything readable.
	old := filepath.Join(dir, "state.json")
	if data, bad := os.ReadFile(old); bad == nil {
		if s.Link == "" && json.Unmarshal(data, &s) == nil {
			s.Config = nil
		}
		if err = s.save(dir, key); err == nil {
			err = os.Remove(old)
		}
		if err != nil {
			return s, err
		}
	}
	if len(s.Device) != 32 {
		s.Device = seal.NewDevice()
	}
	return s, nil
}

func (s *state) save(dir string, key []byte) error {
	data, err := json.Marshal(s)
	if err != nil {
		return err
	}
	return writeFile(filepath.Join(dir, "state.bin"), seal.Lock(key, data, stateFormat))
}

// writeFile replaces a file at once. Only the owner may read it.
func writeFile(path string, data []byte) error {
	f, err := os.CreateTemp(filepath.Dir(path), "new-*")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	_, err = f.Write(data)
	if e := f.Close(); err == nil {
		err = e
	}
	if err == nil {
		err = os.Rename(f.Name(), path)
	}
	return err
}
