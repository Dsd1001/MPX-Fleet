package main

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"time"

	"github.com/Dsd1001/mpx-fleet/engine/fleet"
)

const (
	serviceState = "/var/lib/mpx-fleet"
	serviceBin   = "/usr/local/bin/mpx-fleet"
	serviceUnit  = "/etc/systemd/system/mpx-fleet.service"
)

const unit = `[Unit]
Description=MPX Fleet client
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/usr/local/bin/mpx-fleet run --state /var/lib/mpx-fleet
DynamicUser=yes
StateDirectory=mpx-fleet
StateDirectoryMode=0700
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
LockPersonality=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
CapabilityBoundingSet=
LimitNOFILE=65536
Restart=always
RestartSec=3
SyslogIdentifier=mpx-fleet

[Install]
WantedBy=multi-user.target
`

func installed() bool {
	_, err := os.Stat(serviceUnit)
	return err == nil
}

func systemctl(args ...string) error {
	out, err := exec.Command("systemctl", args...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("systemctl %s：%s", args[0], bytes.TrimSpace(out))
	}
	return nil
}

func install(dir string) error {
	if os.Geteuid() != 0 {
		return errors.New("需要管理员权限，请运行 sudo ./mpx-fleet install")
	}
	if _, err := os.Stat("/run/systemd/system"); err != nil {
		return errors.New("这个系统没有使用 systemd，请用 mpx-fleet run 在前台运行")
	}
	again := installed()
	self, err := os.Executable()
	if err != nil {
		return err
	}
	if self, err = filepath.EvalSymlinks(self); err != nil {
		return err
	}
	if self != serviceBin {
		if err := copyFile(self, serviceBin); err != nil {
			return err
		}
	}
	if err := os.WriteFile(serviceUnit, []byte(unit), 0644); err != nil {
		return err
	}
	for _, args := range [][]string{{"daemon-reload"}, {"enable", "mpx-fleet"}, {"restart", "mpx-fleet"}} {
		if err := systemctl(args...); err != nil {
			return err
		}
	}
	ready := false
	for range 40 {
		if c, err := net.Dial("unix", socketPath(dir)); err == nil {
			c.Close()
			ready = true
			break
		}
		time.Sleep(250 * time.Millisecond)
	}
	if !ready {
		return errors.New("服务没有正常启动，请运行 mpx-fleet logs 查看原因")
	}
	if again {
		fmt.Println("已更新，登录和设置不变。")
	} else {
		fmt.Println("已安装，开机会自动运行。")
	}
	var s fleet.Snapshot
	if err := send(dir, fleet.Command{Do: "state"}, &s); err != nil {
		return err
	}
	if s.SignedIn != "" {
		return status(dir)
	}
	fmt.Println()
	command := "login"
	if ask("用账号登录请按回车，用个人链接请输入 2：") == "2" {
		command = "link"
	}
	for {
		err := control(dir, command, nil)
		if err == nil {
			return nil
		}
		fmt.Println(err)
		fmt.Println()
	}
}

func copyFile(from, to string) error {
	in, err := os.Open(from)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(to+".new", os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0755)
	if err != nil {
		return err
	}
	_, err = io.Copy(out, in)
	if e := out.Close(); err == nil {
		err = e
	}
	if err == nil {
		err = os.Chmod(to+".new", 0755)
	}
	if err == nil {
		err = os.Rename(to+".new", to)
	}
	return err
}

func uninstall() error {
	if os.Geteuid() != 0 {
		return errors.New("需要管理员权限，请运行 sudo mpx-fleet uninstall")
	}
	if !installed() {
		return errors.New("还没有安装")
	}
	send(serviceState, fleet.Command{Do: "logout"}, nil) // frees the place of this device
	if err := systemctl("disable", "--now", "mpx-fleet"); err != nil {
		return err
	}
	for _, path := range []string{serviceUnit, serviceBin, serviceState, "/var/lib/private/mpx-fleet"} {
		if err := os.RemoveAll(path); err != nil {
			return err
		}
	}
	if err := systemctl("daemon-reload"); err != nil {
		return err
	}
	fmt.Println("已卸载。")
	return nil
}

func logs() error {
	c := exec.Command("journalctl", "-u", "mpx-fleet", "-n", "50", "-o", "short-iso", "--no-pager")
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	return c.Run()
}
