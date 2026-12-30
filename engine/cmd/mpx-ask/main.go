// Command mpx-ask talks to a panel as a device or an exit does and prints what
// it says. It is for building and testing, and never in a package.
//
//	mpx-ask key                         a new client key: the seed, and the public key for a panel
//	mpx-ask halves                      linker flags that put MPX_CLIENT_KEY into a program
//	mpx-ask sub <link> <device> [release]
//	mpx-ask header <link> <device>
//	mpx-ask sync <address>              the report on standard input
package main

import (
	"bytes"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/fleet"
	"github.com/Dsd1001/mpx-fleet/engine/seal"
)

func main() {
	if err := ask(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func ask(args []string) error {
	switch {
	case len(args) == 1 && args[0] == "key":
		public, private, err := ed25519.GenerateKey(rand.Reader)
		fmt.Println(hex.EncodeToString(private.Seed()), hex.EncodeToString(public))
		return err
	case len(args) == 1 && args[0] == "halves":
		// The seed in MPX_CLIENT_KEY as scripts/build-core.sh puts it into a program.
		seed, err := hex.DecodeString(strings.TrimSpace(os.Getenv("MPX_CLIENT_KEY")))
		if err != nil || len(seed) != ed25519.SeedSize {
			return errors.New("MPX_CLIENT_KEY is not 64 hexadecimal digits")
		}
		half := make([]byte, len(seed))
		if _, err = rand.Read(half); err != nil {
			return err
		}
		for i := range seed {
			seed[i] ^= half[i]
		}
		const at = "-X github.com/Dsd1001/mpx-fleet/engine/seal.half"
		fmt.Printf("%sA=%x %sB=%x\n", at, half, at, seed)
		return nil
	case len(args) >= 3 && args[0] == "sub":
		device, err := hex.DecodeString(args[2])
		if err != nil {
			return err
		}
		op, now := seal.Get, time.Now()
		if len(args) > 3 && args[3] == "release" {
			op = seal.Release
		}
		if len(args) > 3 && args[3] == "late" {
			now = now.Add(-time.Hour)
		}
		q, err := seal.NewRequest(device, fleet.Token(args[1]), op, "linux", "test", now)
		if err != nil {
			return err
		}
		r, err := http.NewRequest("GET", args[1], nil)
		if err != nil {
			return err
		}
		r.Header.Set("Authorization", q.Header)
		return send(r, q.Open)
	case len(args) == 3 && args[0] == "header":
		device, err := hex.DecodeString(args[2])
		if err != nil {
			return err
		}
		q, err := seal.NewRequest(device, fleet.Token(args[1]), seal.Get, "linux", "test", time.Now())
		if err == nil {
			fmt.Println(q.Header)
		}
		return err
	case len(args) == 2 && args[0] == "sync":
		report, err := io.ReadAll(os.Stdin)
		if err != nil {
			return err
		}
		address, secret, _ := strings.Cut(args[1], "#")
		body, open := seal.NewExit(secret).Seal(report)
		if _, err = url.Parse(address); err != nil {
			return err
		}
		r, err := http.NewRequest("POST", address, bytes.NewReader(body))
		if err != nil {
			return err
		}
		return send(r, open)
	}
	return fmt.Errorf("mpx-ask key | halves | sub <link> <device> [release|late] | header <link> <device> | sync <address>")
}

// send prints the opened answer. Whatever is not sealed for us is an error.
func send(r *http.Request, open func([]byte) ([]byte, error)) error {
	resp, err := http.DefaultClient.Do(r)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	data, err := io.ReadAll(resp.Body)
	if err != nil {
		return err
	}
	plain, err := open(data)
	if err != nil {
		return fmt.Errorf("plain HTTP %d", resp.StatusCode)
	}
	_, err = os.Stdout.Write(plain)
	return err
}
