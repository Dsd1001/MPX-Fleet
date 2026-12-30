package fleet

import (
	"context"
	"net"
	"testing"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

func TestAroundTUN(t *testing.T) {
	index := network4()
	i, err := net.InterfaceByIndex(int(index))
	if err != nil {
		t.Fatalf("interface %d: %v", index, err)
	}
	addresses, _ := i.Addrs()
	t.Log(i.Name)
	goAround(true)
	defer goAround(false)
	c, err := multipath.PlainDial(context.Background(), "1.1.1.1:443")
	if err != nil {
		t.Skip(err)
	}
	defer c.Close()
	for _, a := range addresses {
		if n, ok := a.(*net.IPNet); ok && n.IP.Equal(c.LocalAddr().(*net.TCPAddr).IP) {
			return
		}
	}
	t.Fatalf("%v is not of %v", c.LocalAddr(), addresses)
}
