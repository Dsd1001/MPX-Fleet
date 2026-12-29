package fleet

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
)

// state is what survives a restart. It holds the token or link and the keys.
type state struct {
	Device  string         `json:"device"`
	Panel   string         `json:"panel,omitempty"`
	Info    Info           `json:"info"`
	Token   string         `json:"token,omitempty"`
	Link    string         `json:"link,omitempty"`
	Connect bool           `json:"connect,omitempty"`
	Ports   map[string]int `json:"ports,omitempty"` // "tunnel/route": the port chosen on this device
	Config  *Config        `json:"config,omitempty"`
}

func (s *state) signedIn() bool { return s.Token != "" || s.Link != "" }

func loadState(dir string) (state, error) {
	var s state
	if err := os.MkdirAll(dir, 0700); err != nil {
		return s, err
	}
	data, err := os.ReadFile(filepath.Join(dir, "state.json"))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return s, err
	}
	if err == nil && json.Unmarshal(data, &s) != nil {
		s = state{} // a damaged file: sign in again
	}
	if s.Device == "" {
		id := make([]byte, 16)
		rand.Read(id)
		s.Device = hex.EncodeToString(id)
		return s, s.save(dir)
	}
	return s, nil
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
