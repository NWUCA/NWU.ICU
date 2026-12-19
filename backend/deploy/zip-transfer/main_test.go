//go:build linux

package main

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

const id = "ce24bc7a-dda2-455b-8930-92ec30b2c47b"
const disposition = "attachment; filename*=utf-8''%E8%B5%84%E6%96%99.zip"
const date = "Tue, 14 Nov 2023 22:13:20 GMT"
const etag = `"` + id + `"`

func TestTransferShutdown(t *testing.T) {
	for _, timeout := range []bool{false, true} {
		t.Run(map[bool]string{false: "finish", true: "timeout"}[timeout], func(t *testing.T) {
			listener, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			closing := make(chan struct{})
			release := make(chan struct{})
			server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.Header().Set("Content-Length", "6")
				_, _ = w.Write([]byte("abc"))
				w.(http.Flusher).Flush()
				select {
				case <-release:
					_, _ = w.Write([]byte("def"))
				case <-r.Context().Done():
				}
			})}
			server.RegisterOnShutdown(func() { close(closing) })
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			defer server.Close()
			grace := 5 * time.Second
			if timeout {
				grace = 50 * time.Millisecond
			}
			done := make(chan error, 1)
			go func() { done <- serve(ctx, server, listener, grace) }()
			client := http.Client{Timeout: 5 * time.Second}
			response, err := client.Get("http://" + listener.Addr().String())
			if err != nil {
				t.Fatal(err)
			}
			defer response.Body.Close()
			cancel()
			select {
			case <-closing:
			case <-time.After(2 * time.Second):
				t.Fatal("shutdown did not start")
			}
			if !timeout {
				close(release)
			}
			body, readErr := io.ReadAll(response.Body)
			select {
			case err := <-done:
				if timeout {
					if !errors.Is(err, context.DeadlineExceeded) || readErr == nil {
						t.Fatalf("expected bounded shutdown, got %v and %v", err, readErr)
					}
				} else if err != nil || readErr != nil || string(body) != "abcdef" {
					t.Fatalf("interrupted transfer: %q, %v, %v", body, err, readErr)
				}
			case <-time.After(2 * time.Second):
				t.Fatal("shutdown did not finish")
			}
		})
	}
}

func query() string {
	return "?" + url.Values{"mtime": {"1700000000"}, "disposition": {disposition}}.Encode()
}

func call(h http.Handler, method, path, span, ifRange string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, path, nil)
	if span != "" {
		req.Header.Set("Range", span)
	}
	if ifRange != "" {
		req.Header.Set("If-Range", ifRange)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	return w
}

func fixture(t *testing.T) (string, string, http.Handler) {
	t.Helper()
	root := t.TempDir()
	path := filepath.Join(root, id+".zip")
	if err := os.WriteFile(path, []byte("abcdef"), 0600); err != nil {
		t.Fatal(err)
	}
	return root, path, archiveHandler(root)
}

func TestDownloads(t *testing.T) {
	_, _, handler := fixture(t)
	for _, v := range []struct {
		method, span, ifRange      string
		code                       int
		body, length, contentRange string
	}{
		{"GET", "", "", 200, "abcdef", "6", ""},
		{"HEAD", "", "", 200, "", "6", ""},
		{"GET", "bytes=2-4", etag, 206, "cde", "3", "bytes 2-4/6"},
		{"HEAD", "bytes=-2", date, 206, "", "2", "bytes 4-5/6"},
		{"GET", "bytes=3-", "", 206, "def", "3", "bytes 3-5/6"},
		{"GET", "bytes=-100000000000000000000000000000", "", 206, "abcdef", "6", "bytes 0-5/6"},
		{"GET", "bytes=5-100000000000000000000000000000", "", 206, "f", "1", "bytes 5-5/6"},
		{"GET", "bytes=2-4", `"stale"`, 200, "abcdef", "6", ""},
		{"GET", "bytes=6-", "", 416, "", "", "bytes */6"},
		{"GET", "bytes=-0", "", 416, "", "", "bytes */6"},
		{"GET", "bytes=-", "", 416, "", "", "bytes */6"},
		{"GET", "bytes=2-1", "", 416, "", "", "bytes */6"},
		{"GET", "bytes=0-2,4-5", "", 416, "", "", "bytes */6"},
	} {
		t.Run(v.method+v.span+v.ifRange, func(t *testing.T) {
			w := call(handler, v.method, "/"+id+".zip"+query(), v.span, v.ifRange)
			if w.Code != v.code || w.Body.String() != v.body || w.Header().Get("Content-Length") != v.length || w.Header().Get("Content-Range") != v.contentRange {
				t.Fatalf("response: %d %q %v", w.Code, w.Body.String(), w.Header())
			}
			if w.Header().Get("Cache-Control") != "private, no-store" || w.Header().Get("X-Content-Type-Options") != "nosniff" {
				t.Fatalf("missing privacy headers: %v", w.Header())
			}
			if v.code == 416 {
				return
			}
			want := map[string]string{"ETag": etag, "Content-Disposition": disposition, "Last-Modified": date, "Accept-Ranges": "bytes", "Content-Type": "application/zip"}
			for k, val := range want {
				if got := w.Header().Get(k); got != val {
					t.Errorf("%s=%q, want %q", k, got, val)
				}
			}
		})
	}
}

