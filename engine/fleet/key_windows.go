package fleet

import (
	"errors"
	"os"
	"path/filepath"
	"syscall"
	"unsafe"
)

// The key lies next to the state, encrypted by Windows for this user on this
// computer (DPAPI).

type blob struct {
	size uint32
	data *byte
}

var (
	crypt32   = syscall.NewLazyDLL("crypt32.dll")
	protect   = crypt32.NewProc("CryptProtectData")
	unprotect = crypt32.NewProc("CryptUnprotectData")
	localFree = syscall.NewLazyDLL("kernel32.dll").NewProc("LocalFree")
)

func dpapi(call *syscall.LazyProc, in []byte) ([]byte, error) {
	if len(in) == 0 {
		return nil, errors.New("empty")
	}
	from, to := blob{uint32(len(in)), &in[0]}, blob{}
	const noWindow = 1
	ok, _, err := call.Call(uintptr(unsafe.Pointer(&from)), 0, 0, 0, 0, noWindow, uintptr(unsafe.Pointer(&to)))
	if ok == 0 {
		return nil, err
	}
	defer localFree.Call(uintptr(unsafe.Pointer(to.data)))
	return append([]byte{}, unsafe.Slice(to.data, to.size)...), nil
}

func deviceKey(dir string) ([]byte, error) {
	path := filepath.Join(dir, "key")
	if data, err := os.ReadFile(path); err == nil {
		if key, err := dpapi(unprotect, data); err == nil && len(key) == 32 {
			return key, nil
		} // copied from elsewhere: start again
	} else if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	return newKey(func(key []byte) error {
		data, err := dpapi(protect, key)
		if err != nil {
			return errors.New("Windows 没有加密本机密钥：" + err.Error())
		}
		return writeFile(path, data)
	})
}
