package fleet

import (
	"context"
	"fmt"
	"net"
	"os"
	"strings"
	"testing"
	"time"
)

func TestEmbedded(t *testing.T) {
	status, asked, late := "active", "", time.Duration(0)
	t.Setenv(StoreKeyVariable, "")
	p := panel(t, &status, &asked, &late)
	dir := t.TempDir()
	open := func() *Agent {
		os.Setenv(StoreKeyVariable, strings.Repeat("ab", 32))
		a, err := New(dir, Device{Platform: "linux", Version: "1.9.0"}, func(string) {})
		if err != nil {
			t.Fatal(err)
		}
		a.Embed()
		return a
	}
	a := open()
	if err := a.subscribe(context.Background(), p.URL+"/s/abc"); err != nil {
		t.Fatal(err)
	}
	ports := map[int]bool{}
	for _, e := range a.Snapshot().Tunnels[0].Entries {
		if e.Port == e.PanelPort || e.Port == 0 || ports[e.Port] {
			t.Fatalf("not a port of its own: %+v", e)
		}
		ports[e.Port] = true
	}
	first := a.Snapshot().Tunnels[0].Entries[0].Port
	if again := a.Snapshot().Tunnels[0].Entries[0].Port; again != first {
		t.Fatal("the port changes by itself")
	}

	// Nobody asks the panel while it is not connected, and it does not connect again by itself.
	if err := a.connect(true); err != nil {
		t.Fatal(err)
	}
	a = open()
	asked = ""
	if a.refresh(context.Background(), false); a.Snapshot().Connect || asked != "" {
		t.Fatalf("goes on by itself: %q", asked)
	}
	if a.refresh(context.Background(), true); asked == "" {
		t.Fatal("does not ask when told to")
	}

	// Another program is faster: the landing moves.
	taken := a.Snapshot().Tunnels[0].Entries[0].Port
	l, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", taken))
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { a.Run(ctx); close(done) }()
	defer func() { cancel(); <-done }()
	time.Sleep(50 * time.Millisecond)
	if err := a.connect(true); err != nil {
		t.Fatal(err)
	}
	for range 100 {
		if a.Snapshot().Tunnels[0].Entries[0].Port != taken {
			return
		}
		time.Sleep(50 * time.Millisecond)
	}
	t.Fatalf("still on the port that is taken: %+v", a.Snapshot().Tunnels[0])
}
