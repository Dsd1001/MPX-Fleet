//go:build !windows

package fleet

// goAround does nothing: elsewhere the VPN itself leaves this app out.
func goAround(bool) {}
