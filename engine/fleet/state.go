package fleet

// state is what survives a restart. It holds the subscription and the keys.
type state struct {
	Device  []byte         `json:"device"` // the key of this device
	Link    string         `json:"link,omitempty"`
	Connect bool           `json:"connect,omitempty"`
	Ports   map[string]int `json:"ports,omitempty"` // "tunnel/route": the port chosen on this device
	Off     []string       `json:"off,omitempty"`   // "tunnel/route": the landings switched off on this device
	Config  *Config        `json:"config,omitempty"`
}
