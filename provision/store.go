package main

import (
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"strconv"

	_ "modernc.org/sqlite"
)

const schema = `
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE groups(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '');
CREATE TABLE users(
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE COLLATE NOCASE, password TEXT NOT NULL,
  group_id INTEGER REFERENCES groups(id) ON DELETE SET NULL,
  admin INTEGER NOT NULL DEFAULT 0, disabled INTEGER NOT NULL DEFAULT 0,
  expires_at INTEGER NOT NULL DEFAULT 0, traffic_limit INTEGER NOT NULL DEFAULT 0, device_limit INTEGER NOT NULL DEFAULT 3,
  up INTEGER NOT NULL DEFAULT 0, down INTEGER NOT NULL DEFAULT 0,
  key_rotation INTEGER NOT NULL DEFAULT 0, link TEXT NOT NULL UNIQUE,
  note TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
CREATE TABLE sessions(
  id INTEGER PRIMARY KEY, token TEXT NOT NULL UNIQUE, user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  last_seen INTEGER NOT NULL);
CREATE TABLE invites(
  id INTEGER PRIMARY KEY, code TEXT NOT NULL UNIQUE, group_id INTEGER REFERENCES groups(id) ON DELETE CASCADE,
  uses INTEGER NOT NULL, days INTEGER NOT NULL DEFAULT 0, traffic_limit INTEGER NOT NULL DEFAULT 0, device_limit INTEGER NOT NULL DEFAULT 3,
  expires_at INTEGER NOT NULL DEFAULT 0, note TEXT NOT NULL DEFAULT '');
CREATE TABLE tunnels(
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, port INTEGER NOT NULL, scheduler TEXT NOT NULL DEFAULT 'auto',
  max_sessions INTEGER NOT NULL DEFAULT 1024, enabled INTEGER NOT NULL DEFAULT 1, sort INTEGER NOT NULL DEFAULT 0,
  token TEXT NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '');
CREATE TABLE relays(
  id INTEGER PRIMARY KEY, tunnel_id INTEGER NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE, name TEXT NOT NULL,
  host TEXT NOT NULL, port INTEGER NOT NULL, download_mbps REAL NOT NULL DEFAULT 0, upload_mbps REAL NOT NULL DEFAULT 0,
  enabled INTEGER NOT NULL DEFAULT 1, sort INTEGER NOT NULL DEFAULT 0, UNIQUE(tunnel_id, host, port));
CREATE TABLE landings(
  id INTEGER PRIMARY KEY AUTOINCREMENT, tunnel_id INTEGER NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE, name TEXT NOT NULL,
  address TEXT NOT NULL, udp TEXT NOT NULL DEFAULT '', local_port INTEGER NOT NULL UNIQUE,
  enabled INTEGER NOT NULL DEFAULT 1, sort INTEGER NOT NULL DEFAULT 0);
CREATE TABLE landing_groups(
  landing_id INTEGER NOT NULL REFERENCES landings(id) ON DELETE CASCADE, group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
  PRIMARY KEY(landing_id, group_id));
CREATE TABLE counters(
  tunnel_id INTEGER NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE, user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  boot TEXT NOT NULL, up INTEGER NOT NULL, down INTEGER NOT NULL, PRIMARY KEY(tunnel_id, user_id));
CREATE TABLE traffic(
  day TEXT NOT NULL, user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE, tunnel_id INTEGER NOT NULL,
  up INTEGER NOT NULL DEFAULT 0, down INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(day, user_id, tunnel_id));
CREATE TABLE downloads(platform TEXT PRIMARY KEY, version TEXT NOT NULL, url TEXT NOT NULL, sha256 TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '');
CREATE TABLE logs(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, admin TEXT NOT NULL, action TEXT NOT NULL);
`

const devices = `
CREATE TABLE devices(
  id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE, device TEXT NOT NULL,
  platform TEXT NOT NULL, version TEXT NOT NULL, created_at INTEGER NOT NULL, seen_at INTEGER NOT NULL, UNIQUE(user_id, device));
`

// migrations[i] brings a database from version i to i+1. Only ever append.
var migrations = []string{schema, devices}

