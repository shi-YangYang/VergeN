//go:build android && cmfa

package tun

import (
	"errors"
	"os"
	"syscall"
	"testing"

	_ "github.com/metacubex/mihomo/dns" // Registers the system resolver used by a running tunnel.
	"golang.org/x/sys/unix"
)

func TestStartBorrowsFDOnFailure(t *testing.T) {
	for _, tc := range []struct{ name, gateway, dns string }{
		{"invalid gateway", "bad", "172.19.0.2"},
		{"invalid DNS", "172.19.0.1/30", "bad"},
		{"stack rejects prefix after adopting fd", "172.19.0.1/32", "172.19.0.2"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r, w, err := os.Pipe()
			if err != nil {
				t.Fatal(err)
			}
			defer w.Close()
			if listener, err := Start(int(r.Fd()), "system", tc.gateway, "", tc.dns); err == nil {
				listener.Close()
				r.Close()
				t.Fatal("invalid configuration unexpectedly started")
			}
			if err := r.Close(); err != nil {
				t.Fatalf("core closed the caller's descriptor: %v", err)
			}
			if _, err := w.Write([]byte{1}); !errors.Is(err, syscall.EPIPE) {
				t.Fatalf("a duplicate read descriptor survived startup failure: %v", err)
			}
		})
	}
}

func TestRunningTunnelOwnsOnlyItsDuplicate(t *testing.T) {
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer w.Close()
	fd := int(r.Fd())
	if err := unix.SetNonblock(fd, true); err != nil {
		r.Close()
		t.Fatal(err)
	}
	listener, err := Start(fd, "system", "127.0.0.1/30", "", "127.0.0.2")
	if err != nil {
		r.Close()
		t.Fatal(err)
	}
	if err := r.Close(); err != nil {
		listener.Close()
		t.Fatal(err)
	}
	poll := []unix.PollFd{{Fd: int32(w.Fd()), Events: unix.POLLOUT}}
	if _, err := unix.Poll(poll, 0); err != nil || poll[0].Revents&unix.POLLERR != 0 {
		t.Errorf("running tunnel lost its descriptor: events=%x, err=%v", poll[0].Revents, err)
	}
	if err := listener.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := w.Write([]byte{1}); !errors.Is(err, syscall.EPIPE) {
		t.Fatalf("tunnel kept its descriptor after stop: %v", err)
	}
}
