package fleet

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
)

// state is what survives a restart. It holds the subscription and the keys.
type state struct {
	Link    string         `json:"link,omitempty"`
	Connect bool           `json:"connect,omitempty"`
	Ports   map[string]int `json:"ports,omitempty"` // "tunnel/route": the port chosen on this device
	Off     []string       `json:"off,omitempty"`   // "tunnel/route": the landings switched off on this device
	Config  *Config        `json:"config,omitempty"`
}

func loadState(dir string) (state, error) {
	var s state
	if err := os.MkdirAll(dir, 0700); err != nil {
		return s, err
	}
	data, err := os.ReadFile(filepath.Join(dir, "state.json"))
	if errors.Is(err, os.ErrNotExist) {
		return s, nil
	}
	if err == nil && json.Unmarshal(data, &s) != nil {
		s = state{} // a damaged file: add the subscription again
	}
	return s, err
}

func (s *state) save(dir string) error {
	data, err := json.Marshal(s)
	if err != nil {
		return err
	}
	f, err := os.CreateTemp(dir, "state-*") // only for the owner
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	_, err = f.Write(data)
	if e := f.Close(); err == nil {
		err = e
	}
	if err == nil {
		err = os.Rename(f.Name(), filepath.Join(dir, "state.json"))
	}
	return err
}
