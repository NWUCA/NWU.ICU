//go:build linux

// zip-transfer serves only the gateway's internal, pre-authorized ZIP requests.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"mime"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"
	"time"
)

var archivePath = regexp.MustCompile(`^/([0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12})\.zip$`)
var singleRange = regexp.MustCompile(`^bytes=([0-9]*)-([0-9]*)$`)

// Python's archive cleaner takes LOCK_EX before removing an artifact. A
// cleaner can win between open and flock, so verify the name under the lock.
func openLocked(root, name string) (*os.File, int64, int) {
	path := filepath.Join(root, name)
	file, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) || errors.Is(err, syscall.ELOOP) {
			return nil, 0, http.StatusGone
		}
		return nil, 0, http.StatusInternalServerError
	}
	closeWith := func(status int) (*os.File, int64, int) {
		file.Close()
		return nil, 0, status
	}
	if err = syscall.Flock(int(file.Fd()), syscall.LOCK_SH|syscall.LOCK_NB); err != nil {
		if errors.Is(err, syscall.EWOULDBLOCK) {
			return closeWith(http.StatusGone)
		}
		return closeWith(http.StatusInternalServerError)
	}
	size, status := linkedSize(file, path)
	if status != 0 {
		return closeWith(status)
	}
	return file, size, 0
}

func linkedSize(file *os.File, path string) (int64, int) {
	stat, err := file.Stat()
	if err != nil {
		return 0, http.StatusInternalServerError
	}
	linked, err := os.Lstat(path)
	if errors.Is(err, os.ErrNotExist) {
		return 0, http.StatusGone
	}
	if err != nil {
		return 0, http.StatusInternalServerError
	}
	if !stat.Mode().IsRegular() || !os.SameFile(stat, linked) {
		return 0, http.StatusGone
	}
	return stat.Size(), 0
}

// Big decimal values saturate at MaxInt64. Oversized end and suffix values
// are clamped to the file as in the Django implementation.
func offset(s string) int64 {
	n, _ := strconv.ParseInt(s, 10, 64)
	return n
}

func readRange(value string, size int64) (start, length int64, ok bool) {
	m := singleRange.FindStringSubmatch(value)
	if m == nil || size == 0 || m[1] == "" && m[2] == "" {
		return 0, 0, false
	}
	end := size - 1
	if m[1] == "" {
		start = max(0, size-offset(m[2]))
	} else {
		start = offset(m[1])
		if m[2] != "" {
			end = min(end, offset(m[2]))
		}
	}
	return start, end - start + 1, start <= end
}

func metadata(query url.Values) (string, string, bool) {
	if len(query["mtime"]) != 1 || len(query["disposition"]) != 1 {
		return "", "", false
	}
	sec, err := strconv.ParseInt(query.Get("mtime"), 10, 64)
	if err != nil || sec < 0 || sec > 253402300799 { // last second of year 9999
		return "", "", false
	}
	d := query.Get("disposition")
	for i := 0; i < len(d); i++ {
		if d[i] < 32 || d[i] > 126 {
			return "", "", false
		}
	}
	kind, params, err := mime.ParseMediaType(d)
	if err != nil || kind != "attachment" || params["filename"] == "" {
		return "", "", false
	}
	return time.Unix(sec, 0).UTC().Format(http.TimeFormat), d, true
}

func archiveHandler(root string) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		h := w.Header()
		h.Set("Cache-Control", "private, no-store")
		h.Set("X-Content-Type-Options", "nosniff")
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			h.Set("Allow", "GET, HEAD")
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		if r.URL.Path == "/healthz" {
			w.WriteHeader(http.StatusOK)
			return
		}
		match := archivePath.FindStringSubmatch(r.URL.EscapedPath())
		if match == nil {
			w.WriteHeader(http.StatusNotFound)
			return
		}
		q, err := url.ParseQuery(r.URL.RawQuery)
		modified, disposition, valid := metadata(q)
		if err != nil || !valid {
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		file, size, status := openLocked(root, match[1]+".zip")
		if file == nil {
			w.WriteHeader(status)
			return
		}
		defer file.Close() // retain shared flock until copy or disconnect
		etag := `"` + match[1] + `"`
		status = http.StatusOK
		start, length := int64(0), size
		ifRange := r.Header.Get("If-Range")
		rawRange := strings.Join(r.Header.Values("Range"), ",")
		if rawRange != "" && (ifRange == "" || ifRange == etag || ifRange == modified) {
			var ok bool
			start, length, ok = readRange(rawRange, size)
			if !ok {
				h.Set("Content-Range", fmt.Sprintf("bytes */%d", size))
				w.WriteHeader(http.StatusRequestedRangeNotSatisfiable)
				return
			}
			status = http.StatusPartialContent
			h.Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, start+length-1, size))
		}
		h.Set("ETag", etag)
		h.Set("Last-Modified", modified)
		h.Set("Content-Disposition", disposition)
		h.Set("Content-Type", "application/zip")
		h.Set("Content-Length", strconv.FormatInt(length, 10))
		h.Set("Accept-Ranges", "bytes")
		if _, err := file.Seek(start, io.SeekStart); err != nil {
			h.Del("Content-Length")
			h.Del("Content-Range")
			w.WriteHeader(http.StatusInternalServerError)
			return
		}
		w.WriteHeader(status)
		if r.Method == http.MethodGet && length > 0 {
			if _, err := io.CopyN(w, file, length); err != nil {
				panic(http.ErrAbortHandler)
			}
		}
	}
}

// Keep archive locks until in-flight responses finish. The process must outlive
// Serve returning ErrServerClosed while Shutdown waits for the handlers.
func serve(ctx context.Context, s *http.Server, listener net.Listener, grace time.Duration) error {
	done := make(chan error, 1)
	go func() { done <- s.Serve(listener) }()
	select {
	case err := <-done:
		return err
	case <-ctx.Done():
		deadline, cancel := context.WithTimeout(context.Background(), grace)
		defer cancel()
		if err := s.Shutdown(deadline); err != nil {
			_ = s.Close()
			return err
		}
		if err := <-done; !errors.Is(err, http.ErrServerClosed) {
			return err
		}
		return nil
	}
}

func main() {
	check := flag.Bool("healthcheck", false, "check the local transfer listener")
	flag.Parse()
	addr := os.Getenv("ZIP_TRANSFER_ADDR")
	if addr == "" {
		addr = ":8080"
	}
	if *check {
		_, port, err := net.SplitHostPort(addr)
		if err != nil {
			log.Fatal(err)
		}
		c := http.Client{Timeout: 3 * time.Second}
		resp, err := c.Get("http://127.0.0.1:" + port + "/healthz")
		if err != nil {
			log.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != 200 {
			log.Fatal(resp.Status)
		}
		return
	}
	root := os.Getenv("RESOURCE_ARCHIVE_CACHE_DIR")
	if root == "" {
		root = "/app/archive-cache"
	}
	s := http.Server{Addr: addr, Handler: archiveHandler(root), ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout: 30 * time.Second, MaxHeaderBytes: 16 * 1024}
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, os.Interrupt)
	defer stop()
	listener, err := net.Listen("tcp", addr)
	if err != nil {
		log.Fatal(err)
	}
	if err := serve(ctx, &s, listener, 5*time.Minute); err != nil {
		log.Fatal(err)
	}
}