func TestOnlyInternalContract(t *testing.T) {
	root, path, h := fixture(t)
	base := "/" + id + ".zip"
	for _, v := range []struct {
		method, path string
		code         int
	}{
		{"POST", base + query(), 405}, {"GET", "/other.zip" + query(), 404}, {"GET", "/../" + id + ".zip" + query(), 404},
		{"GET", "/%63" + id[1:] + ".zip" + query(), 404}, {"GET", base, 400}, {"GET", base + query() + "&mtime=0", 400},
		{"GET", base + "?mtime=0&disposition=attachment%0D%0ASet-Cookie", 400},
		{"GET", "/healthz", 200},
	} {
		if got := call(h, v.method, v.path, "", ""); got.Code != v.code {
			t.Errorf("%s %s: %d, want %d", v.method, v.path, got.Code, v.code)
		}
	}
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if got := call(h, "GET", base+query(), "", ""); got.Code != 410 {
		t.Fatalf("missing: %d", got.Code)
	}
	other := filepath.Join(root, "other")
	if err := os.WriteFile(other, []byte("private"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(other, path); err != nil {
		t.Fatal(err)
	}
	if got := call(h, "GET", base+query(), "", ""); got.Code != 410 || got.Body.Len() != 0 {
		t.Fatalf("symlink: %d %q", got.Code, got.Body.String())
	}
}

func TestEmptyArchive(t *testing.T) {
	_, path, h := fixture(t)
	if err := os.Truncate(path, 0); err != nil {
		t.Fatal(err)
	}
	if got := call(h, "GET", "/"+id+".zip"+query(), "bytes=0-", ""); got.Code != 416 || got.Header().Get("Content-Range") != "bytes */0" {
		t.Fatalf("range on empty: %d %v", got.Code, got.Header())
	}
	if got := call(h, "GET", "/"+id+".zip"+query(), "", ""); got.Code != 200 || got.Header().Get("Content-Length") != "0" {
		t.Fatalf("empty: %d %v", got.Code, got.Header())
	}
}

type lockProbe struct {
	*httptest.ResponseRecorder
	beforeWrite func()
}

func (w lockProbe) Write(p []byte) (int, error) {
	w.beforeWrite()
	return w.ResponseRecorder.Write(p)
}

func TestLockCoversBodyAndIsReleased(t *testing.T) {
	_, path, h := fixture(t)
	other, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer other.Close()
	exclusive := func() error { return syscall.Flock(int(other.Fd()), syscall.LOCK_EX|syscall.LOCK_NB) }
	checked := false
	w := lockProbe{httptest.NewRecorder(), func() {
		checked = true
		if err := exclusive(); !errors.Is(err, syscall.EWOULDBLOCK) {
			t.Errorf("cleaner must be denied during transfer, got %v", err)
		}
	}}
	h.ServeHTTP(w, httptest.NewRequest("GET", "/"+id+".zip"+query(), nil))
	if !checked {
		t.Fatal("writer was not reached")
	}
	if err := exclusive(); err != nil {
		t.Fatalf("lock remained after transfer: %v", err)
	}
	if got := call(h, "GET", "/"+id+".zip"+query(), "", ""); got.Code != 410 {
		t.Fatalf("cleaner holding lock: %d", got.Code)
	}
}

func TestRecheckRejectsUnlinkedOrReplacedInode(t *testing.T) {
	_, path, _ := fixture(t)
	stale, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer stale.Close()
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	if _, status := linkedSize(stale, path); status != http.StatusGone {
		t.Fatalf("unlinked inode: %d", status)
	}
	if err := os.WriteFile(path, []byte("replacement"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, status := linkedSize(stale, path); status != http.StatusGone {
		t.Fatalf("replaced inode: %d", status)
	}
}

type brokenWriter struct{ *httptest.ResponseRecorder }

func (brokenWriter) Write([]byte) (int, error) { return 0, syscall.EPIPE }

func TestDisconnectReleasesLock(t *testing.T) {
	_, path, h := fixture(t)
	func() {
		defer func() {
			if got := recover(); got != http.ErrAbortHandler {
				t.Errorf("expected aborted response, got %v", got)
			}
		}()
		h.ServeHTTP(brokenWriter{httptest.NewRecorder()}, httptest.NewRequest("GET", "/"+id+".zip"+query(), nil))
	}()
	f, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	if err := syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		t.Fatalf("lock remained after disconnect: %v", err)
	}
}
