package fleet

import (
	"net/netip"
	"syscall"
	"unsafe"

	"github.com/Dsd1001/mpx-fleet/engine/multipath"
)

// A proxy client with a TUN device takes the traffic of all programs. The
// tunnels must not go through it again, so their connections are bound to the
// network the computer really has.

var forwardTable = syscall.NewLazyDLL("iphlpapi.dll").NewProc("GetIpForwardTable")

// goAround makes new connections to relays pass a TUN device, or not any more.
func goAround(on bool) {
	if !on {
		multipath.DialControl.Store(nil)
		return
	}
	control := bindToNetwork
	multipath.DialControl.Store(&control)
}

// fakeIPs are what proxy cores answer when they look up names themselves. Only
// they know the way there.
var fakeIPs = netip.MustParsePrefix("198.18.0.0/15")

func bindToNetwork(network, address string, c syscall.RawConn) error {
	to, err := netip.ParseAddrPort(address)
	if err != nil || !to.Addr().Unmap().Is4() || to.Addr().IsLoopback() || fakeIPs.Contains(to.Addr().Unmap()) {
		return nil
	}
	index := network4()
	if index == 0 {
		return nil
	}
	const ipUnicastIf = 31
	return c.Control(func(fd uintptr) {
		// In network byte order. If it fails the connection goes the usual way.
		value := index>>24 | index>>8&0xff00 | index<<8&0xff0000 | index<<24
		syscall.SetsockoptInt(syscall.Handle(fd), syscall.IPPROTO_IP, ipUnicastIf, int(int32(value)))
	})
}

// network4 is the interface with the best way to the internet that is not a
// virtual one, or 0.
func network4() uint32 {
	const virtual = 53 // IF_TYPE_PROP_VIRTUAL: Wintun
	size := uint32(16 << 10)
	kinds := map[uint32]uint32{}
	for range 3 {
		buffer := make([]byte, size)
		first := (*syscall.IpAdapterInfo)(unsafe.Pointer(&buffer[0]))
		if err := syscall.GetAdaptersInfo(first, &size); err == syscall.ERROR_BUFFER_OVERFLOW {
			continue
		} else if err != nil {
			return 0
		}
		for a := first; a != nil; a = a.Next {
			kinds[a.Index] = a.Type
		}
		break
	}
	type row struct {
		dest, mask, policy, next, index, kind, proto, age, as, metric uint32
		_                                                             [4]uint32
	}
	size = 32 << 10
	for range 3 {
		buffer := make([]uint32, size/4+1)
		code, _, _ := forwardTable.Call(uintptr(unsafe.Pointer(&buffer[0])), uintptr(unsafe.Pointer(&size)), 0)
		if syscall.Errno(code) == syscall.ERROR_INSUFFICIENT_BUFFER {
			continue
		}
		if code != 0 {
			return 0
		}
		best := row{metric: ^uint32(0)}
		for _, r := range unsafe.Slice((*row)(unsafe.Pointer(&buffer[1])), buffer[0]) {
			if kind, known := kinds[r.index]; known && kind != virtual && r.dest == 0 && r.mask == 0 && r.metric < best.metric {
				best = r
			}
		}
		return best.index
	}
	return 0
}
