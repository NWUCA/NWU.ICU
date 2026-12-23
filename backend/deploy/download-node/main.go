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
	"strings"
	"time"
)

type node struct {
	name, token, authorize, host, bucket string
	client                               *http.Client
}
type grant struct {
	URL, Type, Disposition, ETag, Modified, Trace string
	Track                                         bool
}

var digest = regexp.MustCompile("^[0-9a-f]{64}$")
var single = regexp.MustCompile("^bytes=[0-9]*-[0-9]*$")

func (n node) authorizeRequest(ctx context.Context, ticket, method string, ranged, started bool) (*http.Response, error) {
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
	if started {
		req.Header.Set("X-Transfer-Event", "started")
	}
	return n.client.Do(req)
}

func (n node) acknowledge(ticket string, ranged bool, trace string) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	res, err := n.authorizeRequest(ctx, ticket, "GET", ranged, true)
	if err == nil {
		res.Body.Close()
		if res.StatusCode == http.StatusNoContent {
			return
		}
	}
	log.Printf("node=%s trace=%s event=ack_failed", n.name, trace)
}

func (n node) redeem(ctx context.Context, ticket, method string, ranged bool) (grant, int) {
	var g grant
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	res, err := n.authorizeRequest(ctx, ticket, method, ranged, false)
	if err != nil {
		return g, 502
	}
	defer res.Body.Close()
	if res.StatusCode == 403 {
		return g, 403
	}
	if res.StatusCode != 200 || json.NewDecoder(io.LimitReader(res.Body, 32768)).Decode(&g) != nil {
		return g, 502
	}
	u, err := url.Parse(g.URL)
	hash := strings.Trim(g.ETag, "\"")
	ok := err == nil && u.Scheme == "https" && u.Host == n.host && u.User == nil &&
		digest.MatchString(hash) && u.Path == "/"+n.bucket+"/blobs/v1/"+hash &&
		u.Query().Has("X-Amz-Signature") && g.Disposition != ""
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
	part := r.Header.Get("Range")
	ranged := part != "" && single.MatchString(part) && part != "bytes=-"
	g, status := n.redeem(r.Context(), t, r.Method, ranged)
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
	request, err := http.NewRequestWithContext(r.Context(), r.Method, g.URL, nil)
	if err != nil {
		w.WriteHeader(502)
		return
	}
	request.Header.Set("Accept-Encoding", "identity")
	match := r.Header.Get("If-Range")
	if part != "" && (match == "" || match == g.ETag || match == g.Modified) {
		if !single.MatchString(part) || part == "bytes=-" {
			w.WriteHeader(416)
			return
		}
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
			w.Header().Set("Content-Range", res.Header.Get("Content-Range"))
			w.WriteHeader(416)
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
	if g.Track && r.Method == "GET" && (res.StatusCode == 200 || strings.HasPrefix(res.Header.Get("Content-Range"), "bytes 0-")) {
		w.onStart = func() { n.acknowledge(t, ranged, g.Trace) }
	}
	w.WriteHeader(res.StatusCode)
	_, err = io.Copy(w, res.Body)
	w.complete = err == nil && (r.Method == "HEAD" || res.ContentLength < 0 || w.bytes == res.ContentLength)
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
