package seal

import (
	"crypto/ecdh"
	"crypto/ed25519"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"strings"
	"time"
)

// The side of the panel, for tests of the agent.

type Question struct {
	Op     byte
	Answer func([]byte) []byte
}

// Testing gives this program a client key.
func Testing() { halfA, halfB = strings.Repeat("11", 32), strings.Repeat("22", 32) }

func Receive(header, token string, now time.Time) (*Question, error) {
	key, err := clientKey()
	if err != nil {
		return nil, err
	}
	p, err := base64.RawURLEncoding.DecodeString(strings.TrimPrefix(header, "Bearer "))
	if err != nil || len(p) < 58+64 {
		return nil, ErrPlain
	}
	body, signature := p[:len(p)-64], p[len(p)-64:]
	at := time.Unix(int64(binary.BigEndian.Uint64(p[2:10])), 0)
	if !ed25519.Verify(key.Public().(ed25519.PublicKey), append([]byte("client-request-1\n"+token+"\n"), body...), signature) || now.Sub(at).Abs() > 5*time.Minute {
		return nil, ErrPlain
	}
	return &Question{p[1], func(plain []byte) []byte {
		device, _ := ecdh.X25519().NewPublicKey(p[26:58])
		once, _ := ecdh.X25519().GenerateKey(rand.Reader)
		shared, _ := once.ECDH(device)
		m := hmac.New(sha256.New, shared)
		m.Write([]byte("client-answer-1"))
		m.Write(once.PublicKey().Bytes())
		m.Write(p[26:58])
		m.Write(p[10:26])
		m.Write([]byte(token))
		return append(once.PublicKey().Bytes(), Lock(m.Sum(nil), plain, nil)...)
	}}, nil
}
