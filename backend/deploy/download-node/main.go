// A stateless, loopback-only transfer service. Never forward incoming credentials.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"strconv"
	"strings"
	"time"
)

type node struct {
	name, token, authorize, host, bucket string
	client                               *http.Client
}
type grant struct {
	URL, Type, Disposition, ETag, Modified, Trace string
	Size                                          *int64
	Track                                         bool
}

var digest = regexp.MustCompile("^[0-9a-f]{64}$")
var single = regexp.MustCompile("^bytes=([0-9]*)-([0-9]*)$")

// Match Django's single-range rules before sending a request to R2. With
// decimal-only inputs ParseInt saturates oversized offsets at MaxInt64.
func boundedRange(first, last string, size int64) (int64, int64) {
	end := size - 1
	start, _ := strconv.ParseInt(first, 10, 64)
	n, _ := strconv.ParseInt(last, 10, 64)
	if first == "" {
		start = max(0, size-n)
	} else if last != "" {
		end = min(end, n)
	}
	return start, end
}

func (n node) authorizeRequest(ctx context.Context, ticket, method string, ranged bool, headers http.Header) (*http.Response, error) {
	req, err := http.NewRequestWithContext(ctx, "POST", n.authorize, strings.NewReader(ticket))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Authorization", "Bearer "+n.token)
	req.Header.Set("X-Transfer-Node", n.name)
	req.Header.Set("X-Transfer-Method", method)
	if ranged {
		req.Header.Set("X-Transfer-Range", "1")
	}
	if headers == nil {
		req.Header.Set("X-Transfer-Event", "started")
	} else {
		for _, key := range []string{"If-Range", "If-None-Match", "If-Modified-Since"} {
			if value := headers.Get(key); value != "" {
				req.Header.Set("X-Transfer-"+key, value)
			}
		}
		if part := strings.Join(headers.Values("Range"), ","); part != "" {
			req.Header.Set("X-Transfer-Bytes", part)
		}
	}
	return n.client.Do(req)
}

func (n node) acknowledge(ticket string, ranged bool, trace string) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	res, err := n.authorizeRequest(ctx, ticket, "GET", ranged, nil)
	if err == nil {
		res.Body.Close()
		if res.StatusCode == http.StatusNoContent {
			return
		}
	}
	log.Printf("node=%s trace=%s event=ack_failed", n.name, trace)
}

func (n node) redeem(r *http.Request, ticket string, ranged bool, out http.Header) (grant, int) {
	var g grant
	ctx, cancel := context.WithTimeout(r.Context(), 10*time.Second)
	defer cancel()
	res, err := n.authorizeRequest(ctx, ticket, r.Method, ranged, r.Header)
	if err != nil {
		return g, 502
	}
	defer res.Body.Close()
	if res.StatusCode == 403 {
		return g, 403
	}
	if res.StatusCode == http.StatusTooManyRequests {
		wait, err := strconv.Atoi(res.Header.Get("Retry-After"))
		if err != nil || wait < 1 || wait > 60 {
			wait = 60
		}
		out.Set("Retry-After", strconv.Itoa(wait))
		return g, http.StatusTooManyRequests
	}
	if res.StatusCode != 200 || json.NewDecoder(io.LimitReader(res.Body, 32768)).Decode(&g) != nil ||
		(g.Size != nil && *g.Size < 0) {
		return g, 502
	}
	hash := strings.Trim(g.ETag, "\"")
	if !digest.MatchString(hash) || g.Disposition == "" {
		return grant{}, 403
	}
	if g.URL == "" && g.Size != nil {
		// Metadata-only grants can answer HEAD, 304 and 416 locally.
		return g, 200
	}
	u, err := url.Parse(g.URL)
	ok := err == nil && u.Scheme == "https" && u.Host == n.host && u.User == nil &&
		u.Path == "/"+n.bucket+"/blobs/v1/"+hash && u.Query().Has("X-Amz-Signature")
	if !ok {
		return grant{}, 403
	}
	return g, 200
}

type transfer struct {
	http.ResponseWriter
	status   int
	start    time.Time
	first    int64
	bytes    int64
	complete bool
	onStart  func()
}

func (w *transfer) WriteHeader(status int) {
	w.status = status
	w.ResponseWriter.WriteHeader(status)
}

func (w *transfer) rejectRange(size *int64, upstream string) {
	// R2 can omit Content-Range on 416. An older authorizer may omit size.
	if size != nil {
		upstream = fmt.Sprintf("bytes */%d", *size)
	}
	if upstream != "" {
		w.Header().Set("Content-Range", upstream)
	}
	w.WriteHeader(http.StatusRequestedRangeNotSatisfiable)
}

func (w *transfer) Write(p []byte) (int, error) {
	count, err := w.ResponseWriter.Write(p)
	if count > 0 && w.bytes == 0 {
		w.first = time.Since(w.start).Milliseconds()
		if w.onStart != nil {
			go w.onStart()
		}
	}
	w.bytes += int64(count)
	return count, err
}

