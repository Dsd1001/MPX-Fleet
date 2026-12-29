//go:build !linux

package main

import "errors"

const serviceState = ""

var errLinux = errors.New("这个命令只能在 Linux 上使用")

func installed() bool      { return false }
func install(string) error { return errLinux }
func uninstall() error     { return errLinux }
func logs() error          { return errLinux }