type store struct {
	*sql.DB
	master []byte
}

func openStore(directory string) (*store, error) {
	if err := os.MkdirAll(directory, 0700); err != nil {
		return nil, err
	}
	path := filepath.Join(directory, "provision.db")
	if f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0600); err != nil {
		return nil, err
	} else {
		f.Close()
	}
	db, err := sql.Open("sqlite", "file:"+path+"?_pragma=foreign_keys(1)&_pragma=busy_timeout(10000)&_pragma=journal_mode(WAL)&_pragma=synchronous(NORMAL)&_txlock=immediate")
	if err != nil {
		return nil, err
	}
	// One connection: every read sees the last write, and nothing waits for a
	// lock. So rows must be read completely before the next statement.
	db.SetMaxOpenConns(1)
	s := &store{DB: db}
	if err = s.migrate(); err != nil {
		db.Close()
		return nil, err
	}
	return s, nil
}

func (s *store) migrate() error {
	return s.atomically(func(tx *sql.Tx) error {
		var version int
		if err := tx.QueryRow("PRAGMA user_version").Scan(&version); err != nil {
			return err
		}
		if version > len(migrations) {
			return fmt.Errorf("数据库来自更新的版本（%d），请使用新版程序", version)
		}
		for ; version < len(migrations); version++ {
			if _, err := tx.Exec(migrations[version]); err != nil {
				return err
			}
		}
		if _, err := tx.Exec("PRAGMA user_version=" + strconv.Itoa(version)); err != nil {
			return err
		}
		if _, err := tx.Exec("INSERT OR IGNORE INTO settings VALUES('master',?)", randomHex(32)); err != nil {
			return err
		}
		if _, err := tx.Exec("INSERT INTO groups(id,name) SELECT 1,'默认组' WHERE NOT EXISTS(SELECT 1 FROM settings WHERE key='ready')"); err != nil {
			return err
		}
		if _, err := tx.Exec("INSERT OR IGNORE INTO settings VALUES('ready','1')"); err != nil {
			return err
		}
		var master string
		if err := tx.QueryRow("SELECT value FROM settings WHERE key='master'").Scan(&master); err != nil {
			return err
		}
		var err error
		s.master, err = hex.DecodeString(master)
		return err
	})
}

func (s *store) atomically(f func(*sql.Tx) error) error {
	tx, err := s.Begin()
	if err != nil {
		return err
	}
	if err = f(tx); err != nil {
		tx.Rollback()
		return err
	}
	return tx.Commit()
}

type queryer interface {
	Query(string, ...any) (*sql.Rows, error)
}

type row = map[string]any

// list returns whole rows by column name, ready to be sent as JSON.
func list(q queryer, query string, args ...any) ([]row, error) {
	rows, err := q.Query(query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	columns, err := rows.Columns()
	if err != nil {
		return nil, err
	}
	out := []row{}
	for rows.Next() {
		values, targets := make([]any, len(columns)), make([]any, len(columns))
		for i := range values {
			targets[i] = &values[i]
		}
		if err = rows.Scan(targets...); err != nil {
			return nil, err
		}
		r := row{}
		for i, c := range columns {
			r[c] = values[i]
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

func (s *store) setting(key, fallback string) string {
	var v string
	if s.QueryRow("SELECT value FROM settings WHERE key=?", key).Scan(&v) != nil || v == "" {
		return fallback
	}
	return v
}

// userKey is what one user proves to one exit. It changes with every rotation
// and cannot be computed without the master key.
func (s *store) userKey(user, rotation, tunnel int64) string {
	m := hmac.New(sha256.New, s.master)
	fmt.Fprintf(m, "mpx-user-key|%d|%d|%d", user, rotation, tunnel)
	return hex.EncodeToString(m.Sum(nil))
}

func randomHex(bytes int) string {
	b := make([]byte, bytes)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	return hex.EncodeToString(b)
}

// hashToken: tokens are random, so a plain hash is enough to not store them.
func hashToken(token string) string {
	h := sha256.Sum256([]byte(token))
	return hex.EncodeToString(h[:])
}
