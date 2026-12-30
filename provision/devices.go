package main

import (
	"database/sql"
	"errors"
	"fmt"
	"net/http"
	"time"
)

// deviceDays is how long the place of a device that is not heard of is kept.
const deviceDays = 30

func forgotten() int64 { return time.Now().Unix() - deviceDays*24*3600 }

func (v *server) subscribe(r *http.Request, _ []byte) (func([]byte) []byte, any, error) {
	token := r.PathValue("token")
	q := readQuestion(r.Header.Get("Authorization"), token)
	if q == nil {
		return nil, nil, nil
	}
	a := &account{}
	err := v.QueryRow(`SELECT `+accountColumns+` FROM users u LEFT JOIN groups g ON g.id=u.group_id WHERE u.link=?`, token).Scan(a.fields()...)
	if errors.Is(err, sql.ErrNoRows) {
		return q.answer, nil, &problem{404, "not_found", "订阅链接无效或已重置"}
	}
	if err != nil {
		return q.answer, nil, err
	}
	if q.op == opRelease {
		_, err = v.Exec("DELETE FROM devices WHERE user_id=? AND device=?", a.id, q.device)
		return q.answer, row{"api": apiVersion}, err
	}
	if err = v.admit(a, q); err != nil {
		return q.answer, nil, err
	}
	c, err := v.config(a)
	return q.answer, c, err
}

// admit registers a device, if there is a place for it.
func (v *server) admit(a *account, q *question) error {
	now := time.Now().Unix()
	return v.atomically(func(tx *sql.Tx) error {
		if _, err := tx.Exec("DELETE FROM devices WHERE user_id=? AND seen_at<=?", a.id, forgotten()); err != nil {
			return err
		}
		var seen int64
		var version string
		err := tx.QueryRow("SELECT seen_at,version FROM devices WHERE user_id=? AND device=?", a.id, q.device).Scan(&seen, &version)
		if err == nil {
			if now-seen > 600 || version != q.version {
				_, err = tx.Exec("UPDATE devices SET seen_at=?,platform=?,version=? WHERE user_id=? AND device=?", now, q.platform, q.version, a.id, q.device)
			}
			return err
		}
		if !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		var count int64
		if err = tx.QueryRow("SELECT COUNT(*) FROM devices WHERE user_id=?", a.id).Scan(&count); err != nil {
			return err
		}
		if a.devices > 0 && count >= a.devices {
			return &problem{403, "devices", fmt.Sprintf("这条订阅最多登记 %d 台设备，现在已经满了，或者这台设备已被移除。请在不用的设备上取消订阅，或在面板里移除旧设备", a.devices)}
		}
		_, err = tx.Exec("INSERT INTO devices(user_id,device,platform,version,created_at,seen_at) VALUES(?,?,?,?,?,?)", a.id, q.device, q.platform, q.version, now, now)
		return err
	})
}

func (v *server) devices(user int64) ([]row, error) {
	return list(v, "SELECT id,substr(device,1,8) device,platform,version,created_at,seen_at FROM devices WHERE user_id=? AND seen_at>? ORDER BY seen_at DESC", user, forgotten())
}

// removeDevice changes the key as well, because a removed device still knows it.
func removeDevice(tx *sql.Tx, user, id int64) error {
	if err := written(tx.Exec("DELETE FROM devices WHERE id=? AND user_id=?", id, user)); err != nil {
		return err
	}
	_, err := tx.Exec("UPDATE users SET key_rotation=key_rotation+1 WHERE id=?", user)
	return err
}
