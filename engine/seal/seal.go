// Package seal is how a device and an exit talk to a panel without anyone in
// between, or anyone else who has the address, reading along. The panels have
// the other half: provision/seal.go and xboard/MpxFleet/Services/Seal.php. See
// api/README.md.
package seal

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdh"
	"crypto/ed25519"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"time"
)

const (
	version = 1

	Get     byte = 1 // the configuration; it also registers the device
	Release byte = 2 // this device needs its place no more
)

// The seed of the key that official packages sign with, in two halves that
// scripts/build-core.sh puts in. Without it a program cannot ask a panel. It
// keeps out other software; it does not stop someone who takes the program apart.
var halfA, halfB string

var (
	ErrNoKey = errors.New("this build has no client key")
	ErrPlain = errors.New("not a sealed answer")
)

func clientKey() (ed25519.PrivateKey, error) {
	a, e1 := hex.DecodeString(halfA)
	b, e2 := hex.DecodeString(halfB)
	if e1 != nil || e2 != nil || len(a) != ed25519.SeedSize || len(b) != len(a) {
		return nil, ErrNoKey
	}
	for i := range a {
		a[i] ^= b[i]
	}
	return ed25519.NewKeyFromSeed(a), nil
}

func aead(key []byte) cipher.AEAD {
	b, err := aes.NewCipher(key)
	if err != nil {
		panic(err)
	}
	g, err := cipher.NewGCM(b)
	if err != nil {
		panic(err)
	}
	return g
}

func random(n int) []byte {
	b := make([]byte, n)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	return b
}

// Lock encrypts with a key of 32 bytes; bound must be the same for Unlock.
func Lock(key, plain, bound []byte) []byte {
	nonce := random(12)
	return aead(key).Seal(nonce, nonce, plain, bound)
}

func Unlock(key, sealed, bound []byte) ([]byte, error) {
	if len(sealed) < 12+16 {
		return nil, ErrPlain
	}
	return aead(key).Open(nil, sealed[:12], sealed[12:], bound)
}

// NewDevice makes the key of a device, which never leaves it.
func NewDevice() []byte { return random(32) }

// Request is one signed question about the subscription with this token.
type Request struct {
	token  string
	device *ecdh.PrivateKey
	nonce  []byte
	// Header goes into Authorization.
	Header string
}

func NewRequest(device []byte, token string, op byte, platform, program string, now time.Time) (*Request, error) {
	key, err := clientKey()
	if err != nil {
		return nil, err
	}
	d, err := ecdh.X25519().NewPrivateKey(device)
	if err != nil {
		return nil, err
	}
	nonce := random(16)
	p := []byte{version, op}
	p = binary.BigEndian.AppendUint64(p, uint64(now.Unix()))
	p = append(p, nonce...)
	p = append(p, d.PublicKey().Bytes()...)
	p = append(p, platform+"\x00"+program...)
	p = append(p, ed25519.Sign(key, append([]byte("client-request-1\n"+token+"\n"), p...))...)
	return &Request{token, d, nonce, "Bearer " + base64.RawURLEncoding.EncodeToString(p)}, nil
}

// Open reads the answer, or returns an error if it is anything else, such as
// the ordinary subscription.
func (r *Request) Open(answer []byte) ([]byte, error) {
	if len(answer) < 32 {
		return nil, ErrPlain
	}
	panel, err := ecdh.X25519().NewPublicKey(answer[:32])
	if err != nil {
		return nil, ErrPlain
	}
	shared, err := r.device.ECDH(panel)
	if err != nil {
		return nil, ErrPlain
	}
	m := hmac.New(sha256.New, shared)
	m.Write([]byte("client-answer-1"))
	m.Write(answer[:32])
	m.Write(r.device.PublicKey().Bytes())
	m.Write(r.nonce)
	m.Write([]byte(r.token))
	plain, err := Unlock(m.Sum(nil), answer[32:], nil)
	if err != nil {
		return nil, ErrPlain
	}
	return plain, nil
}

// Exit is what an exit and its panel share. The secret is the part of the sync
// address after #, which is never sent.
type Exit struct{ key []byte }

func NewExit(secret string) Exit {
	k := sha256.Sum256([]byte("exit-key-1\n" + secret))
	return Exit{k[:]}
}

// Seal returns the body, and what opens the answer to it.
func (e Exit) Seal(report []byte) (body []byte, open func([]byte) ([]byte, error)) {
	body = Lock(e.key, report, []byte("exit-request-1"))
	return body, func(answer []byte) ([]byte, error) {
		return Unlock(e.key, answer, append([]byte("exit-answer-1"), body[:12]...))
	}
}

// Keep and Kept are for the last answer, on the disk of the exit.
func (e Exit) Keep(plain []byte) []byte         { return Lock(e.key, plain, []byte("exit-kept-1")) }
func (e Exit) Kept(data []byte) ([]byte, error) { return Unlock(e.key, data, []byte("exit-kept-1")) }

// Receive is the side of the panel, for tests.
func (e Exit) Receive(body []byte) (report []byte, answer func([]byte) []byte, err error) {
	report, err = Unlock(e.key, body, []byte("exit-request-1"))
	return report, func(plain []byte) []byte { return Lock(e.key, plain, append([]byte("exit-answer-1"), body[:12]...)) }, err
}
