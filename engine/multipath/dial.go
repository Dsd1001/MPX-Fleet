package multipath

import (
	"sync/atomic"
	"syscall"
)

// DialControl, if set, prepares every new connection to a relay.
var DialControl atomic.Pointer[func(network, address string, c syscall.RawConn) error]
