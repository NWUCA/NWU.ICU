package main

import (
	"bytes"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

type transport func(*http.Request) (*http.Response, error)

func (f transport) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestTransfer(t *testing.T) {
	for _, bad := range []bool{false, true} {
		calls := 0
		n := node{"hk", "test-only", "https://auth.invalid/redeem", "objects.invalid", "test",
			&http.Client{Transport: transport(func(r *http.Request) (*http.Response, error) {
				calls++
				if r.Header.Get("Cookie") != "" {
					t.Fatal("cookie leaked")
				}
				w := httptest.NewRecorder()
				if calls == 1 {
					if r.Header.Get("Authorization") != "Bearer test-only" || r.Method != "POST" {
						t.Fatal("auth")
					}
					host := "objects.invalid"
					if bad {
						host = "wrong.invalid"
					}
					hash := strings.Repeat("a", 64)
					fmt.Fprintf(w, `{"url":"https://%s/test/blobs/v1/%s?X-Amz-Signature=s","disposition":"attachment","etag":"\"%s\""}`, host, hash, hash)
				} else {
					if r.Header.Get("Authorization") != "" || r.Header.Get("Range") != "bytes=0-1" {
						t.Fatal("headers")
					}
					w.Header().Set("X-Amz-Secret", "never")
					w.Header().Set("Content-Range", "bytes 0-1/4")
					w.WriteHeader(206)
					io.WriteString(w, "ok")
				}
				return w.Result(), nil
			})}}
		w := httptest.NewRecorder()
		req := httptest.NewRequest("GET", "/fetch?t=example", nil)
		req.Header.Set("Cookie", "client")
		req.Header.Set("Range", "bytes=0-1")
		n.ServeHTTP(w, req)
		if bad && (w.Code != 403 || calls != 1) {
			t.Fatal("unexpected origin accepted")
		}
		if !bad && (w.Code != 206 || w.Body.String() != "ok" || w.Header().Get("X-Amz-Secret") != "") {
			t.Fatal("transfer failed", w.Code)
		}
	}
}

func TestNodeRanges(t *testing.T) {
	for _, tc := range []struct {
		name, method, part, ifRange string
		size                        int64
		upstream                    string // Empty means the node must reject the request locally.
		status                      int
		contentRange                string
	}{
		{"at EOF", "GET", "bytes=4-", "", 4, "", 416, "bytes */4"},
		{"past EOF HEAD", "HEAD", "bytes=5-", "", 4, "", 416, "bytes */4"},
		{"reversed", "GET", "bytes=3-1", "", 4, "", 416, "bytes */4"},
		{"zero suffix", "GET", "bytes=-0", "", 4, "", 416, "bytes */4"},
		{"empty file", "GET", "bytes=0-", "", 0, "", 416, "bytes */0"},
		{"empty range", "GET", "bytes=-", "", 4, "", 416, "bytes */4"},
		{"multiple", "GET", "bytes=0-1,3-3", "", 4, "", 416, "bytes */4"},
		{"huge start", "GET", "bytes=999999999999999999999-", "", 4, "", 416, "bytes */4"},
		{"huge end", "GET", "bytes=2-999999999999999999999", "", 4, "bytes=2-3", 206, "bytes 2-3/4"},
		{"open", "HEAD", "bytes=2-", "", 4, "bytes=2-3", 206, "bytes 2-3/4"},
		{"suffix", "GET", "bytes=-2", "", 4, "bytes=2-3", 206, "bytes 2-3/4"},
		{"long suffix", "GET", "bytes=-8", "", 4, "bytes=0-3", 206, "bytes 0-3/4"},
		{"stale validator", "GET", "bytes=4-", "old", 4, "full", 200, ""},
		{"unreported length from R2", "GET", "bytes=1-2", "", 4, "bytes=1-2", 416, "bytes */4"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			auth, reads := 0, 0
			n := node{"hk", "test-only", "https://auth.invalid/redeem", "objects.invalid", "test",
				&http.Client{Transport: transport(func(r *http.Request) (*http.Response, error) {
					w := httptest.NewRecorder()
					if r.Method == "POST" {
						auth++
						hash := strings.Repeat("b", 64)
						fmt.Fprintf(w, `{"url":"https://objects.invalid/test/blobs/v1/%s?X-Amz-Signature=s","disposition":"attachment","etag":"%s","size":%d}`, hash, hash, tc.size)
					} else {
						reads++
						want := tc.upstream
						if want == "full" {
							want = ""
						}
						if tc.upstream == "" || r.Header.Get("Range") != want || r.Method != tc.method {
							t.Errorf("unexpected storage request: %s %q", r.Method, r.Header.Get("Range"))
						}
						if tc.status == 206 {
							w.Header().Set("Content-Range", tc.contentRange)
						}
						w.WriteHeader(tc.status)
					}
					return w.Result(), nil
				})}}
			req := httptest.NewRequest(tc.method, "/fetch?t=example", nil)
			req.Header.Set("Range", tc.part)
			req.Header.Set("If-Range", tc.ifRange)
			out := httptest.NewRecorder()
			n.ServeHTTP(out, req)
			if auth != 1 || reads > 1 || (reads == 0) != (tc.upstream == "") {
				t.Errorf("auth=%d reads=%d", auth, reads)
			}
			if out.Code != tc.status || out.Header().Get("Content-Range") != tc.contentRange {
				t.Fatalf("status=%d Content-Range=%q", out.Code, out.Header().Get("Content-Range"))
			}
		})
	}
}