func (n node) ServeHTTP(out http.ResponseWriter, r *http.Request) {
	w := &transfer{ResponseWriter: out, start: time.Now(), first: -1}
	w.Header().Set("Cache-Control", "private, no-store")
	w.Header().Set("Referrer-Policy", "no-referrer")
	t := r.URL.Query().Get("t")
	trace := "-"
	id := sha256.Sum256([]byte(t))
	defer func() {
		log.Printf("node=%s trace=%s id=%x method=%s status=%d bytes=%d first_ms=%d elapsed_ms=%d complete=%t",
			n.name, trace, id[:16], r.Method, w.status, w.bytes, w.first, time.Since(w.start).Milliseconds(), w.complete)
	}()
	if r.URL.Path != "/fetch" || (r.Method != "GET" && r.Method != "HEAD") || len(t) == 0 || len(t) > 16384 {
		w.WriteHeader(404)
		return
	}
	part := strings.Join(r.Header.Values("Range"), ",")
	bounds := single.FindStringSubmatch(part)
	ranged := bounds != nil && part != "bytes=-"
	g, status := n.redeem(r, t, ranged, w.Header())
	if status != 200 {
		w.WriteHeader(status)
		return
	}
	trace = g.Trace
	w.Header().Set("ETag", g.ETag)
	w.Header().Set("Last-Modified", g.Modified)
	w.Header().Set("Accept-Ranges", "bytes")
	w.Header().Set("Content-Security-Policy", "sandbox; default-src 'none'")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	if tag := r.Header.Get("If-None-Match"); tag == g.ETag || (tag == "" && g.Modified != "" && r.Header.Get("If-Modified-Since") == g.Modified) {
		w.WriteHeader(304)
		return
	}
	match := r.Header.Get("If-Range")
	if match != "" && match != g.ETag && match != g.Modified {
		part = ""
	}
	var start, end int64
	if part != "" {
		if !ranged {
			w.rejectRange(g.Size, "")
			return
		}
		if g.Size != nil {
			start, end = boundedRange(bounds[1], bounds[2], *g.Size)
			if start > end {
				w.rejectRange(g.Size, "")
				return
			}
			part = fmt.Sprintf("bytes=%d-%d", start, end)
		}
	}
	if r.Method == http.MethodHead {
		if g.Size == nil {
			w.WriteHeader(502)
			return
		}
		length, code := *g.Size, http.StatusOK
		if part != "" {
			length, code = end-start+1, http.StatusPartialContent
			w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, *g.Size))
		}
		w.Header().Set("Content-Disposition", g.Disposition)
		w.Header().Set("Content-Type", g.Type)
		w.Header().Set("Content-Length", strconv.FormatInt(length, 10))
		w.WriteHeader(code)
		w.complete = true
		return
	}
	if g.URL == "" {
		w.WriteHeader(502)
		return
	}
	request, err := http.NewRequestWithContext(r.Context(), http.MethodGet, g.URL, nil)
	if err != nil {
		w.WriteHeader(502)
		return
	}
	request.Header.Set("Accept-Encoding", "identity")
	if part != "" {
		request.Header.Set("Range", part)
	}
	res, err := n.client.Do(request)
	if err != nil {
		w.WriteHeader(502)
		return
	}
	defer res.Body.Close()
	if res.StatusCode != 200 && res.StatusCode != 206 {
		if res.StatusCode == 416 {
			w.rejectRange(g.Size, res.Header.Get("Content-Range"))
		} else {
			w.WriteHeader(502)
		}
		return
	}
	for _, key := range []string{"Content-Length", "Content-Range"} {
		if value := res.Header.Get(key); value != "" {
			w.Header().Set(key, value)
		}
	}
	w.Header().Set("Content-Disposition", g.Disposition)
	w.Header().Set("Content-Type", g.Type)
	if g.Track && (res.StatusCode == 200 || strings.HasPrefix(res.Header.Get("Content-Range"), "bytes 0-")) {
		w.onStart = func() { n.acknowledge(t, ranged, g.Trace) }
	}
	w.WriteHeader(res.StatusCode)
	_, err = io.Copy(w, res.Body)
	w.complete = err == nil && (res.ContentLength < 0 || w.bytes == res.ContentLength)
}

func main() {
	host := os.Getenv("AUTH_HOST")
	account := os.Getenv("R2_ACCOUNT_ID")
	client := &http.Client{
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		Transport:     &http.Transport{ResponseHeaderTimeout: 30 * time.Second, IdleConnTimeout: 60 * time.Second},
	}
	n := node{os.Getenv("NODE"), os.Getenv("NODE_TOKEN"), "https://" + host + "/api/resources/delivery/",
		account + ".r2.cloudflarestorage.com", os.Getenv("R2_BUCKET"), client}
	if !regexp.MustCompile("^[a-z0-9.-]+$").MatchString(host) || len(n.token) < 32 ||
		!regexp.MustCompile("^(hk|us|origin)$").MatchString(n.name) || len(account) != 32 || n.bucket == "" {
		log.Fatal("check node configuration")
	}
	server := &http.Server{Addr: "127.0.0.1:18081", Handler: n, ReadHeaderTimeout: 5 * time.Second,
		IdleTimeout: 60 * time.Second, MaxHeaderBytes: 32768}
	fmt.Println("download node listening on loopback")
	log.Fatal(server.ListenAndServe())
}
