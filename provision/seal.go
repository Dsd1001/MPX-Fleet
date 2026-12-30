package main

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
	"encoding/json"
	"io"
	"net/http"
	"os"
	"strings"
	"time"
)

// How official clients and exits talk to this panel without anyone else being
// able to read along. The other half is engine/seal; see api/README.md.

const (
	opRelease   = 2
	clockWindow = 5 * time.Minute
)

// clientKey is the public key of the official clients. MPX_CLIENT_PUBLIC_KEY
// is for whoever builds a client of their own.
func clientKey() ed25519.PublicKey {
	text := os.Getenv("MPX_CLIENT_PUBLIC_KEY")
	if text == "" {
		text = "850852bad604cda5d5b955bf3fe183743dd90c1d5f311b4496a169389dacc8b0"
	}
	key, err := hex.DecodeString(text)
	if err != nil || len(key) != ed25519.PublicKeySize {
		return nil
	}
	return key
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

func lock(key, plain, bound []byte) []byte {
	nonce := make([]byte, 12)
	if _, err := rand.Read(nonce); err != nil {
		panic(err)
	}
	return aead(key).Seal(nonce, nonce, plain, bound)
}

type question struct {
	op                        byte
	device, platform, version string
	answer                    func([]byte) []byte
}

// readQuestion returns nil if no official client asked for this very token just now.
func readQuestion(header, token string) *question {
	text, ok := strings.CutPrefix(header, "Bearer ")
	p, err := base64.RawURLEncoding.DecodeString(text)
	key := clientKey()
	if !ok || err != nil || key == nil || len(p) < 58+64 || len(p) > 450 || p[0] != 1 {
		return nil
	}
	p, signature := p[:len(p)-64], p[len(p)-64:]
	at := time.Unix(int64(binary.BigEndian.Uint64(p[2:10])), 0)
	if !ed25519.Verify(key, append([]byte("client-request-1\n"+token+"\n"), p...), signature) || time.Since(at).Abs() > clockWindow {
		return nil
	}
	device, err := ecdh.X25519().NewPublicKey(p[26:58])
	if err != nil {
		return nil
	}
	once, err := ecdh.X25519().GenerateKey(rand.Reader)
	if err != nil {
		return nil
	}
	shared, err := once.ECDH(device)
	if err != nil {
		return nil
	}
	m := hmac.New(sha256.New, shared)
	m.Write([]byte("client-answer-1"))
	m.Write(once.PublicKey().Bytes())
	m.Write(p[26:58])
	m.Write(p[10:26])
	m.Write([]byte(token))
	secret := m.Sum(nil)
	platform, version, _ := strings.Cut(string(p[58:]), "\x00")
	return &question{p[1], hex.EncodeToString(p[26:58]), shorten(platform, 32), shorten(version, 32), func(plain []byte) []byte {
		return append(once.PublicKey().Bytes(), lock(secret, plain, nil)...)
	}}
}

// The name of an exit is the first half of its token, and the rest is the
// secret that only it and the panel know.
const exitName = 16

func readReport(body []byte, secret string) (plain []byte, answer func([]byte) []byte) {
	key := sha256.Sum256([]byte("exit-key-1\n" + secret))
	if len(body) < 28 {
		return nil, nil
	}
	plain, err := aead(key[:]).Open(nil, body[:12], body[12:], []byte("exit-request-1"))
	if err != nil {
		return nil, nil
	}
	return plain, func(out []byte) []byte { return lock(key[:], out, append([]byte("exit-answer-1"), body[:12]...)) }
}

// sealed serves what only the right program may know is here. h returns nil
// for everyone else, who gets the same as for any other address.
func (v *server) sealed(pattern string, h func(r *http.Request, body []byte) (seal func([]byte) []byte, out any, err error)) {
	v.mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 8<<20))
		if err != nil {
			http.NotFound(w, r)
			return
		}
		seal, out, err := h(r, body)
		if seal == nil {
			if err != nil {
				failure(pattern, err)
			}
			http.NotFound(w, r)
			return
		}
		if err != nil {
			p := failure(pattern, err)
			out = row{"error": row{"code": p.code, "message": p.message}}
		}
		data, err := json.Marshal(out)
		if err != nil {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("Cache-Control", "no-store")
		w.Write(seal(data))
	})
}