func TestStartOnlyAfterSuccessfulFirstBytes(t *testing.T) {
	for _, tc := range []struct {
		name        string
		fromStorage int
		first       string
		want        int
		ack         bool
	}{
		{"accepted", 206, "0", 206, true},
		{"resumed", 206, "2", 206, false},
		{"missing", 404, "0", 502, false},
		{"range", 416, "0", 416, false},
		{"auth", 0, "0", 502, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var events bytes.Buffer
			previous := log.Writer()
			log.SetOutput(&events)
			defer log.SetOutput(previous)
			started := make(chan bool, 1)
			n := node{"hk", "test-only", "https://auth.invalid/redeem", "objects.invalid", "test",
				&http.Client{Transport: transport(func(r *http.Request) (*http.Response, error) {
					w := httptest.NewRecorder()
					if r.Method == "POST" {
						if r.Header.Get("X-Transfer-Range") != "1" {
							t.Error("missing Range indication")
						}
						if r.Header.Get("X-Transfer-Event") == "started" {
							w.WriteHeader(204)
							started <- true
						} else if tc.fromStorage == 0 {
							w.WriteHeader(503)
						} else {
							hash := strings.Repeat("a", 64)
							fmt.Fprintf(w, `{"url":"https://objects.invalid/test/blobs/v1/%s?X-Amz-Signature=s","track":true,"trace":"example","disposition":"attachment","etag":"%s"}`, hash, hash)
						}
					} else {
						w.Header().Set("Content-Range", "bytes "+tc.first+"-3/4")
						w.Header().Set("Content-Length", "2")
						w.WriteHeader(tc.fromStorage)
						io.WriteString(w, "ok")
					}
					return w.Result(), nil
				})}}
			req := httptest.NewRequest("GET", "/fetch?t=private-value", nil)
			req.Header.Set("Range", "bytes="+tc.first+"-")
			out := httptest.NewRecorder()
			n.ServeHTTP(out, req)
			if out.Code != tc.want || !strings.Contains(events.String(), fmt.Sprintf("status=%d", tc.want)) ||
				strings.Contains(events.String(), "private-value") {
				t.Fatalf("response=%d log=%s", out.Code, events.String())
			}
			if tc.ack {
				select {
				case <-started:
				case <-time.After(time.Second):
					t.Fatal("no acknowledgement")
				}
			} else {
				select {
				case <-started:
					t.Fatal("unexpected acknowledgement")
				case <-time.After(20 * time.Millisecond):
				}
			}
		})
	}
}
